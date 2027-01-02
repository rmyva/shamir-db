use std::cmp::Ordering;

use num_bigint::BigInt;
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use shamir_funclib::scalar_resolver::ScalarResolver;
use shamir_query_types::read::{FieldId, FieldTarget, IdPath, NavStep, RefStep};
use shamir_types::codecs::interned::query_value_to_inner_with;
use shamir_types::codecs::CodecError;
use shamir_types::core::interner::{Interner, InternerKey};
use shamir_types::record_view::{cmp_big_f64, RecordRef};
use shamir_types::types::numeric_key::numeric_eq_values;
use shamir_types::types::value::{InnerValue, QueryValue, Value};
use smallvec::SmallVec;

use super::ref_nav::{dval_to_query_value, navigate_query_value, resolve_query_ref_value};
use crate::query::filter::caches::cond_cache::{compile_cond_cached, cond_cache_get};
use crate::query::filter::caches::query_ref_cache::query_ref_key;
use crate::query::filter::evaluation::filter_node::CompactPath;
use crate::query::filter::evaluation::runtime::core::eval_context::FilterContext;
use crate::query::filter::evaluation::semantics::numeric_cmp::cmp_i64_f64;
use crate::query::filter::{FilterExpr, FilterExprOp, FilterValue, Names};

/// Map a numeric field path to the `RecordRef` lens key path: every segment
/// is already a repository-published `FieldId`; the lens keys are the same
/// numbers wrapped as `InternerKey`. No interner lookup, ever.
#[inline]
pub fn id_path_keys(path: &IdPath) -> CompactPath {
    path.segments()
        .iter()
        .map(|&id| InternerKey::new(id.get()))
        .collect()
}

/// Numeric keys for a whole `IdPath` (owned `Vec` form).
#[inline]
pub fn id_path_keys_vec(path: &IdPath) -> Vec<InternerKey> {
    id_path_keys(path).to_vec()
}

/// Presentation spelling of a field id (EXPLAIN/display only). Pure lookup:
/// never admits, never invents.
#[inline]
pub(crate) fn field_spelling(interner: &Interner, id: FieldId) -> Option<String> {
    interner
        .get_str(&InternerKey::new(id.get()))
        .map(|spelling| spelling.to_string())
}

/// Dispatch a scalar with runtime-aware argon2 offloading. Multi-thread Tokio
/// runtimes hand off the worker, not the call to the blocking pool; do not call
/// from a LocalSet driven by Runtime::block_on or Handle::block_on on a
/// multi-thread runtime. Current-thread runtimes run inline and report the stall.
/// Outside a runtime, calls run inline without a warning.
pub(crate) fn call_scalar_offloaded(
    resolver: ScalarResolver,
    name: &str,
    args: Vec<QueryValue>,
) -> Option<QueryValue> {
    resolver.call_offloaded(name, &args).ok()
}

/// Extract a value from an InnerValue by a path of interned keys.
///
/// Borrowing variant: walks the record in-place without cloning the
/// resolved leaf. All filter nodes below use this — the old owned
/// variant survives only for callers outside the eval module that
/// still rely on `Option<InnerValue>`.
#[inline]
pub fn resolve_field_ref<'a>(record: &'a InnerValue, path: &[u64]) -> Option<&'a InnerValue> {
    let mut cur = record;
    for &id in path {
        match cur {
            InnerValue::Map(map) => {
                let key = InternerKey::new(id);
                cur = map.get(&key)?;
            }
            _ => return None,
        }
    }
    Some(cur)
}

/// Owned variant — pinned by `table/read_exec.rs` (two field-resolution
/// call-sites) plus unit tests. Hot filter paths use `resolve_field_ref`
/// and never call this. §5b floor: eliminable only when read_exec moves
/// those sites to the lens.
pub fn resolve_field(record: &InnerValue, path: &[u64]) -> Option<InnerValue> {
    resolve_field_ref(record, path).cloned()
}

/// Lossy numeric → `f64` for cross-type comparison (NaN on overflow). Works
/// for both `Decimal` and `BigInt` via the shared `ToPrimitive` trait.
///
/// CR-C5 (#780): this remains the deliberate, ACCEPTED-approximation path
/// for `Big`↔`F64` (and `Dec`↔`F64`) only — `F64` is itself an inherently
/// imprecise IEEE-754 column type, so comparing an exact `BigInt`/`Decimal`
/// against it can only ever mean "which `f64` is this value closest to",
/// not a bug to fix. `Big`↔`Int` and `Big`↔`Dec` no longer route through
/// this helper (see [`compare_values`]'s dedicated exact arms) — those two
/// pairs compare two EXACT types, where a lossy `f64` intermediate was a
/// genuine comparison-code bug, not an inherent-approximation tradeoff.
#[inline]
fn lossy_f64<T: ToPrimitive>(v: &T) -> f64 {
    v.to_f64().unwrap_or(f64::NAN)
}

