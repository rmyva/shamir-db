//! Aggregate function registry — functions over a *stream* of rows
//! (N values -> 1 result).
//!
//! This module is a peer to [`crate::registry::ScalarRegistry`] but for
//! aggregates. Each aggregate is a stateful [`Aggregator`] created by a
//! factory; the engine calls [`Aggregator::accumulate`] for every row,
//! then [`Aggregator::finalize`] to produce the single result.
//!
//! ## Parameterised aggregators
//!
//! `percentile` and `string_agg` accept parameters. Their factories
//! capture the parameter at creation time:
//! - `percentile`: default registration uses `p = 0.5` (i.e. median).
//!   Use [`percentile`] constructor to supply a custom `p`.
//! - `string_agg`: default registration uses `sep = ","`.
//!   Use [`string_agg`] constructor to supply a custom separator.
//!
//! ## Empty-input convention
//!
//! - `count` / `count_distinct` -> `Int(0)`
//! - `sum` / `range` -> `Int(0)` (neutral element)
//! - `array_agg` -> empty `List`
//! - `bool_and` -> `Bool(true)` (identity for AND)
//! - `bool_or` -> `Bool(false)` (identity for OR)
//! - `avg` / `stddev` / `variance` -> `ScalarError("empty")`
//! - `min` / `max` / `first` / `last` / `median` / `mode` ->
//!   `ScalarError("empty")`
//! - `string_agg` -> `Str("")`
//! - `percentile` -> `ScalarError("empty")`

use super::dedup::{hash_value, same_bucket};
use crate::compare;
use crate::registry::ScalarError;
use rust_decimal::prelude::{FromPrimitive, ToPrimitive};
use rust_decimal::Decimal;
use shamir_collections::TFxMap;
use shamir_types::types::value::QueryValue;
use std::sync::Arc;

// ---------------------------------------------------------------------------
// Trait + registry
// ---------------------------------------------------------------------------

/// A stateful aggregate that consumes a stream of values and produces
/// a single result.
pub trait Aggregator: Send {
    /// Feed one value. `Null` values are silently skipped by most
    /// aggregators (SQL semantics); those that want Nulls override
    /// this default.
    fn accumulate(&mut self, v: &QueryValue) -> Result<(), ScalarError>;

    /// Consume the accumulator and return the final aggregate value.
    fn finalize(self: Box<Self>) -> Result<QueryValue, ScalarError>;
}

/// Factory that produces a fresh [`Aggregator`] instance.
pub type AggFactory = Arc<dyn Fn() -> Box<dyn Aggregator> + Send + Sync>;

/// Name -> [`AggFactory`] table. Plain names, no folder prefix.
#[derive(Default)]
pub struct AggRegistry {
    fns: TFxMap<String, AggFactory>,
}

impl AggRegistry {
    /// Create an empty registry.
    pub fn new() -> Self {
        Self {
            fns: TFxMap::default(),
        }
    }

    /// Register a factory under `name` (last-wins on collision).
    pub fn register(&mut self, name: impl Into<String>, factory: AggFactory) {
        self.fns.insert(name.into(), factory);
    }

    /// Look up a factory by name.
    pub fn get(&self, name: &str) -> Option<&AggFactory> {
        self.fns.get(name)
    }

    /// Create a fresh aggregator instance by name.
    pub fn make(&self, name: &str) -> Option<Box<dyn Aggregator>> {
        self.fns.get(name).map(|f| f())
    }

    /// All registered aggregate names (unordered).
    pub fn names(&self) -> Vec<&str> {
        self.fns.keys().map(String::as_str).collect()
    }
}

// ---------------------------------------------------------------------------
// Registration of built-in aggregators
// ---------------------------------------------------------------------------

