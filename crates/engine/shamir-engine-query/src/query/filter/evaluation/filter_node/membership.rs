//! Set-membership and FTS-count helpers for the compiled filter tree.

use std::cmp::Ordering;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use indexmap::Equivalent;
use num_bigint::BigInt;
use rust_decimal::Decimal;
use shamir_collections::TSet;
use shamir_types::record_view::{RecordRef, ScalarRef};
use shamir_types::types::numeric_key::numeric_eq_values;
use shamir_types::types::value::QueryValue;

use crate::query::filter::evaluation::runtime::core::eval_context::FilterContext;
use crate::query::filter::evaluation::semantics::numeric_cmp::cmp_i64_f64;
use crate::query::filter::evaluation::semantics::ref_nav::resolve_query_ref_value;
use crate::query::filter::evaluation::semantics::resolve::{
    is_column_query_ref, resolve_filter_query, resolve_query_ref_column,
};
use crate::query::filter::FilterValue;

pub struct RefColumnSet {
    pub(super) values: Arc<TSet<QueryValue>>,
    pub(super) has_dec: bool,
    pub(super) has_big: bool,
    pub(super) dec_big_positions: Vec<usize>,
}

/// The sets of the `All` references among `values`. A row without the value is
/// left out, as `IN` wants it; with `every_row` such a column has no set, because
/// a requirement that is not there is not met.
pub(super) fn resolve_ref_column_sets(
    values: &[FilterValue],
    ctx: &FilterContext,
    every_row: bool,
) -> Vec<Option<RefColumnSet>> {
    values
        .iter()
        .map(|value| {
            if !is_column_query_ref(value) {
                return None;
            }
            let FilterValue::QueryRef { reference } = value else {
                return None;
            };
            let qr = ctx.resolved_refs.get(&reference.op)?;
            let names = ctx.ref_names(&reference.op);
            let column = if every_row {
                let QueryValue::List(rows) = resolve_query_ref_value(qr, &reference.steps, names)?
                else {
                    return None;
                };
                rows
            } else {
                resolve_query_ref_column(qr, &reference.steps, names)
            };
            let set: TSet<QueryValue> = column.into_iter().collect();
            let has_dec = set
                .iter()
                .any(|member| matches!(member, QueryValue::Dec(_)));
            let has_big = set
                .iter()
                .any(|member| matches!(member, QueryValue::Big(_)));
            let dec_big_positions = dec_big_positions(&set);
            Some(RefColumnSet {
                values: Arc::new(set),
                has_dec,
                has_big,
                dec_big_positions,
            })
        })
        .collect()
}