/// Exact `Decimal` vs `BigInt` comparison via cross-multiplication —
/// CR-C5 (#780).
///
/// `Decimal` is a 96-bit fixed-point type: `dec == mantissa / 10^scale`
/// (`mantissa: i128` is already signed via [`Decimal::mantissa`];
/// `scale: u32` is the number of fractional digits). To compare it against
/// an arbitrary-precision `BigInt` without ever rounding through `f64`, both
/// sides are lifted to the same denominator and compared as exact integers:
///
/// `big_value / 1 == mantissa / 10^scale`
/// `<=>` (cross-multiply by the positive scale factor)
/// `big_value * 10^scale == mantissa`
///
/// `BigInt` arithmetic has no magnitude limit, so this is exact regardless
/// of how large `big` or how many significant digits `dec` carries. Sign is
/// handled naturally: `mantissa` is already signed and `BigInt::cmp` handles
/// negative values correctly, so no separate sign-case branching is needed.
#[inline]
fn cmp_big_dec(big: &BigInt, dec: &Decimal) -> Ordering {
    let scale_factor = BigInt::from(10u32).pow(dec.scale());
    let lhs = big * scale_factor;
    let rhs = BigInt::from(dec.mantissa());
    lhs.cmp(&rhs)
}

/// Compare two `Value<K>` scalars. Returns an `Ordering` if comparable.
///
/// C6 (#80): generic over the key type. Only the scalar arms
/// (Null/Bool/Int/F64/Str) participate, and those are key-agnostic — so this
/// serves BOTH the name-keyed filter path (`QueryValue`) and the id-keyed
/// aggregator path (`InnerValue`, until S4) with ZERO conversion at either
/// call site (anti-formal: no inner↔query bridge added). The ordering is
/// byte-identical to the previous `InnerValue`-only form.
///
/// #667: `(Null, Null) => Some(Equal)` below is a DELIBERATE choice, not an
/// oversight that happened to fall out of the match arms' ordering — callers
/// rely on it, specifically `FilterNode::ValueCompare::matches`
/// (`filter_node.rs`), which treats two resolved-to-literal-`null` operands
/// as genuinely equal (`Eq`/`Gte`/`Lte` all `true`). This is intentionally
/// different from that same `matches()`'s OTHER "nothing to compare" path —
/// a genuinely unresolvable operand (`resolve_filter_query` returning
/// `None`) — which instead makes only `Ne` `true`. See the doc comment on
/// `FilterNode::ValueCompare` for the full 3-way breakdown.
#[inline]
pub fn compare_values<K>(a: &Value<K>, b: &Value<K>) -> Option<Ordering>
where
    K: Eq + std::hash::Hash + Ord + Clone + serde::Serialize + std::fmt::Debug,
{
    match (a, b) {
        (Value::Null, Value::Null) => Some(Ordering::Equal),
        (Value::Bool(a), Value::Bool(b)) => Some(a.cmp(b)),
        (Value::Int(a), Value::Int(b)) => Some(a.cmp(b)),
        // Int<->F64: CR-D3 (#784), follow-up to CR-C5 (#780)'s own
        // re-verification finding — the plain `as f64` cast was lossy for
        // large `i64` magnitudes with NO `Big` involved (`i64::MAX` is far
        // above `2^53`, and a plain `i64` column stays `Int` all the way to
        // `i64::MAX`; only values that overflow `i64` entirely promote to
        // `Big`). Now exact via `cmp_i64_f64`'s bounds-check + floor/fract
        // technique — no `BigInt` needed, since `f64`'s 11-bit exponent
        // already covers `i64`'s full magnitude range exactly at the
        // boundaries, and any in-range value's `floor()` is a lossless i64
        // cast (see `cmp_i64_f64`'s doc comment for the full derivation).
        (Value::Int(a), Value::F64(b)) => cmp_i64_f64(*a, *b),
        (Value::F64(a), Value::Int(b)) => cmp_i64_f64(*b, *a).map(Ordering::reverse),
        (Value::F64(a), Value::F64(b)) => a.partial_cmp(b),
        (Value::Str(a), Value::Str(b)) => Some(a.cmp(b)),
        // Dec: exact for Dec/Dec and Int↔Dec (`Decimal` represents every
        // `i64` exactly); F64↔Dec uses the f64 fallback.
        (Value::Dec(a), Value::Dec(b)) => Some(a.cmp(b)),
        (Value::Int(a), Value::Dec(b)) => Some(Decimal::from(*a).cmp(b)),
        (Value::Dec(a), Value::Int(b)) => Some(a.cmp(&Decimal::from(*b))),
        (Value::F64(a), Value::Dec(b)) => a.partial_cmp(&lossy_f64(b)),
        (Value::Dec(a), Value::F64(b)) => lossy_f64(a).partial_cmp(b),
        // Big: exact `BigInt::cmp` for Big/Big (unchanged — already exact).
        (Value::Big(a), Value::Big(b)) => Some(a.cmp(b)),
        // Big<->Int: CR-C5 (#780), MUST-fix. An `i64` always converts to
        // `BigInt` losslessly (unlike the reverse `f64` conversion this
        // replaces) — compare exactly via `BigInt::cmp`, no approximation.
        (Value::Int(a), Value::Big(b)) => Some(BigInt::from(*a).cmp(b)),
        (Value::Big(a), Value::Int(b)) => Some(a.cmp(&BigInt::from(*b))),
        // Big<->F64: exact, the order the sorted index and ORDER BY use.
        (Value::F64(a), Value::Big(b)) => cmp_big_f64(b, *a).map(Ordering::reverse),
        (Value::Big(a), Value::F64(b)) => cmp_big_f64(a, *b),
        // Big<->Dec: CR-C5 (#780), SHOULD-fix. Both sides are exact types
        // (arbitrary-precision integer vs 96-bit fixed-point) — compare via
        // cross-multiplication in `BigInt` space (see `cmp_big_dec`), never
        // rounding through `f64`.
        (Value::Dec(a), Value::Big(b)) => Some(cmp_big_dec(b, a).reverse()),
        (Value::Big(a), Value::Dec(b)) => Some(cmp_big_dec(a, b)),
        // Big<->Str: FG-6. A filter literal carries a `u64 > i64::MAX` as its
        // exact decimal `String` (`lit_u64`), and rows written by earlier
        // versions may hold it as text. Equality already treats `Big(a) ==
        // Str(b)` when `b` parses to `a`; this arm extends that convention to
        // `Ordering`: if `b` parses as an
        // exact integer, compare numerically via `BigInt: Ord` (exact, no
        // precision loss); a non-numeric string is not comparable (`None`).
        (Value::Big(a), Value::Str(b)) => integer_text(b).map(|n| a.cmp(&n)),
        (Value::Str(a), Value::Big(b)) => integer_text(a).map(|n| n.cmp(b)),
        (Value::Bin(a), Value::Bin(b)) => Some(a.cmp(b)),
        _ => None,
    }
}