/// Register all built-in aggregators into `reg`.
pub fn register(reg: &mut AggRegistry) {
    reg.register("count", Arc::new(|| Box::new(CountAgg::new())));
    reg.register(
        "count_distinct",
        Arc::new(|| Box::new(CountDistinctAgg::new())),
    );
    reg.register("sum", Arc::new(|| Box::new(SumAgg::new())));
    reg.register("avg", Arc::new(|| Box::new(AvgAgg::new())));
    reg.register("min", Arc::new(|| Box::new(MinAgg::new())));
    reg.register("max", Arc::new(|| Box::new(MaxAgg::new())));
    reg.register("median", Arc::new(|| Box::new(MedianAgg::new())));
    reg.register("stddev", Arc::new(|| Box::new(StddevAgg::new())));
    reg.register("variance", Arc::new(|| Box::new(VarianceAgg::new())));
    // percentile default: p = 0.5 (equivalent to median)
    reg.register("percentile", percentile(0.5));
    reg.register("first", Arc::new(|| Box::new(FirstAgg::new())));
    reg.register("last", Arc::new(|| Box::new(LastAgg::new())));
    // string_agg default: sep = ","
    reg.register("string_agg", string_agg(",".to_owned()));
    reg.register("array_agg", Arc::new(|| Box::new(ArrayAggAgg::new())));
    reg.register("bool_and", Arc::new(|| Box::new(BoolAndAgg::new())));
    reg.register("bool_or", Arc::new(|| Box::new(BoolOrAgg::new())));
    reg.register("mode", Arc::new(|| Box::new(ModeAgg::new())));
    reg.register("range", Arc::new(|| Box::new(RangeAgg::new())));
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Coerce a value to [`Decimal`] (same rules as `arg_dec` but takes a
/// ref instead of args+index).
fn to_dec(v: &QueryValue) -> Result<Decimal, ScalarError> {
    match v {
        QueryValue::Dec(d) => Ok(*d),
        QueryValue::Int(n) => Ok(Decimal::from(*n)),
        QueryValue::Bool(b) => Ok(Decimal::from(*b as i64)),
        QueryValue::F64(f) => rust_decimal::Decimal::from_f64_retain(*f)
            .ok_or_else(|| ScalarError::builtin("out_of_range")),
        QueryValue::Big(b) => b
            .to_i128()
            .and_then(|n| Decimal::try_from_i128_with_scale(n, 0).ok())
            .ok_or_else(|| ScalarError::builtin("out_of_range")),
        _ => Err(ScalarError::builtin("type_mismatch")),
    }
}

fn is_null(v: &QueryValue) -> bool {
    matches!(v, QueryValue::Null)
}

// ---------------------------------------------------------------------------
// count
// ---------------------------------------------------------------------------

struct CountAgg {
    n: i64,
}

impl CountAgg {
    fn new() -> Self {
        Self { n: 0 }
    }
}

impl Aggregator for CountAgg {
    fn accumulate(&mut self, v: &QueryValue) -> Result<(), ScalarError> {
        if !is_null(v) {
            let next_n = self
                .n
                .checked_add(1)
                .ok_or_else(|| ScalarError::builtin("out_of_range"))?;
            self.n = next_n;
        }
        Ok(())
    }

    fn finalize(self: Box<Self>) -> Result<QueryValue, ScalarError> {
        Ok(QueryValue::Int(self.n))
    }
}

#[cfg(test)]
#[path = "tests/dedup_complexity_tests.rs"]
mod dedup_complexity_tests;

struct CompareBuckets {
    buckets: TFxMap<u64, Vec<QueryValue>>,
    count: i64,
    #[cfg(test)]
    comparisons: usize,
}

impl CompareBuckets {
    fn new() -> Self {
        Self {
            buckets: TFxMap::default(),
            count: 0,
            #[cfg(test)]
            comparisons: 0,
        }
    }

    fn insert(&mut self, value: &QueryValue) -> Result<bool, ScalarError> {
        self.insert_with(value, || Ok(()))
    }

    fn insert_with(
        &mut self,
        value: &QueryValue,
        accept: impl FnOnce() -> Result<(), ScalarError>,
    ) -> Result<bool, ScalarError> {
        let hash = hash_value(value);
        if let Some(bucket) = self.buckets.get(&hash) {
            for prior in bucket {
                #[cfg(test)]
                {
                    self.comparisons = self.comparisons.saturating_add(1);
                }
                if same_bucket(prior, value) {
                    return Ok(false);
                }
            }
        }
        let next_count = self
            .count
            .checked_add(1)
            .ok_or_else(|| ScalarError::builtin("out_of_range"))?;
        accept()?;
        self.buckets.entry(hash).or_default().push(value.clone());
        self.count = next_count;
        Ok(true)
    }

    fn len(&self) -> i64 {
        self.count
    }

    #[cfg(test)]
    fn comparisons(&self) -> usize {
        self.comparisons
    }
}

struct CountDistinctAgg {
    seen: CompareBuckets,
}

impl CountDistinctAgg {
    fn new() -> Self {
        Self {
            seen: CompareBuckets::new(),
        }
    }

    #[cfg(test)]
    fn comparison_count(&self) -> usize {
        self.seen.comparisons()
    }
}

impl Aggregator for CountDistinctAgg {
    fn accumulate(&mut self, v: &QueryValue) -> Result<(), ScalarError> {
        if is_null(v) {
            return Ok(());
        }
        self.seen.insert(v)?;
        Ok(())
    }

    fn finalize(self: Box<Self>) -> Result<QueryValue, ScalarError> {
        let count = self.seen.len();
        Ok(QueryValue::Int(count))
    }
}

/// Wraps any [`Aggregator`], using hash buckets and explicit `compare` checks
/// (without changing `QueryValue`'s own equality).
/// Nulls pass through. A value enters the seen set only after the inner
/// accumulator accepts it, so failed inputs remain retryable.
pub struct DistinctWrapper {
    inner: Box<dyn Aggregator>,
    seen: CompareBuckets,
}

impl DistinctWrapper {
    /// Wrap `inner`, deduplicating every non-null value before it reaches
    /// the inner aggregator.
    pub fn new(inner: Box<dyn Aggregator>) -> Self {
        Self {
            inner,
            seen: CompareBuckets::new(),
        }
    }

    #[cfg(test)]
    fn comparison_count(&self) -> usize {
        self.seen.comparisons()
    }
}

impl Aggregator for DistinctWrapper {
    fn accumulate(&mut self, v: &QueryValue) -> Result<(), ScalarError> {
        if is_null(v) {
            return self.inner.accumulate(v);
        }
        self.seen.insert_with(v, || self.inner.accumulate(v))?;
        Ok(())
    }

    fn finalize(self: Box<Self>) -> Result<QueryValue, ScalarError> {
        self.inner.finalize()
    }
}

// ---------------------------------------------------------------------------
// sum
// ---------------------------------------------------------------------------

struct SumAgg {
    acc: Decimal,
    any: bool,
}

impl SumAgg {
    fn new() -> Self {
        Self {
            acc: Decimal::ZERO,
            any: false,
        }
    }
}

impl Aggregator for SumAgg {
    fn accumulate(&mut self, v: &QueryValue) -> Result<(), ScalarError> {
        if is_null(v) {
            return Ok(());
        }
        self.acc = self
            .acc
            .checked_add(to_dec(v)?)
            .ok_or_else(|| ScalarError::builtin("out_of_range"))?;
        self.any = true;
        Ok(())
    }

    fn finalize(self: Box<Self>) -> Result<QueryValue, ScalarError> {
        if !self.any {
            return Ok(QueryValue::Int(0));
        }
        Ok(QueryValue::Dec(self.acc))
    }
}

// ---------------------------------------------------------------------------
// avg
// ---------------------------------------------------------------------------

struct AvgAgg {
    sum: Decimal,
    count: i64,
}

impl AvgAgg {
    fn new() -> Self {
        Self {
            sum: Decimal::ZERO,
            count: 0,
        }
    }
}

impl Aggregator for AvgAgg {
    fn accumulate(&mut self, v: &QueryValue) -> Result<(), ScalarError> {
        if is_null(v) {
            return Ok(());
        }
        let next_sum = self
            .sum
            .checked_add(to_dec(v)?)
            .ok_or_else(|| ScalarError::builtin("out_of_range"))?;
        let next_count = self
            .count
            .checked_add(1)
            .ok_or_else(|| ScalarError::builtin("out_of_range"))?;
        self.sum = next_sum;
        self.count = next_count;
        Ok(())
    }

    fn finalize(self: Box<Self>) -> Result<QueryValue, ScalarError> {
        if self.count == 0 {
            return Err(ScalarError::builtin("empty"));
        }
        let mean = self
            .sum
            .checked_div(Decimal::from(self.count))
            .ok_or_else(|| ScalarError::builtin("out_of_range"))?;
        Ok(QueryValue::Dec(mean))
    }
}

// ---------------------------------------------------------------------------
// min (cross-type via compare)
// ---------------------------------------------------------------------------

struct MinAgg {
    val: Option<QueryValue>,
}

impl MinAgg {
    fn new() -> Self {
        Self { val: None }
    }
}

impl Aggregator for MinAgg {
    fn accumulate(&mut self, v: &QueryValue) -> Result<(), ScalarError> {
        if is_null(v) {
            return Ok(());
        }
        self.val = Some(match self.val.take() {
            None => v.clone(),
            Some(cur) => {
                if compare::compare(v, &cur) == std::cmp::Ordering::Less {
                    v.clone()
                } else {
                    cur
                }
            }
        });
        Ok(())
    }

    fn finalize(self: Box<Self>) -> Result<QueryValue, ScalarError> {
        self.val.ok_or_else(|| ScalarError::builtin("empty"))
    }
}

// ---------------------------------------------------------------------------
// max (cross-type via compare)
// ---------------------------------------------------------------------------

struct MaxAgg {
    val: Option<QueryValue>,
}

impl MaxAgg {
    fn new() -> Self {
        Self { val: None }
    }
}

impl Aggregator for MaxAgg {
    fn accumulate(&mut self, v: &QueryValue) -> Result<(), ScalarError> {
        if is_null(v) {
            return Ok(());
        }
        self.val = Some(match self.val.take() {
            None => v.clone(),
            Some(cur) => {
                if compare::compare(v, &cur) == std::cmp::Ordering::Greater {
                    v.clone()
                } else {
                    cur
                }
            }
        });
        Ok(())
    }

    fn finalize(self: Box<Self>) -> Result<QueryValue, ScalarError> {
        self.val.ok_or_else(|| ScalarError::builtin("empty"))
    }
}

// ---------------------------------------------------------------------------
// median (collect + sort via compare)
// ---------------------------------------------------------------------------

struct MedianAgg {
    vals: Vec<QueryValue>,
}

impl MedianAgg {
    fn new() -> Self {
        Self { vals: Vec::new() }
    }
}

impl Aggregator for MedianAgg {
    fn accumulate(&mut self, v: &QueryValue) -> Result<(), ScalarError> {
        if !is_null(v) {
            self.vals.push(v.clone());
        }
        Ok(())
    }

    fn finalize(mut self: Box<Self>) -> Result<QueryValue, ScalarError> {
        if self.vals.is_empty() {
            return Err(ScalarError::builtin("empty"));
        }
        self.vals.sort_by(compare::compare);
        let n = self.vals.len();
        // For odd n: middle element. For even n: lower-median (index n/2-1)
        // to avoid requiring numeric averaging of potentially non-numeric values.
        let mid = if n % 2 == 1 { n / 2 } else { n / 2 - 1 };
        Ok(self.vals.swap_remove(mid))
    }
}

// ---------------------------------------------------------------------------
// stddev (population) / variance (population) — Welford streaming state
// (RV-FUNCLIB-676F82A9)
// ---------------------------------------------------------------------------

/// Online population variance (Welford) over Decimal inputs with O(1) state.
/// Decimal operations are finite-precision and may round at each checked
/// operation; results can therefore be order-sensitive and are not exact
/// statistics. Any checked Decimal overflow or unrepresentable result returns
/// `out_of_range` rather than panicking; stddev converts variance to f64 for
/// square root.
struct Welford {
    n: i64,
    mean: Decimal,
    m2: Decimal,
}

impl Welford {
    fn new() -> Self {
        Self {
            n: 0,
            mean: Decimal::ZERO,
            m2: Decimal::ZERO,
        }
    }

    fn push(&mut self, x: Decimal) -> Result<(), ScalarError> {
        let mut next = Self {
            n: self.n,
            mean: self.mean,
            m2: self.m2,
        };
        next.n = next
            .n
            .checked_add(1)
            .ok_or_else(|| ScalarError::builtin("out_of_range"))?;
        let d = x
            .checked_sub(next.mean)
            .ok_or_else(|| ScalarError::builtin("out_of_range"))?;
        next.mean = next
            .mean
            .checked_add(
                d.checked_div(Decimal::from(next.n))
                    .ok_or_else(|| ScalarError::builtin("out_of_range"))?,
            )
            .ok_or_else(|| ScalarError::builtin("out_of_range"))?;
        let d2 = x
            .checked_sub(next.mean)
            .ok_or_else(|| ScalarError::builtin("out_of_range"))?;
        next.m2 = next
            .m2
            .checked_add(
                d.checked_mul(d2)
                    .ok_or_else(|| ScalarError::builtin("out_of_range"))?,
            )
            .ok_or_else(|| ScalarError::builtin("out_of_range"))?;
        *self = next;
        Ok(())
    }

    fn population_variance(&self) -> Result<Decimal, ScalarError> {
        self.m2
            .checked_div(Decimal::from(self.n))
            .ok_or_else(|| ScalarError::builtin("out_of_range"))
    }
}

struct StddevAgg {
    w: Welford,
}

impl StddevAgg {
    fn new() -> Self {
        Self { w: Welford::new() }
    }
}

impl Aggregator for StddevAgg {
    fn accumulate(&mut self, v: &QueryValue) -> Result<(), ScalarError> {
        if is_null(v) {
            return Ok(());
        }
        self.w.push(to_dec(v)?)
    }

    fn finalize(self: Box<Self>) -> Result<QueryValue, ScalarError> {
        if self.w.n == 0 {
            return Err(ScalarError::builtin("empty"));
        }
        let variance = self.w.population_variance()?;
        let f = variance.to_f64().unwrap_or(f64::NAN);
        let sd = f.sqrt();
        Decimal::from_f64_retain(sd)
            .map(QueryValue::Dec)
            .ok_or_else(|| ScalarError::builtin("out_of_range"))
    }
}

// ---------------------------------------------------------------------------
// variance (population)
// ---------------------------------------------------------------------------

struct VarianceAgg {
    w: Welford,
}

impl VarianceAgg {
    fn new() -> Self {
        Self { w: Welford::new() }
    }
}

impl Aggregator for VarianceAgg {
    fn accumulate(&mut self, v: &QueryValue) -> Result<(), ScalarError> {
        if is_null(v) {
            return Ok(());
        }
        self.w.push(to_dec(v)?)
    }

    fn finalize(self: Box<Self>) -> Result<QueryValue, ScalarError> {
        if self.w.n == 0 {
            return Err(ScalarError::builtin("empty"));
        }
        Ok(QueryValue::Dec(self.w.population_variance()?))
    }
}

// ---------------------------------------------------------------------------
// percentile (parameterised p in [0,1])
// ---------------------------------------------------------------------------

/// Create a factory for the percentile aggregator with the given `p`.
pub fn percentile(p: f64) -> AggFactory {
    Arc::new(move || Box::new(PercentileAgg::new(p)))
}

struct PercentileAgg {
    p: f64,
    vals: Vec<QueryValue>,
}

impl PercentileAgg {
    fn new(p: f64) -> Self {
        Self {
            p,
            vals: Vec::new(),
        }
    }
}

impl Aggregator for PercentileAgg {
    fn accumulate(&mut self, v: &QueryValue) -> Result<(), ScalarError> {
        if !is_null(v) {
            self.vals.push(v.clone());
        }
        Ok(())
    }

    fn finalize(mut self: Box<Self>) -> Result<QueryValue, ScalarError> {
        if self.vals.is_empty() {
            return Err(ScalarError::builtin("empty"));
        }
        if !(0.0..=1.0).contains(&self.p) {
            return Err(ScalarError::builtin("out_of_range"));
        }
        self.vals.sort_by(compare::compare);
        let n = self.vals.len();
        // Nearest-rank method, exact in Decimal to avoid float rounding (e.g. 0.07 * 100).
        let rank = match Decimal::from_f64(self.p)
            .and_then(|p| p.checked_mul(Decimal::from(n)))
            .map(|prod| prod.ceil())
        {
            Some(ceil) => ceil.to_usize().unwrap_or(n),
            None => (self.p * n as f64).ceil() as usize,
        };
        let idx = rank.saturating_sub(1).min(n - 1);
        Ok(self.vals.swap_remove(idx))
    }
}

// ---------------------------------------------------------------------------
// first / last
// ---------------------------------------------------------------------------

struct FirstAgg {
    val: Option<QueryValue>,
}

impl FirstAgg {
    fn new() -> Self {
        Self { val: None }
    }
}

impl Aggregator for FirstAgg {
    fn accumulate(&mut self, v: &QueryValue) -> Result<(), ScalarError> {
        if is_null(v) {
            return Ok(());
        }
        if self.val.is_none() {
            self.val = Some(v.clone());
        }
        Ok(())
    }

    fn finalize(self: Box<Self>) -> Result<QueryValue, ScalarError> {
        self.val.ok_or_else(|| ScalarError::builtin("empty"))
    }
}

struct LastAgg {
    val: Option<QueryValue>,
}

impl LastAgg {
    fn new() -> Self {
        Self { val: None }
    }
}

impl Aggregator for LastAgg {
    fn accumulate(&mut self, v: &QueryValue) -> Result<(), ScalarError> {
        if is_null(v) {
            return Ok(());
        }
        self.val = Some(v.clone());
        Ok(())
    }

    fn finalize(self: Box<Self>) -> Result<QueryValue, ScalarError> {
        self.val.ok_or_else(|| ScalarError::builtin("empty"))
    }
}

// ---------------------------------------------------------------------------
// string_agg (parameterised separator)
// ---------------------------------------------------------------------------

/// Create a factory for string_agg with the given separator.
pub fn string_agg(sep: String) -> AggFactory {
    Arc::new(move || Box::new(StringAggAgg::new(sep.clone())))
}

struct StringAggAgg {
    sep: String,
    parts: Vec<String>,
}

impl StringAggAgg {
    fn new(sep: String) -> Self {
        Self {
            sep,
            parts: Vec::new(),
        }
    }
}

impl Aggregator for StringAggAgg {
    fn accumulate(&mut self, v: &QueryValue) -> Result<(), ScalarError> {
        if is_null(v) {
            return Ok(());
        }
        match v {
            QueryValue::Str(s) => {
                self.parts.push(s.clone());
                Ok(())
            }
            _ => Err(ScalarError::builtin("type_mismatch")),
        }
    }

    fn finalize(self: Box<Self>) -> Result<QueryValue, ScalarError> {
        Ok(QueryValue::Str(self.parts.join(&self.sep)))
    }
}

// ---------------------------------------------------------------------------
// array_agg
// ---------------------------------------------------------------------------

struct ArrayAggAgg {
    items: Vec<QueryValue>,
}

impl ArrayAggAgg {
    fn new() -> Self {
        Self { items: Vec::new() }
    }
}

impl Aggregator for ArrayAggAgg {
    fn accumulate(&mut self, v: &QueryValue) -> Result<(), ScalarError> {
        // array_agg includes Nulls (collects everything).
        self.items.push(v.clone());
        Ok(())
    }

    fn finalize(self: Box<Self>) -> Result<QueryValue, ScalarError> {
        Ok(QueryValue::List(self.items))
    }
}

// ---------------------------------------------------------------------------
// bool_and / bool_or
// ---------------------------------------------------------------------------

struct BoolAndAgg {
    result: bool,
}

impl BoolAndAgg {
    fn new() -> Self {
        Self { result: true }
    }
}

impl Aggregator for BoolAndAgg {
    fn accumulate(&mut self, v: &QueryValue) -> Result<(), ScalarError> {
        if is_null(v) {
            return Ok(());
        }
        match v {
            QueryValue::Bool(b) => {
                self.result = self.result && *b;
                Ok(())
            }
            _ => Err(ScalarError::builtin("type_mismatch")),
        }
    }

    fn finalize(self: Box<Self>) -> Result<QueryValue, ScalarError> {
        // Identity for AND is true; return true even on empty input.
        Ok(QueryValue::Bool(self.result))
    }
}

struct BoolOrAgg {
    result: bool,
}

impl BoolOrAgg {
    fn new() -> Self {
        Self { result: false }
    }
}

impl Aggregator for BoolOrAgg {
    fn accumulate(&mut self, v: &QueryValue) -> Result<(), ScalarError> {
        if is_null(v) {
            return Ok(());
        }
        match v {
            QueryValue::Bool(b) => {
                self.result = self.result || *b;
                Ok(())
            }
            _ => Err(ScalarError::builtin("type_mismatch")),
        }
    }

    fn finalize(self: Box<Self>) -> Result<QueryValue, ScalarError> {
        // Identity for OR is false; return false even on empty input.
        Ok(QueryValue::Bool(self.result))
    }
}

// ---------------------------------------------------------------------------
// mode (most frequent via compare)
// ---------------------------------------------------------------------------

struct ModeAgg {
    vals: Vec<QueryValue>,
}

impl ModeAgg {
    fn new() -> Self {
        Self { vals: Vec::new() }
    }
}

impl Aggregator for ModeAgg {
    fn accumulate(&mut self, v: &QueryValue) -> Result<(), ScalarError> {
        if !is_null(v) {
            self.vals.push(v.clone());
        }
        Ok(())
    }

    fn finalize(mut self: Box<Self>) -> Result<QueryValue, ScalarError> {
        if self.vals.is_empty() {
            return Err(ScalarError::builtin("empty"));
        }
        // Sort so equal values are adjacent, then run-length count.
        self.vals.sort_by(compare::compare);
        let mut best = self.vals[0].clone();
        let mut best_count: usize = 0;
        let mut cur_count: usize = 1;
        for i in 1..self.vals.len() {
            if compare::compare(&self.vals[i], &self.vals[i - 1]) == std::cmp::Ordering::Equal {
                cur_count += 1;
            } else {
                if cur_count > best_count {
                    best_count = cur_count;
                    best = self.vals[i - 1].clone();
                }
                cur_count = 1;
            }
        }
        // Final run.
        if cur_count > best_count {
            best = self.vals[self.vals.len() - 1].clone();
        }
        Ok(best)
    }
}

// ---------------------------------------------------------------------------
// range (max - min, numeric)
// ---------------------------------------------------------------------------

struct RangeAgg {
    min: Option<Decimal>,
    max: Option<Decimal>,
}

impl RangeAgg {
    fn new() -> Self {
        Self {
            min: None,
            max: None,
        }
    }
}

impl Aggregator for RangeAgg {
    fn accumulate(&mut self, v: &QueryValue) -> Result<(), ScalarError> {
        if is_null(v) {
            return Ok(());
        }
        let d = to_dec(v)?;
        self.min = Some(match self.min {
            Some(cur) => cur.min(d),
            None => d,
        });
        self.max = Some(match self.max {
            Some(cur) => cur.max(d),
            None => d,
        });
        Ok(())
    }

    fn finalize(self: Box<Self>) -> Result<QueryValue, ScalarError> {
        match (self.min, self.max) {
            (Some(lo), Some(hi)) => hi
                .checked_sub(lo)
                .map(QueryValue::Dec)
                .ok_or_else(|| ScalarError::builtin("out_of_range")),
            _ => Ok(QueryValue::Int(0)),
        }
    }
}