/// Whether `text` is the exact decimal value of a `Dec` member. Parse only
/// when a set has a Dec flag; this helper compares decimal members alone.
fn set_contains_dec_text(set: &TSet<QueryValue>, text: &str) -> bool {
    !text.contains('_') && {
        #[cfg(test)]
        TEST_TEXT_PARSES.with(|c| c.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        Decimal::from_str_exact(text).is_ok_and(|parsed| {
            set.iter()
                .any(|member| matches!(member, QueryValue::Dec(value) if *value == parsed))
        })
    }
}

/// Whether `text` is the decimal form of a `Big` member. Parsed once and looked
/// up by hash; the same rule as `numeric_eq_values` for `Big` and `Str`.
pub(super) fn set_contains_big_text(set: &TSet<QueryValue>, text: &str) -> bool {
    !text.contains('_') && {
        #[cfg(test)]
        TEST_TEXT_PARSES.with(|c| c.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        text.parse::<BigInt>()
            .is_ok_and(|n| set.contains(&QueryValue::Big(n)))
    }
}

#[inline]
pub(super) fn set_contains_coercing(
    set: &TSet<QueryValue>,
    sr: ScalarRef<'_>,
    has_dec: bool,
    has_big: bool,
) -> bool {
    match sr {
        ScalarRef::Int(n) => {
            // Same-type probe.
            if set.contains(&QueryValue::Int(n)) {
                return true;
            }
            // Cross-type F64 probe — F-2 (#791): `n as f64` is only a
            // valid probe key when it round-trips back to `n` exactly
            // (`cmp_i64_f64(n, n as f64) == Equal`). For `|n| >= 2^53`,
            // `n as f64` can round to a DIFFERENT f64 than what the set
            // actually stores — probing that rounded value would be a
            // false miss (the real equal f64, if any, differs from the
            // rounded one) or, if the set happens to also contain that
            // unrelated rounded f64 under a different filter entry, a
            // false hit. Skip the probe entirely once exactness can't be
            // guaranteed; `TSet<QueryValue>` cannot be range-probed for
            // "any f64 equal to n" without a linear scan, and no in-set
            // f64 can equal an out-of-round-trip-range n anyway.
            let f = n as f64;
            if cmp_i64_f64(n, f) == Some(Ordering::Equal) && set.contains(&QueryValue::F64(f)) {
                return true;
            }
            // Exact fallback: Dec/Big members equal to `n`. Prepartitioned
            // (#2724): with no Dec/Big member compiled into the set the scan
            // is provably useless — skip it entirely on the fast miss.
            (has_dec || has_big) && exact_numeric_scan(set, &QueryValue::Int(n))
        }
        ScalarRef::F64(f) => {
            // NaN matches nothing (the ONE rule) — Value::PartialEq would
            // hash-equate NaNs, so a NaN probe must not reach the hashed
            // probes at all; the exact scan also skips NaN probes.
            if f.is_nan() {
                return false;
            }
            // Same-type probe.
            if set.contains(&QueryValue::F64(f)) {
                return true;
            }
            // Cross-type Int probe — F-2 (#791): exact via the shared
            // `numeric_cmp::cmp_i64_f64` instead of the old lossy bounds
            // clamp (`f >= i64::MIN as f64 && f <= i64::MAX as f64`), which
            // had the same off-by-one risk W-1/CR-D3 fixed elsewhere:
            // `i64::MAX as f64` rounds UP to `2^63` (since `i64::MAX ==
            // 2^63 - 1` is not exactly representable as `f64`), so `f ==
            // 2^63.0` incorrectly passed the old `<=` check. This function
            // only needs an equality test, not full ordering, so probe
            // every candidate `i64` whose `cmp_i64_f64` result is `Equal`.
            if f.is_finite() {
                if let Some(n) = exact_i64_equal_to_f64(f) {
                    if set.contains(&QueryValue::Int(n)) {
                        return true;
                    }
                }
            }
            // Exact fallback: Dec/Big members with the exact same value;
            // a NaN probe already returned above. Gated on the compiled
            // Numeric-member flags (#2724) — see the `Int` arm.
            (has_dec || has_big) && exact_numeric_scan(set, &QueryValue::F64(f))
        }
        ScalarRef::Null => set.contains(&QueryValue::Null),
        ScalarRef::Bool(b) => set.contains(&QueryValue::Bool(b)),
        // F-21 group: probe via a borrowed key (`StrProbe`/`BinProbe`)
        // instead of allocating an owned `QueryValue::Str(String)` /
        // `QueryValue::Bin(Vec<u8>)` per row just to hash+compare it once —
        // this was the one allocating arm left in an otherwise zero-copy
        // `scalar_at`-based probe.
        ScalarRef::Str(s) => {
            set.contains(&StrProbe(s))
                || (has_big && set_contains_big_text(set, s))
                || (has_dec && set_contains_dec_text(set, s))
        }
        ScalarRef::Bin(b) => set.contains(&BinProbe(b)),
    }
}

/// Zero-alloc probe key for `TSet<QueryValue>::contains` — hashes and
/// compares identically to `QueryValue::Str(String)` without ever
/// allocating an owned `String`/`QueryValue` per probe.
///
/// Correctness of the hash match: `Value::hash`'s `Str` arm hashes the
/// variant's discriminant followed by the `String`'s content; `String`'s
/// `Hash` impl delegates byte-for-byte to `str::hash`, so hashing the SAME
/// discriminant + the same bytes via a borrowed `&str` here (instead of an
/// owned `String`) produces an identical digest under the set's `FxHasher`.
struct StrProbe<'a>(&'a str);

impl Hash for StrProbe<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        str_discriminant().hash(state);
        self.0.hash(state);
    }
}

impl Equivalent<QueryValue> for StrProbe<'_> {
    fn equivalent(&self, key: &QueryValue) -> bool {
        matches!(key, QueryValue::Str(s) if s.as_str() == self.0)
    }
}

/// Zero-alloc probe key for `TSet<QueryValue>::contains` — the `Bin`
/// sibling of [`StrProbe`]. `Vec<u8>`'s `Hash` impl delegates to `[u8]`'s,
/// so hashing the same bytes via a borrowed `&[u8]` matches exactly.
struct BinProbe<'a>(&'a [u8]);