/// Convert a literal `FilterValue` to `QueryValue` without record/context.
///
/// C6 (#80): the name-keyed analogue of the legacy `filter_value_to_inner`.
/// Returns `None` for non-literal variants (FieldRef, QueryRef, FnCall,
/// Expr, Cond, Param, Array).
#[inline]
pub fn filter_value_to_query(fv: &FilterValue) -> Option<QueryValue> {
    match fv {
        FilterValue::Null => Some(QueryValue::Null),
        FilterValue::Bool(b) => Some(QueryValue::Bool(*b)),
        FilterValue::Int(i) => Some(QueryValue::Int(*i)),
        FilterValue::Float(f) => Some(QueryValue::F64(*f)),
        FilterValue::String(s) => Some(QueryValue::Str(s.clone())),
        FilterValue::Binary(b) => Some(QueryValue::Bin(b.clone())),
        _ => None,
    }
}

/// Convert a literal `FilterValue` to `InnerValue` without record/context.
///
/// **Legacy adapter** — kept for out-of-scope callers that still bind to
/// `InnerValue`. New filter code uses [`filter_value_to_query`] (name-keyed).
///
/// Returns `None` for non-literal variants (FieldRef, QueryRef, FnCall, Expr, Cond).
///
/// §5b floor: pinned by `table/read_planner.rs`, which encodes filter
/// literals into InnerValue index-bound keys. Eliminable only via the
/// index key-encoding boundary — not in resolve.rs scope.
#[inline]
pub fn filter_value_to_inner(fv: &FilterValue) -> Option<InnerValue> {
    match fv {
        FilterValue::Null => Some(InnerValue::Null),
        FilterValue::Bool(b) => Some(InnerValue::Bool(*b)),
        FilterValue::Int(i) => Some(InnerValue::Int(*i)),
        FilterValue::Float(f) => Some(InnerValue::F64(*f)),
        FilterValue::String(s) => Some(InnerValue::Str(s.clone())),
        FilterValue::Binary(b) => Some(InnerValue::Bin(b.clone())),
        _ => None,
    }
}

/// Resolve a `FilterValue` into a **`QueryValue`** for comparison.
///
/// C6 (#80) — this is the name-keyed hot-path resolver. It retires the
/// transient `inner→query→funclib→query→inner` round-trips that the
/// funclib ABI flip (#75) created on the filter-eval path:
///
/// - **literals** (`Null`/`Bool`/`Int`/`Float`/`String`/`Binary`) — built
///   directly as `QueryValue`.
/// - **`FieldRef`** — `record.materialize_at` still yields `InnerValue`
///   today (narrowing that lens output is a LATER stage, out of scope for
///   C6). We convert **once** at this boundary via
///   `inner_value_to_query_value`. This single lens→QueryValue
///   materialization *replaces* the old lens→InnerValue one (it is not a
///   net-new round-trip); everything downstream stays `QueryValue`.
/// - **`FnCall`** — arguments are now `QueryValue`, passed straight to
///   `ctx.scalars.call` (no `inner_value_to_query_value` on the way in);
///   the funclib result is already `QueryValue` and is returned directly
///   (no `query_value_to_inner` on the way out). **The round-trip is gone.**
/// - **`QueryRef`** / **`Param`** — return `QueryValue` directly.
///
/// Any failure (unresolvable arg, unknown function, arity/type/conversion
/// error) collapses to `None` so the comparison treats the value as absent.
pub fn resolve_filter_query(
    fv: &FilterValue,
    record: &(impl RecordRef + ?Sized),
    ctx: &FilterContext,
) -> Option<QueryValue> {
    match fv {
        FilterValue::Null => Some(QueryValue::Null),
        FilterValue::Bool(b) => Some(QueryValue::Bool(*b)),
        FilterValue::Int(i) => Some(QueryValue::Int(*i)),
        FilterValue::Float(f) => Some(QueryValue::F64(*f)),
        FilterValue::String(s) => Some(QueryValue::Str(s.clone())),
        FilterValue::Binary(b) => Some(QueryValue::Bin(b.clone())),
        FilterValue::FieldRef { path } => {
            // Field-target resolution is ID-native: `Source` paths are
            // repository-published field ids mapped straight onto lens keys
            // (no interner, no cache needed — the path IS the key). A visible
            // output slot resolves only where slots exist (HAVING's per-row
            // `slot_values`); WHERE cannot see an output slot.
            let owned_ipath;
            let ipath: &[InternerKey] = match path {
                FieldTarget::Source(path) => {
                    // F1 heritage: the pre-interned path cache is kept for
                    // allocation reuse, but the keys derive from the field
                    // ids directly — a hit and a miss build identical paths.
                    match ctx.field_path_cache.and_then(|c| c.get(path)) {
                        Some(cached) => cached.as_slice(),
                        None => {
                            owned_ipath = id_path_keys(path);
                            owned_ipath.as_slice()
                        }
                    }
                }
                FieldTarget::Output(slot) => {
                    return ctx.slot_values.get(&slot.0).cloned();
                }
                // Record identity is not addressable as a filter operand.
                FieldTarget::RecordIdentity => return None,
            };
            record
                .materialize_at(ipath)
                .and_then(|iv| ctx.resolve_query_value(&iv).ok())
        }
        FilterValue::QueryRef {
            reference: RefStep { op, steps },
        } => {
            // Document refs resolve through the PRODUCER repo's dictionary
            // (the `FieldId` keys in the referenced rows belong to the
            // producer's scope, §C), falling back to the consumer interner
            // when producer == consumer (same-repo, the default). The
            // string-keyed `QueryValue` presentation — keyed by equal
            // registered spellings — is the validated destination mapping;
            // foreign IDs are never copied or re-interned here.
            let names = ctx.ref_names(op);
            // F2: check the lazy per-scan cache first (slot RESERVED once by
            // `prescan_query_ref_cache`, e.g. `SelectProjection::new`; VALUE
            // filled lazily on the first row that hits this node via
            // `OnceLock::get_or_init`). Avoids re-running
            // `alias.strip_prefix` + `resolved_refs.get` (cheap already), the
            // STRING PATH PARSING (`find`/`usize::parse`/prefix strips, one
            // pass per segment), and the multi-step Map/List navigation walk
            // to locate the target value — on EVERY row after the first.
            //
            // UNLIKE F1's `FieldPathCache` (eagerly populated at prescan
            // time), this cache is LAZY: the resolved value depends on
            // `ctx.resolved_refs` (runtime scan data) that does NOT exist at
            // `SelectProjection::new()` time — so the prescan can only
            // RESERVE an empty `OnceLock` slot, not fill it. This is the same
            // shape `In`'s `ref_column_sets` (`filter_node.rs`) already uses.
            //
            // The cache key is the CONTENT of THIS `QueryRef` node (its
            // typed `RefStep`, via `query_ref_key`) — see
            // `query_ref_cache.rs`'s doc comment. When
            // `ctx.query_ref_cache` is `None` (every caller that hasn't
            // opted in: WHERE, `when`, `for_each`'s `over`, write-value
            // resolution), behavior is IDENTICAL to before this cache
            // existed.
            //            // F2: check the lazy per-scan cache first (slot RESERVED once by
            // `prescan_query_ref_cache`, e.g. `SelectProjection::new`; VALUE
            // filled lazily on the first row that hits this node via
            // `OnceLock::get_or_init`). The referenced result is keyed by the
            // typed `RefStep.op` slot — there is no alias string to strip and
            // no path grammar to parse: navigation is the typed `NavStep`
            // list itself.
            if let Some(cell) = ctx.query_ref_cache.and_then(|c| c.get(&query_ref_key(fv))) {
                return cell
                    .get_or_init(|| {
                        ctx.resolved_refs
                            .get(op)
                            .and_then(|qr| resolve_query_ref_value(qr, steps, names))
                    })
                    .clone();
            }
            let qr = ctx.resolved_refs.get(op)?;
            resolve_query_ref_value(qr, steps, names)
        }
        FilterValue::FnCall { call } => {
            // Args are QueryValue → straight to funclib. Result is QueryValue
            // → returned directly. Zero InnerValue, zero round-trip.
            let mut qv_args = Vec::with_capacity(call.args().len());
            for a in call.args() {
                let qv = resolve_filter_query(a, record, ctx)?;
                qv_args.push(qv);
            }
            call_scalar_offloaded(ctx.scalars.clone(), call.name(), qv_args)
        }
        FilterValue::Param { slot } => {
            // Injected sub-batch parameter, keyed by binding slot. Populated
            // by the recursive sub-batch executor (P3); empty at the top
            // level. Returned directly, no conversion.
            ctx.params.get(&slot.0).cloned()
        }
        // `$cond` ternary (#635). `condition` is compiled and evaluated
        // against the SAME `record`/`ctx` the caller already has, then the
        // selected branch (`then`/`or_else`) is itself resolved recursively
        // — it may be a literal, `$query`, `$fn`, or a nested `$cond`.
        //
        // Silent-miss inheritance: if `condition` references an undeclared
        // `$query` alias (missing from `ctx.resolved_refs`) or any other
        // unresolvable sub-value, `FilterNode::matches` treats the missing
        // comparison as non-matching (`false`) — the same silent-miss
        // semantics every other `FilterValue` already has in this codebase
        // (see `$param`-silent-miss in
        // `docs/dev-artifacts/research/oql/01-nested-batch-recursion.md`).
        // `$cond`'s condition is not special-cased; it inherits this
        // behaviour rather than introducing a new error path.
        FilterValue::Cond { cond } => {
            // Prepared plan-local cache first, then the context-local
            // cache; overlay mode used to recompile on every row (#2599).
            let matched = match ctx
                .cond_cache
                .and_then(|cache| cond_cache_get(cache, &cond.condition))
            {
                Some(node) => node.matches(record, ctx),
                None => compile_cond_cached(&ctx.local_cond_cache, &cond.condition, ctx.interner)?
                    .matches(record, ctx),
            };
            if matched {
                resolve_filter_query(&cond.then, record, ctx)
            } else {
                resolve_filter_query(&cond.or_else, record, ctx)
            }
        }
        // `$expr` — arithmetic/string/logic/comparison operators that have
        // no funclib scalar-fn equivalent (see ADR
        // `docs/dev-artifacts/design/oql-02-expr-fate-adr.md`). Every arg is
        // resolved recursively first (may itself be `$ref`/`$fn`/`$cond`/
        // nested `$expr`), then the operator is applied over the resolved
        // `QueryValue`s. Any unresolvable arg or type/arity mismatch
        // collapses to `None` (absent), same as `FnCall`.
        FilterValue::Expr { expr } => eval_filter_expr(expr, record, ctx),
        // Literal array (#653, ForEach's `over`): resolve each element
        // recursively (an element may itself be `$query`/`$fn`/`$cond`/
        // literal) and collect into a `QueryValue::List`. Any unresolvable
        // element collapses the whole array to `None`, consistent with
        // `FnCall`'s arg-resolution short-circuit above.
        FilterValue::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(resolve_filter_query(item, record, ctx)?);
            }
            Some(QueryValue::List(out))
        }
        // Row-10 literal key: a typed document key value. There is no
        // string/integer `QueryValue` representation that preserves the key
        // type (implicit casts are prohibited), so evaluation refuses it
        // here — key-typed operands require the funclib key-typed ABI.
        FilterValue::LiteralKey { .. } => None,
        // Row-10 value navigation: apply the typed steps to the current
        // record. An empty step list is the identity (the whole record).
        FilterValue::Navigation { steps } => {
            let whole = record.to_query_value(ctx.interner).ok()?;
            navigate_query_value(&whole, steps, Names::of(ctx.interner))
        }
        // Row-10 literal document argument: convert once to the presentation
        // `QueryValue` (document keys render through their registered
        // spellings; executable/reflective nodes are refused upstream).
        FilterValue::LiteralDocument { value } => {
            dval_to_query_value(value, Names::of(ctx.interner))
        }
        // The subscription event: a delivery replaces it with its value and
        // batch entry refuses it elsewhere, so none is left to evaluate.
        FilterValue::Reactive { .. } => None,
    }
}