impl Hash for BinProbe<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        bin_discriminant().hash(state);
        self.0.hash(state);
    }
}

impl Equivalent<QueryValue> for BinProbe<'_> {
    fn equivalent(&self, key: &QueryValue) -> bool {
        matches!(key, QueryValue::Bin(b) if b.as_slice() == self.0)
    }
}

/// `QueryValue::Str`'s enum discriminant. Building `QueryValue::Str(String::new())`
/// is heap-alloc-free (`String::new()` never allocates) — this is a stack-only
/// tag extraction, not a per-probe allocation.
#[inline]
fn str_discriminant() -> std::mem::Discriminant<QueryValue> {
    std::mem::discriminant(&QueryValue::Str(String::new()))
}

/// `QueryValue::Bin`'s enum discriminant — see [`str_discriminant`].
/// `Vec::new()` never allocates.
#[inline]
fn bin_discriminant() -> std::mem::Discriminant<QueryValue> {
    std::mem::discriminant(&QueryValue::Bin(Vec::new()))
}

/// If `f` has an exact `i64` equivalent (`cmp_i64_f64(n, f) ==
/// Some(Equal)`), return that `n`. Otherwise `None` — either `f` has a
/// nonzero fractional part or is out of `i64`'s range.
///
/// `f.floor() as i64` is the only candidate that could possibly be equal
/// (any other integer differs from `f` by at least 1), so this is a single
/// `cmp_i64_f64` probe, not a search.
/// Whether a probe value needs the exact Dec/Big linear fallback: numeric
/// probes whose equal member may be stored under a different `QueryValue`
/// variant (`Dec(1)` member vs `Int(1)` probe, `Dec(0.5)` vs `F64(0.5)`,
/// etc.) that the variant-strict hashed `TSet` probes cannot reach. NaN
/// probes match nothing (S2: NaN is never equal), so they skip the scan.
#[inline]
fn probe_needs_exact_scan(qv: &QueryValue) -> bool {
    match qv {
        QueryValue::F64(f) => f.is_finite(),
        QueryValue::Int(_) | QueryValue::Dec(_) | QueryValue::Big(_) => true,
        _ => false,
    }
}

#[cfg(test)]
thread_local! {
    static TEST_TEXT_PARSES: std::sync::atomic::AtomicUsize =
        const { std::sync::atomic::AtomicUsize::new(0) };
}

/// Test oracle for parses performed by the Dec/Big text membership probes.
#[cfg(test)]
pub(crate) fn reset_text_parses() {
    TEST_TEXT_PARSES.with(|c| c.store(0, std::sync::atomic::Ordering::Relaxed));
}

/// Number of Dec/Big text parses since the last reset on this thread.
#[cfg(test)]
pub(crate) fn text_parses() -> usize {
    TEST_TEXT_PARSES.with(|c| c.load(std::sync::atomic::Ordering::Relaxed))
}

#[cfg(test)]
thread_local! {
    static TEST_EXACT_NUMERIC_SCANS: std::sync::atomic::AtomicUsize =
        const { std::sync::atomic::AtomicUsize::new(0) };
}

/// `test-util`-free test oracle: counts every actual `exact_numeric_scan`
/// call (the linear Dec/Big fallback) on this thread. Exposed to this
/// crate's tests via a `#[cfg(test)]` reexport in `filter_node`.
#[cfg(test)]
pub(crate) fn reset_exact_numeric_scans() {
    TEST_EXACT_NUMERIC_SCANS.with(|c| c.store(0, std::sync::atomic::Ordering::Relaxed));
}

/// `test-util`-free test oracle: exact-numeric fallback scans since the
/// last reset, from this crate's tests.
#[cfg(test)]
pub(crate) fn exact_numeric_scans() -> usize {
    TEST_EXACT_NUMERIC_SCANS.with(|c| c.load(std::sync::atomic::Ordering::Relaxed))
}