/// Evaluate a `FilterExpr` (`$expr`) into a `QueryValue`.
///
/// Args are resolved recursively via [`resolve_filter_query`] first. Type
/// mismatches, wrong arity, or an unresolvable arg all collapse to `None`
/// (absent) — mirroring `FnCall`'s error handling, since `$expr` fills the
/// same "compute a scalar" role for operators funclib does not register.
fn eval_filter_expr(
    expr: &FilterExpr,
    record: &(impl RecordRef + ?Sized),
    ctx: &FilterContext,
) -> Option<QueryValue> {
    // Inline up to 4 args (covers every unary/binary op — the vast
    // majority — plus small `concat` calls) before spilling to heap,
    // mirroring `CompactPath`'s SmallVec convention (filter_node.rs) —
    // avoids a per-call heap allocation for the common small-arity case.
    let mut args: SmallVec<[QueryValue; 4]> = SmallVec::with_capacity(expr.args.len());
    for a in &expr.args {
        args.push(resolve_filter_query(a, record, ctx)?);
    }

    #[inline]
    fn as_f64(v: &QueryValue) -> Option<f64> {
        match v {
            QueryValue::Int(i) => Some(*i as f64),
            QueryValue::F64(f) => Some(*f),
            // Dec operand (e.g. a `$fn` result): convert via f64 so `$expr`
            // arithmetic works over Dec-valued operands. Precision loss for
            // extreme scale is accepted (same tradeoff as compare_values).
            QueryValue::Dec(d) => d.to_f64(),
            // Big operand (e.g. a promoted-u64 field): fallback only, used
            // when the other operand is float/non-integer and the operation
            // cannot be performed exactly via `as_big`/`as_dec`.
            QueryValue::Big(b) => b.to_f64(),
            _ => None,
        }
    }

    #[inline]
    fn as_str(v: &QueryValue) -> Option<&str> {
        match v {
            QueryValue::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    #[inline]
    fn as_bool(v: &QueryValue) -> Option<bool> {
        match v {
            QueryValue::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// Numeric binary op — preserves `Int` when both operands are `Int`
    /// (and the result is exact for `+`/`-`/`*`), keeps exact integer
    /// arithmetic via `Big` when either operand is a `Big` (falling back to
    /// `Dec` for decimal operands, then to `F64` for float operands).
    #[inline]
    fn as_big(v: &QueryValue) -> Option<num_bigint::BigInt> {
        match v {
            QueryValue::Big(b) => Some(b.clone()),
            QueryValue::Int(i) => Some(num_bigint::BigInt::from(*i)),
            _ => None,
        }
    }

    #[inline]
    fn as_dec(v: &QueryValue) -> Option<rust_decimal::Decimal> {
        match v {
            QueryValue::Dec(d) => Some(*d),
            QueryValue::Int(i) => Some(rust_decimal::Decimal::from(*i)),
            QueryValue::Big(b) => b
                .to_i128()
                .and_then(|n| rust_decimal::Decimal::try_from_i128_with_scale(n, 0).ok()),
            _ => None,
        }
    }

    /// Numeric binary op — preserves `Int` when both operands are `Int`
    /// (and the result is exact for `+`/`-`/`*`), keeps exact integer
    /// arithmetic via `Big` when either operand is a `Big` (falling back to
    /// `Dec` for decimal operands, then to `F64` for float operands).
    #[inline]
    fn numeric_binop(
        a: &QueryValue,
        b: &QueryValue,
        int_op: impl Fn(i64, i64) -> Option<i64>,
        big_op: impl Fn(&num_bigint::BigInt, &num_bigint::BigInt) -> num_bigint::BigInt,
        dec_op: impl Fn(rust_decimal::Decimal, rust_decimal::Decimal) -> Option<rust_decimal::Decimal>,
        float_op: impl Fn(f64, f64) -> f64,
    ) -> Option<QueryValue> {
        if let (QueryValue::Int(x), QueryValue::Int(y)) = (a, b) {
            if let Some(r) = int_op(*x, *y) {
                return Some(QueryValue::Int(r));
            }
        }
        if matches!(a, QueryValue::Big(_)) || matches!(b, QueryValue::Big(_)) {
            if let (Some(x), Some(y)) = (as_big(a), as_big(b)) {
                return Some(QueryValue::Big(big_op(&x, &y)));
            }
            if let (Some(x), Some(y)) = (as_dec(a), as_dec(b)) {
                return dec_op(x, y).map(QueryValue::Dec);
            }
        }
        let x = as_f64(a)?;
        let y = as_f64(b)?;
        Some(QueryValue::F64(float_op(x, y)))
    }

    match expr.op {
        FilterExprOp::Add => {
            let [a, b] = args.as_slice() else {
                return None;
            };
            numeric_binop(
                a,
                b,
                |x, y| x.checked_add(y),
                |x, y| x + y,
                |x, y| x.checked_add(y),
                |x, y| x + y,
            )
        }
        FilterExprOp::Sub => {
            let [a, b] = args.as_slice() else {
                return None;
            };
            numeric_binop(
                a,
                b,
                |x, y| x.checked_sub(y),
                |x, y| x - y,
                |x, y| x.checked_sub(y),
                |x, y| x - y,
            )
        }
        FilterExprOp::Mul => {
            let [a, b] = args.as_slice() else {
                return None;
            };
            numeric_binop(
                a,
                b,
                |x, y| x.checked_mul(y),
                |x, y| x * y,
                |x, y| x.checked_mul(y),
                |x, y| x * y,
            )
        }
        FilterExprOp::Div => {
            let [a, b] = args.as_slice() else {
                return None;
            };
            if matches!(a, QueryValue::Big(_)) || matches!(b, QueryValue::Big(_)) {
                if let (Some(x), Some(y)) = (as_big(a), as_big(b)) {
                    if y == BigInt::from(0) {
                        return None;
                    }
                    // An integer quotient only when nothing is left over; a
                    // fractional one goes on to the decimal division below.
                    if &x % &y == BigInt::from(0) {
                        let q = x / y;
                        return Some(
                            q.to_i64()
                                .map(QueryValue::Int)
                                .unwrap_or(QueryValue::Big(q)),
                        );
                    }
                }
                if let (Some(x), Some(y)) = (as_dec(a), as_dec(b)) {
                    if y.is_zero() {
                        return None;
                    }
                    return x.checked_div(y).map(QueryValue::Dec);
                }
            }
            let x = as_f64(a)?;
            let y = as_f64(b)?;
            if y == 0.0 {
                return None;
            }
            Some(QueryValue::F64(x / y))
        }
        FilterExprOp::Mod => {
            let [a, b] = args.as_slice() else {
                return None;
            };
            if let (QueryValue::Int(x), QueryValue::Int(y)) = (a, b) {
                if *y == 0 {
                    return None;
                }
                if let Some(r) = x.checked_rem(*y) {
                    return Some(QueryValue::Int(r));
                }
                // i64::MIN % -1 — two's-complement overflow artifact, not a
                // real undefined case (mathematically 0). Fall through to the
                // float path, mirroring numeric_binop's overflow-to-float
                // behaviour for Add/Sub/Mul.
            }
            if matches!(a, QueryValue::Big(_)) || matches!(b, QueryValue::Big(_)) {
                if let (Some(x), Some(y)) = (as_big(a), as_big(b)) {
                    if y == BigInt::from(0) {
                        return None;
                    }
                    return Some(QueryValue::Big(x % y));
                }
                if let (Some(x), Some(y)) = (as_dec(a), as_dec(b)) {
                    if y.is_zero() {
                        return None;
                    }
                    return x.checked_rem(y).map(QueryValue::Dec);
                }
            }
            let x = as_f64(a)?;
            let y = as_f64(b)?;
            if y == 0.0 {
                return None;
            }
            Some(QueryValue::F64(x % y))
        }
        FilterExprOp::Neg => {
            let [a] = args.as_slice() else {
                return None;
            };
            match a {
                QueryValue::Int(i) => i.checked_neg().map(QueryValue::Int),
                QueryValue::F64(f) => Some(QueryValue::F64(-f)),
                QueryValue::Big(b) => Some(QueryValue::Big(-b)),
                _ => None,
            }
        }
        FilterExprOp::Concat => {
            let mut out = String::new();
            for a in &args {
                out.push_str(as_str(a)?);
            }
            Some(QueryValue::Str(out))
        }
        FilterExprOp::Lower => {
            let [a] = args.as_slice() else {
                return None;
            };
            Some(QueryValue::Str(as_str(a)?.to_lowercase()))
        }
        FilterExprOp::Upper => {
            let [a] = args.as_slice() else {
                return None;
            };
            Some(QueryValue::Str(as_str(a)?.to_uppercase()))
        }
        FilterExprOp::Trim => {
            let [a] = args.as_slice() else {
                return None;
            };
            Some(QueryValue::Str(as_str(a)?.trim().to_string()))
        }
        FilterExprOp::Length => {
            let [a] = args.as_slice() else {
                return None;
            };
            Some(QueryValue::Int(as_str(a)?.chars().count() as i64))
        }
        FilterExprOp::And => {
            let [a, b] = args.as_slice() else {
                return None;
            };
            Some(QueryValue::Bool(as_bool(a)? && as_bool(b)?))
        }
        FilterExprOp::Or => {
            let [a, b] = args.as_slice() else {
                return None;
            };
            Some(QueryValue::Bool(as_bool(a)? || as_bool(b)?))
        }
        FilterExprOp::Not => {
            let [a] = args.as_slice() else {
                return None;
            };
            Some(QueryValue::Bool(!as_bool(a)?))
        }
        FilterExprOp::Eq => {
            let [a, b] = args.as_slice() else {
                return None;
            };
            Some(QueryValue::Bool(numeric_eq_values(a, b)))
        }
        FilterExprOp::Ne => {
            let [a, b] = args.as_slice() else {
                return None;
            };
            Some(QueryValue::Bool(!numeric_eq_values(a, b)))
        }
        FilterExprOp::Gt => {
            let [a, b] = args.as_slice() else {
                return None;
            };
            Some(QueryValue::Bool(
                compare_values(a, b) == Some(Ordering::Greater),
            ))
        }
        FilterExprOp::Gte => {
            let [a, b] = args.as_slice() else {
                return None;
            };
            Some(QueryValue::Bool(matches!(
                compare_values(a, b),
                Some(Ordering::Greater | Ordering::Equal)
            )))
        }
        FilterExprOp::Lt => {
            let [a, b] = args.as_slice() else {
                return None;
            };
            Some(QueryValue::Bool(
                compare_values(a, b) == Some(Ordering::Less),
            ))
        }
        FilterExprOp::Lte => {
            let [a, b] = args.as_slice() else {
                return None;
            };
            Some(QueryValue::Bool(matches!(
                compare_values(a, b),
                Some(Ordering::Less | Ordering::Equal)
            )))
        }
    }
}

/// Resolve a `FilterValue` into an `InnerValue` for comparison.
///
/// **Legacy adapter (C6 #80).** After E6, the only remaining caller is the
/// cold projection twin (`SelectProjection::project` in
/// `query/read/select_projection.rs`), which feeds `inner_to_query_value`.
/// The hot QueryValue paths (aggregate scalar-fn, `project_value`) were
/// migrated to [`resolve_filter_query`] directly (E6). This entry delegates
/// to [`resolve_filter_query`] (the name-keyed hot path) and performs a
/// single trailing `query_value_to_inner_with` conversion at the legacy
/// boundary — a documented cold adapter, NOT a hot-path round-trip. The
/// internal filter eval tree (`FilterNode::matches`) uses
/// `resolve_filter_query` directly and never crosses this seam.
///
/// Round 8 (S5c-X D2): the conversion is READ-ONLY. The legacy adapter is
/// `pub` and reachable through the read-view `filter_context`, whose
/// `interner` field must never gain ids on caller-controlled data (a
/// `FilterValue::Param` resolves to caller-supplied params). The name
/// lookup uses `Interner::get_ind` (pure lookup) and fails with a coded
/// `CodecError::Decode` when a name is not interned — no `touch_ind`, no
/// admission.
///
/// §5b floor: survives only for the legacy projection twin; dies with the
/// InnerValue axis — not reducible within resolve.rs scope.
pub fn resolve_filter_value(
    fv: &FilterValue,
    record: &(impl RecordRef + ?Sized),
    ctx: &FilterContext,
) -> Option<InnerValue> {
    let qv = resolve_filter_query(fv, record, ctx)?;
    query_value_to_inner_with(&qv, &|name| {
        ctx.interner
            .get_ind(name)
            .ok_or_else(|| CodecError::Decode(format!("field name not interned: {name}")))
    })
    .ok()
}

pub use super::ref_nav::resolve_query_ref_column;

pub fn is_column_query_ref(fv: &FilterValue) -> bool {
    matches!(
        fv,
        FilterValue::QueryRef {
            reference: RefStep { steps, .. }
        } if matches!(steps.first(), Some(NavStep::All))
    )
}

/// The integer `text` spells. `BigInt` skips `_`, which is no part of a number.
fn integer_text(text: &str) -> Option<num_bigint::BigInt> {
    (!text.contains('_')).then(|| text.parse().ok())?
}