/// Linear exact-numeric fallback for set membership (RV-FUNCLIB-5FA455F7
/// S2): scans the set comparing every numeric member through
/// `numeric_eq_values` (exact Int↔F64/Dec/Big, F64↔Dec exact binary value,
/// NaN matches nothing). Callers run it only after the hashed fast probes
/// missed AND only when the compiled set actually has a Dec/Big member
/// (#2724) — otherwise the scan cannot match anything.
#[inline]
fn exact_numeric_scan(set: &TSet<QueryValue>, probe: &QueryValue) -> bool {
    #[cfg(test)]
    TEST_EXACT_NUMERIC_SCANS.with(|c| c.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    probe_needs_exact_scan(probe)
        && set.iter().any(|m| {
            matches!(
                m,
                QueryValue::Int(_) | QueryValue::F64(_) | QueryValue::Dec(_) | QueryValue::Big(_)
            ) && numeric_eq_values(m, probe)
        })
}

#[inline]
fn exact_i64_equal_to_f64(f: f64) -> Option<i64> {
    const I64_MIN_AS_F64: f64 = -9223372036854775808.0; // -2^63, exact
    const I64_MAX_EXCLUSIVE_UPPER_BOUND: f64 = 9223372036854775808.0; // 2^63, exact
    if !(I64_MIN_AS_F64..I64_MAX_EXCLUSIVE_UPPER_BOUND).contains(&f) {
        return None;
    }
    let candidate = f.floor() as i64;
    if cmp_i64_f64(candidate, f) == Some(std::cmp::Ordering::Equal) {
        Some(candidate)
    } else {
        None
    }
}

/// Probe a `TSet<QueryValue>` for membership using the SAME coercion rules
/// as `scalar_ref_cmp_qv` (which the old per-row linear scan used) — the
/// `QueryValue`-native sibling of [`set_contains_coercing`].
///
/// This closes the gap acknowledged in the `InSet` comment (~line 448):
/// the all-literal fast-path nodes (`InSet`, `ContainsAnySet`,
/// `ContainsAllSet`) previously used exact `TSet::contains`/`swap_remove`,
/// so `{"$in": [1.0]}` against an `Int(1)` field did NOT match — while the
/// dynamic branch (`FilterNode::In`) DID match via `set_contains_coercing`
/// /`scalar_ref_cmp_qv`. A filter's answer must not depend on whether its
/// value list happens to be fully literal.
///
/// Coercion rules (identical to [`set_contains_coercing`]):
/// - `Int(n)`  → probe `Int(n)` AND, if `n as f64` round-trips exactly back
///   to `n`, `F64(n as f64)`.
/// - `F64(f)`  → probe `F64(f)` AND, if `f` has an exact `i64` equivalent,
///   `Int(that i64)`.
/// - Other types → single exact probe (no cross-type coercion).
///
/// F-2 (#791): both cross-type probes now go through the shared exact
/// comparator (`numeric_cmp::cmp_i64_f64` via [`exact_i64_equal_to_f64`] /
/// the round-trip check below) instead of the old lossy `as f64`/`as i64`
/// casts + a bounds clamp that had the same off-by-one risk W-1/CR-D3 fixed
/// elsewhere (`i64::MAX as f64` rounds up to the exact power of two `2^63`,
/// so a naive `f <= i64::MAX as f64` clamp wrongly passes `f == 2^63.0`).
#[inline]
pub(super) fn set_contains_coercing_qv(
    set: &TSet<QueryValue>,
    qv: &QueryValue,
    has_dec: bool,
    has_big: bool,
) -> bool {
    match qv {
        QueryValue::List(_) | QueryValue::Map(_) | QueryValue::Set(_) => false,
        QueryValue::Int(n) => {
            if set.contains(qv) {
                return true;
            }
            let f = *n as f64;
            if cmp_i64_f64(*n, f) == Some(Ordering::Equal) && set.contains(&QueryValue::F64(f)) {
                return true;
            }
            (has_dec || has_big) && exact_numeric_scan(set, qv)
        }
        QueryValue::F64(f) => {
            if f.is_nan() {
                return false;
            }
            if set.contains(qv) {
                return true;
            }
            if f.is_finite() {
                if let Some(n) = exact_i64_equal_to_f64(*f) {
                    if set.contains(&QueryValue::Int(n)) {
                        return true;
                    }
                }
            }
            (has_dec || has_big) && exact_numeric_scan(set, qv)
        }
        QueryValue::Str(text) => {
            set.contains(qv)
                || (has_big && set_contains_big_text(set, text))
                || (has_dec && set_contains_dec_text(set, text))
        }
        QueryValue::Dec(_) => {
            set.contains(qv) || set.iter().any(|member| membership_values_equal(qv, member))
        }
        QueryValue::Big(_) => {
            set.contains(qv) || set.iter().any(|member| numeric_eq_values(member, qv))
        }
        _ => set.contains(qv),
    }
}

fn matching_indices(
    values: &TSet<QueryValue>,
    numeric: &[usize],
    item: &QueryValue,
    mut mark: impl FnMut(usize),
) {
    if matches!(item, QueryValue::Big(_) | QueryValue::Dec(_)) {
        for (index, required) in values.iter().enumerate() {
            if membership_values_equal(item, required) {
                mark(index);
            }
        }
        return;
    }
    if let QueryValue::Str(text) = item {
        let has_dec = numeric.iter().any(|&index| {
            values
                .get_index(index)
                .is_some_and(|value| matches!(value, QueryValue::Dec(_)))
        });
        let has_big = numeric.iter().any(|&index| {
            values
                .get_index(index)
                .is_some_and(|value| matches!(value, QueryValue::Big(_)))
        });
        let parsed_dec = (has_dec && !text.contains('_'))
            .then(|| Decimal::from_str_exact(text).ok())
            .flatten();
        let parsed_big = (has_big && !text.contains('_'))
            .then(|| text.parse::<BigInt>().ok())
            .flatten();
        for &index in numeric {
            let Some(required) = values.get_index(index) else {
                continue;
            };
            let matches = match required {
                QueryValue::Dec(value) => parsed_dec.is_some_and(|parsed| parsed == *value),
                QueryValue::Big(value) => parsed_big.as_ref().is_some_and(|parsed| parsed == value),
                _ => false,
            };
            if matches {
                mark(index);
            }
        }
    }
    if matches!(item, QueryValue::Int(_) | QueryValue::F64(_)) {
        for &index in numeric {
            if values
                .get_index(index)
                .is_some_and(|required| numeric_eq_values(item, required))
            {
                mark(index);
            }
        }
    }
    let mut probe = |candidate: &QueryValue| {
        if let Some(index) = values.get_index_of(candidate) {
            if numeric_eq_values(item, candidate) {
                mark(index);
            }
        }
    };
    match item {
        QueryValue::F64(f) if f.is_nan() => {}
        QueryValue::Int(n) => {
            probe(item);
            probe(&QueryValue::F64(*n as f64));
        }
        QueryValue::F64(f) => {
            probe(item);
            if let Some(n) = exact_i64_equal_to_f64(*f) {
                probe(&QueryValue::Int(n));
            }
        }
        QueryValue::Str(_) | QueryValue::Null | QueryValue::Bool(_) | QueryValue::Bin(_) => {
            probe(item)
        }
        QueryValue::List(_) | QueryValue::Set(_) | QueryValue::Map(_) => {}
        _ => {}
    }
}

fn dec_text_equals(text: &str, required: &QueryValue) -> bool {
    if text.contains('_') {
        return false;
    }
    let QueryValue::Dec(required) = required else {
        return false;
    };
    Decimal::from_str_exact(text).is_ok_and(|parsed| parsed == *required)
}

#[inline]
pub(super) fn membership_values_equal(left: &QueryValue, right: &QueryValue) -> bool {
    if numeric_eq_values(left, right) {
        return true;
    }
    match (left, right) {
        (QueryValue::Str(text), QueryValue::Dec(_)) => dec_text_equals(text, right),
        (QueryValue::Dec(_), QueryValue::Str(text)) => dec_text_equals(text, left),
        _ => false,
    }
}

#[inline]
pub(super) fn collection_contains_value(field_qv: &QueryValue, value: &QueryValue) -> bool {
    match field_qv {
        QueryValue::List(list) => list.iter().any(|item| membership_values_equal(item, value)),
        QueryValue::Set(set) => set.iter().any(|item| membership_values_equal(item, value)),
        _ => false,
    }
}

#[inline]
pub(super) fn contains_any_set_match(
    field_qv: &QueryValue,
    values: &TSet<QueryValue>,
    has_dec: bool,
    has_big: bool,
) -> bool {
    let contains = |item: &QueryValue| set_contains_coercing_qv(values, item, has_dec, has_big);
    match field_qv {
        QueryValue::List(list) => list.iter().any(contains),
        QueryValue::Set(set) => set.iter().any(contains),
        _ => false,
    }
}

pub(super) fn contains_any_dynamic_match(
    field_qv: &QueryValue,
    values: &[FilterValue],
    pre_resolved: &[Option<QueryValue>],
    ref_column_sets: &std::sync::OnceLock<Vec<Option<RefColumnSet>>>,
    record: &(impl RecordRef + ?Sized),
    ctx: &FilterContext,
) -> bool {
    let columns = ref_column_sets.get_or_init(|| resolve_ref_column_sets(values, ctx, false));
    values.iter().enumerate().any(|(index, value)| {
        if is_column_query_ref(value) {
            return columns[index].as_ref().is_some_and(|column| {
                contains_any_set_match(field_qv, &column.values, column.has_dec, column.has_big)
            });
        }
        match &pre_resolved[index] {
            Some(literal) => collection_contains_value(field_qv, literal),
            None => resolve_filter_query(value, record, ctx)
                .is_some_and(|resolved| collection_contains_value(field_qv, &resolved)),
        }
    })
}

pub(super) fn contains_all_dynamic_match(
    field_qv: &QueryValue,
    values: &[FilterValue],
    pre_resolved: &[Option<QueryValue>],
    ref_column_sets: &std::sync::OnceLock<Vec<Option<RefColumnSet>>>,
    record: &(impl RecordRef + ?Sized),
    ctx: &FilterContext,
) -> bool {
    let columns = ref_column_sets.get_or_init(|| resolve_ref_column_sets(values, ctx, true));
    values.iter().enumerate().all(|(index, value)| {
        if is_column_query_ref(value) {
            return columns[index].as_ref().is_some_and(|column| {
                contains_all_set_match(field_qv, &column.values, &column.dec_big_positions)
            });
        }
        match &pre_resolved[index] {
            Some(literal) => collection_contains_value(field_qv, literal),
            None => resolve_filter_query(value, record, ctx)
                .is_some_and(|resolved| collection_contains_value(field_qv, &resolved)),
        }
    })
}

#[inline]
pub(super) fn contains_all_set_match(
    field_qv: &QueryValue,
    values: &TSet<QueryValue>,
    dec_big_positions: &[usize],
) -> bool {
    match field_qv {
        QueryValue::List(list) => contains_all_scan(list.iter(), values, dec_big_positions),
        QueryValue::Set(set) => contains_all_scan(set.iter(), values, dec_big_positions),
        _ => false,
    }
}

/// Dec/Big member positions in a compiled literal set, precomputed ONCE at
/// compile time (#2724) instead of rebuilt from all M requirements on every
/// row. Returned in set order, so the indices remain valid bitmask marks.
pub(crate) fn dec_big_positions(values: &TSet<QueryValue>) -> Vec<usize> {
    values
        .iter()
        .enumerate()
        .filter_map(|(index, value)| {
            matches!(value, QueryValue::Big(_) | QueryValue::Dec(_)).then_some(index)
        })
        .collect()
}

/// Single pass over `field_items`, marking each required value in `values`
/// found via a bitmask instead of `swap_remove`-ing it out of a per-record
/// clone. `values.len() <= 64` (the overwhelming common case) uses a `u64`
/// bitmask — zero heap allocation, mirroring `FilterNode::FtsMatch`'s
/// AND-mode bitmask a few arms up. Larger sets fall back to a `Vec<bool>`,
/// still far cheaper than cloning N owned `QueryValue`s every row.
///
/// An empty `values` set is vacuously satisfied (mirrors the old
/// `remaining.is_empty()` check starting true when `values` was empty).
fn contains_all_scan<'a>(
    field_items: impl Iterator<Item = &'a QueryValue>,
    values: &TSet<QueryValue>,
    dec_big_positions: &[usize],
) -> bool {
    let n = values.len();
    if n == 0 {
        return true;
    }
    // #2724: the Dec/Big positions are precomputed at compile time and
    // passed in — the old per-row rebuild visited all M requirements on
    // every record before even looking at the field.
    let numeric = dec_big_positions;
    if n <= 64 {
        let target: u64 = if n == 64 { u64::MAX } else { (1u64 << n) - 1 };
        let mut seen: u64 = 0;
        for item in field_items {
            matching_indices(values, numeric, item, |idx| seen |= 1u64 << idx);
            if seen == target {
                return true;
            }
        }
        seen == target
    } else {
        let mut seen = vec![false; n];
        let mut remaining = n;
        for item in field_items {
            matching_indices(values, numeric, item, |idx| {
                if !seen[idx] {
                    seen[idx] = true;
                    remaining -= 1;
                }
            });
            if remaining == 0 {
                return true;
            }
        }
        remaining == 0
    }
}
