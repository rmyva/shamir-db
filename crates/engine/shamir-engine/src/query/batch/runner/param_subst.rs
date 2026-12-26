//! Generalized write-value marker resolution — `$param`/`$query`/`$fn`/
//! `$cond`/`$expr`.
//!
//! #641: `InsertOp.values`/`UpdateOp.set`/`SetOp.{key,value}` are typed as
//! plain `QueryValue` on the wire (no dedicated "expression" wire format).
//! A `QueryValue::Map` with exactly one reserved key
//! (`$param`/`$query`/`$fn`/`$cond`/`$expr`) is a MARKER, not a literal
//! document field, and must be resolved against the batch's `FilterContext`
//! before the value reaches the storage layer — otherwise the literal
//! marker map (e.g. `{"$query": "@orders", "path": "[0].id"}`) gets written
//! to disk verbatim instead of the value it points to.
//!
//! This module originally only handled `$param` (the narrowest case, no
//! `FilterContext`/record needed — just a name→value lookup in the current
//! params scope; `contains_param_ref`/`substitute_params` were its two
//! functions). It is generalized here to recognize all FOUR additional
//! reserved markers by reusing the exact SAME "exactly one reserved key"
//! detection convention, then resolving non-`$param` markers through
//! `FilterValue`/`resolve_filter_query` — the same machinery WHERE/`when`/
//! `for_each`'s `over` already use. `contains_param_ref` keeps its original
//! name (only its detection set grew) since it is still the fast marker
//! pre-scan every write dispatch site calls first.
//!
//! **`$ref` (`FilterValue::FieldRef`) is explicitly OUT OF SCOPE.** Resolving
//! a same-document field reference (e.g. `{"total": {"$expr": {"op": "add",
//! "args": [{"$ref": ["a"]}, {"$ref": ["b"]}]}}}`) would require the
//! partially-built document as record context — but at the point this
//! resolver runs (before the row is validated/normalized by the write
//! executor) there is no meaningful "record" to resolve a field path
//! against, only the raw values supplied by the caller. This mirrors `when`'s
//! documented exclusion of field-based comparisons (`resolve_skip` in
//! `query_runner.rs`): both contexts have no per-row record, so `$ref` inside
//! either one silently falls through to `resolve_filter_query`'s existing
//! `FieldRef` handling, which resolves against the dummy `InnerValue::Null`
//! record used here — i.e. it always misses (returns `None`), the same
//! "absent" semantics every other unresolvable `FilterValue` already has in
//! this codebase. A future task can thread real partial-document context
//! through if `$ref`-inside-write-value support is ever requested.
//!
//! No wire format change: a marker is just a `QueryValue::Map` that happens
//! to carry one of the reserved keys — the SAME convention `$param` already
//! established and that OQL relies on throughout (WHERE, `when`, `for_each`'s
//! `over`).

use crate::query::filter::PatternBudget;
use serde_bytes::ByteBuf;
use shamir_query_types::write::DVal;
use shamir_types::types::value::{InnerValue, QueryValue};

use crate::query::filter::{resolve_filter_query, FilterContext, FilterValue};

/// `true` iff `fv` is a `FilterValue::FieldRef` (`$ref`) itself, or contains
/// one ANYWHERE at any depth inside its operands.
///
/// Used to detect the one write-value shape the batch-level resolver
/// (`resolve_write_value`) must NOT attempt to resolve: a `$fn` call whose
/// `args` reference a sibling field in the SAME row via `$ref` (e.g.
/// `{"$fn": {"name": "strings/lower", "args": [{"$ref": ["email"]}]}}`).
/// That reference is only meaningful once the real per-row record exists —
/// which is the table layer's job (`write_helpers::resolve_computed_record`),
/// not this pre-execution marker resolver (see the `DUMMY_RECORD` doc comment
/// above for why `$ref` is out of scope here).
///
/// Recurses into `FnCall` args, `Expr` args, `Cond`'s `then`/`or_else`
/// branches, and `Array` elements. `Cond`'s `condition` field is a `Filter`
/// (a much larger, differently-shaped tree — `Eq`/`And`/`Or`/`ValueCompare`/…)
/// rather than a `FilterValue`; walking it fully would need a parallel
/// `Filter`-level recursion for a shape `is_computed_field` (table layer)
/// never supports wrapped in `$cond` anyway (see this module's own out-of-
/// scope note and the brief this fix implements). Instead, conservatively
/// treat ANY `Cond` as "may contain a `$ref`" — this only affects whether a
/// `$cond`-wrapped value takes the pass-through-to-table-layer path (which
/// the table layer doesn't understand either and will error on) vs. the
/// resolve-now path (which already errors on `$ref` misses today); either
/// way an actual `$ref` inside a `$cond`'s condition was never resolvable by
/// this resolver, so this is not a behavior regression for any case that
/// worked before.
fn filter_value_contains_field_ref(fv: &FilterValue) -> bool {
    match fv {
        FilterValue::FieldRef { .. } => true,
        FilterValue::FnCall { call } => call.args().iter().any(filter_value_contains_field_ref),
        FilterValue::Expr { expr } => expr.args.iter().any(filter_value_contains_field_ref),
        FilterValue::Cond { .. } => true,
        FilterValue::Array(items) => items.iter().any(filter_value_contains_field_ref),
        _ => false,
    }
}

/// `true` iff `map` is a marker node: it carries EXACTLY ONE of the reserved
/// marker keys (`$param`/`$query`/`$fn`/`$cond`/`$expr`), plus — for
/// `$query` only — its own optional companion `path` key.
///
/// This mirrors `$param`'s original single-key check, generalized to the
/// wire shape each marker actually has: `$param`/`$fn`/`$cond`/`$expr` are
/// ALWAYS a single-key map (`{"$param": "name"}`, `{"$fn": ...}`,
/// `{"$cond": {...}}`, `{"$expr": {...}}`), but `FilterValue::QueryRef`'s
/// serde shape is `{"$query": "<alias>", "path"?: "<path>"}` — a SECOND
/// top-level key (`path`) is the normal, common case whenever the `$query`
/// ref carries a path (e.g. `qref("users", "[0].id")` — see
/// `shamir-query-builder`'s `val::filter_value::qref`). Treating `path`'s
/// presence as disqualifying would silently fail to detect the single most
/// common `$query` shape in the entire codebase.
///
/// A map with a reserved key AND any OTHER unexpected extra key (not `path`
/// alongside `$query`) is intentionally NOT treated as a marker here — it
/// recurses as a plain nested object instead, so a document that
/// legitimately has a field literally named one of these 5 reserved words
/// (extremely unlikely, but not disallowed) doesn't accidentally trip
/// resolution when it also happens to carry unrelated sibling keys.
#[inline]
fn filter_value_is_marker(fv: &FilterValue) -> bool {
    matches!(
        fv,
        FilterValue::QueryRef { .. }
            | FilterValue::FnCall { .. }
            | FilterValue::Expr { .. }
            | FilterValue::Cond { .. }
            | FilterValue::Param { .. }
    )
}

/// Return `true` if `value` contains any reserved marker node
/// (`$param`/`$query`/`$fn`/`$cond`/`$expr`) at any depth.
///
/// This is the fast pre-scan every write dispatch site (`Insert`/`Update`/
/// `Set` in `query_runner.rs`) calls first: the overwhelming common case
/// (plain literal document writes) has zero marker nodes, so callers skip
/// the per-node resolution walk entirely and pay only a cheap clone.
pub(in crate::query::batch) fn contains_param_ref(value: &DVal) -> bool {
    match value {
        DVal::Map(map) => map.values().any(contains_param_ref),
        DVal::Array(arr) => arr.iter().any(contains_param_ref),
        DVal::Executable(fv) => filter_value_is_marker(fv),
        _ => false,
    }
}

/// A dummy/null record used as the `RecordRef` argument to
/// `resolve_filter_query` when resolving write-value markers. There is no
/// real record at this point in the write path (the row itself is what's
/// being constructed) — this is the SAME "no real record" pattern already
/// established by `when`'s `resolve_skip` and `for_each`'s `over` resolution
/// (both use `InnerValue::Null` for the identical reason: `$ref`/`FieldRef`
/// is not meaningful in this context and is out of scope here too).
const DUMMY_RECORD: InnerValue = InnerValue::Null;

/// Error detail for a write-value marker that failed to resolve.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub(in crate::query::batch) enum WriteValueError {
    /// A `$query`/`$fn`/`$cond`/`$expr` marker failed to resolve (malformed
    /// payload, unknown alias/function, etc). Carries a human-readable
    /// description of the offending marker for the error message.
    #[error("{0}")]
    MalformedMarker(String),
    /// An unbound `$param` slot in a write value. Distinct from a
    /// malformed `$query`/`$fn` marker: it classifies as `unbound_param`.
    #[error("$param slot {0} is not bound in the current scope")]
    UnboundParam(u64),
    /// A marker nested past the filter bound; carries the guard's message.
    #[error("{0}")]
    NestingTooDeep(String),
}

/// Recursively resolve ALL reserved markers (`$param`/`$query`/`$fn`/`$cond`/
/// `$expr`) inside a write-row value (`InsertOp.values[i]`/`UpdateOp.set`/
/// `SetOp.{key,value}`).
///
/// This is the generalized resolver the Insert/Update/Set dispatch arms in
/// `query_runner.rs` call. It walks the value tree and, at each `Map` node,
/// checks FIRST whether the node is itself a full marker (`is_marker_map`)
/// — if so, the marker is resolved (see below) — otherwise it recurses into
/// the map's fields/list elements.
///
/// **Resolution strategy**:
/// - `$param` keeps its original cheap, context-free path: a bare name→value
///   lookup directly in `ctx.params` (no `FilterContext`/`FilterValue`
///   round-trip needed, since its payload is always a bare string) — this is
///   the pre-existing behavior, unchanged, and pinned by the regression
///   test.
/// - `$query`/`$fn`/`$cond`/`$expr`: the single-key `QueryValue::Map` is
///   converted to a `FilterValue` via a raw msgpack round-trip (serialize
///   the `QueryValue`, deserialize as `FilterValue` — this works because a
///   `FilterValue`'s wire encoding for `QueryRef`/`FnCall`/`Cond`/`Expr` IS
///   exactly this single-reserved-key map shape), then resolved via `resolve_filter_query` against `ctx` and the
///   dummy/null record (see [`DUMMY_RECORD`]'s doc comment — `$ref` is out
///   of scope here).
///
/// **Fast path**: pre-scan the tree for ANY marker node via
/// `contains_param_ref`. If none exist, return a clone immediately — no
/// per-node allocation for the common case where write values are plain
/// records with no markers at all.
///
/// **Errors are HARD failures** — never a silent literal pass-through. These
/// 5 reserved key names should not naturally collide with real document
/// field names, so a marker that fails to resolve (malformed payload,
/// unbound `$param`, unknown alias/function, …) is virtually always a caller
/// mistake, matching `$param`'s pre-existing "error on unbound" philosophy.
/// See [`WriteValueError`].
pub(in crate::query::batch) fn resolve_write_value(
    value: &DVal,
    ctx: &FilterContext,
) -> Result<DVal, WriteValueError> {
    // Fast path: if the tree has no marker nodes at all, skip the walk
    // entirely (the overwhelming common case: plain literal document writes).
    if !contains_param_ref(value) {
        return Ok(value.clone());
    }
    resolve_write_value_inner(value, ctx)
}

fn dval_contains_executable(value: &DVal) -> bool {
    match value {
        DVal::Executable(_) => true,
        DVal::Map(map) => map.values().any(dval_contains_executable),
        DVal::Array(values) => values.iter().any(dval_contains_executable),
        _ => false,
    }
}

fn resolve_insert_dval(value: &DVal, ctx: &FilterContext) -> Result<DVal, WriteValueError> {
    match value {
        DVal::Map(map) => {
            let mut new_map = shamir_types::types::common::new_map();
            for (k, v) in map {
                new_map.insert(*k, resolve_insert_dval(v, ctx)?);
            }
            Ok(DVal::Map(new_map))
        }
        DVal::Array(values) => values
            .iter()
            .map(|v| resolve_insert_dval(v, ctx))
            .collect::<Result<Vec<_>, _>>()
            .map(DVal::Array),
        DVal::Executable(fv) => {
            // A same-row `$fn($ref)` has no per-row record at batch
            // resolution time: pass it through UNCHANGED so the table layer
            // resolves it against the row's own literal sibling fields
            // (`resolve_computed_dval`). `$fn` over literal args and every
            // other marker kind still resolve below.
            if let FilterValue::FnCall { call } = fv {
                if call.args().iter().any(filter_value_contains_field_ref) {
                    return Ok(value.clone());
                }
            }
            if let FilterValue::Param { slot } = fv {
                return match ctx.params.get(&slot.0) {
                    Some(v) => query_value_to_dval(v, ctx),
                    None => Err(WriteValueError::UnboundParam(slot.0)),
                };
            }
            if !filter_value_is_marker(fv) {
                return Ok(value.clone());
            }
            validate_marker_guards(fv, value)?;
            resolve_filter_query(fv, &DUMMY_RECORD, ctx)
                .ok_or_else(|| {
                    WriteValueError::MalformedMarker(format!(
                        "insert record operand {value:?} failed to resolve (unknown \
                         alias/function, or a nested reference that itself did not resolve)"
                    ))
                })
                .and_then(|qv| query_value_to_dval(&qv, ctx))
        }
        other => Ok(other.clone()),
    }
}

/// Resolve INSERT record templates (wire §8–§9) BEFORE staging.
///
/// Each element of `InsertOp::records_idmsgpack` is one BIN holding one
/// record. A record that contains any EXT +1 executable operand (a
/// "template") must be resolved against the current scope's
/// [`FilterContext`] and re-encoded as a literal id-keyed row: the table
/// layer's INSERT preflight admits only literal storage rows and refuses
/// executable operands. Literal records keep their original bytes verbatim
/// (§8: stage literal bytes only when validation/transforms leave the row
/// unchanged).
///
/// Resolution reuses the exact marker machinery of
/// [`resolve_write_value`]: a strict numeric `DVal` decode (canonical BIN
/// field keys, unsigned-integer strictness), per-marker
/// `resolve_filter_query` evaluation against the dummy record (no per-row
/// context exists before staging), and a canonical re-encode. Errors are
/// HARD failures — an unresolvable operand can never be staged.
///
/// Returns `None` when NO record is a template (the overwhelming common
/// case): callers keep the original op untouched. `Some(records)` carries
/// the row sequence in the original declaration order with only the
/// template rows replaced — never partitioned or reordered (§8).
pub(in crate::query::batch) fn resolve_insert_records(
    records: &[ByteBuf],
    ctx: &FilterContext,
) -> Result<Option<Vec<ByteBuf>>, WriteValueError> {
    let mut resolved: Option<Vec<ByteBuf>> = None;
    for (index, record) in records.iter().enumerate() {
        // Literal fast path: a record that is not a strict numeric DVal
        // (or carries no EXT +1 operand) cannot be a template — keep the
        // original bytes verbatim; the table layer's own preflight
        // validates them.
        let Ok(dval) = shamir_query_types::wire::codec::wire_decode::<DVal>(record.as_slice())
        else {
            continue;
        };
        if !dval_contains_executable(&dval) {
            continue;
        }
        let resolved_record = resolve_insert_dval(&dval, ctx)?;
        let bytes =
            shamir_query_types::wire::codec::wire_encode(&resolved_record).map_err(|error| {
                WriteValueError::MalformedMarker(format!(
                    "resolved insert record {index} failed to re-encode: {error}"
                ))
            })?;
        resolved.get_or_insert_with(|| records.to_vec())[index] = ByteBuf::from(bytes);
    }
    Ok(resolved)
}

fn validate_marker_guards(marker: &FilterValue, original: &DVal) -> Result<(), WriteValueError> {
    shamir_query_types::filter::check_filter_value_depth(marker)
        .map_err(WriteValueError::NestingTooDeep)?;
    let mut patterns = PatternBudget::default();
    crate::query::filter::check_filter_value_patterns(marker, &mut patterns).map_err(|message| {
        WriteValueError::MalformedMarker(format!(
            "marker {:?} failed executable filter guards: {message}",
            original
        ))
    })
}
fn query_value_to_dval(qv: &QueryValue, ctx: &FilterContext) -> Result<DVal, WriteValueError> {
    let not_representable = |value: &QueryValue| {
        WriteValueError::MalformedMarker(format!(
            "resolved value {value:?} cannot be embedded in a write operand"
        ))
    };
    match qv {
        QueryValue::Null => Ok(DVal::Null),
        QueryValue::Bool(v) => Ok(DVal::Bool(*v)),
        QueryValue::Int(v) => Ok(DVal::Int(*v)),
        QueryValue::F64(v) => Ok(DVal::Float(*v)),
        QueryValue::Str(v) => Ok(DVal::String(v.clone())),
        QueryValue::Bin(v) => Ok(DVal::Binary(v.clone())),
        QueryValue::Big(v) => {
            // Big scalars embed only as canonical DVal numerics:
            // - zero becomes DVal::Int(0);
            // - any magnitude within the signed range (<= i64::MAX)
            //   becomes DVal::Int (signed values round-trip as Int);
            // - the special negative magnitude i64::MAX + 1 becomes
            //   DVal::Int(i64::MIN) exactly;
            // - a positive value strictly above i64::MAX with an exact
            //   u64 conversion becomes DVal::Uint (DVal's Uint invariant
            //   requires > i64::MAX).
            // Anything else (positive above u64::MAX, negative below
            // i64::MIN) has NO exact DVal representation — fail closed
            // rather than truncate or wrap (`DVal::Float` would silently
            // lose precision).
            // `iter_u64_digits` is an inherent `BigInt` API (no
            // `num_traits::ToPrimitive` needed): at most one limb means
            // the magnitude fits `u64` exactly.
            if v.sign() == num_bigint::Sign::NoSign {
                return Ok(DVal::Int(0));
            }
            let mut digits = v.iter_u64_digits();
            let lo = digits.next().unwrap_or(0);
            if digits.next().is_none() {
                if lo <= i64::MAX as u64 {
                    // Signed range (positive or negative magnitude):
                    // exact via i64 cast; the sign direction is the only
                    // remaining choice.
                    return Ok(DVal::Int(if v.sign() == num_bigint::Sign::Minus {
                        -(lo as i64)
                    } else {
                        lo as i64
                    }));
                }
                if lo == i64::MAX as u64 + 1 && v.sign() == num_bigint::Sign::Minus {
                    // Exactly i64::MAX + 1 as a negative magnitude is
                    // i64::MIN — representable in Int despite the
                    // magnitude exceeding i64::MAX.
                    return Ok(DVal::Int(i64::MIN));
                }
                if v.sign() == num_bigint::Sign::Plus {
                    // Positive strictly above i64::MAX and within u64.
                    return Ok(DVal::Uint(lo));
                }
            }
            Err(not_representable(qv))
        }
        QueryValue::List(items) => items
            .iter()
            .map(|item| query_value_to_dval(item, ctx))
            .collect::<Result<Vec<_>, _>>()
            .map(DVal::Array),
        QueryValue::Map(map) => {
            // A resolved marker can legitimately return a document (or an
            // array of documents): these are valid DVal literals. Every key
            // is a USER field spelling (`QueryValue::Map` keys are strings),
            // while a `DVal::Map` is keyed by `FieldId` — so each key must
            // be looked up through the current table's interner. There is NO
            // interning here: a key that is not already registered fails
            // closed (`resolve_interner_id` returns `None`), because a
            // dynamic, query-returned key must never silently mint a new
            // field identity. Existing ids pass through unchanged.
            let mut new_map = shamir_types::types::common::new_map();
            for (key, value) in map {
                let field_id = ctx
                    .resolve_interner_id(key)
                    .and_then(shamir_query_types::read::FieldId::new)
                    .ok_or_else(|| {
                        WriteValueError::MalformedMarker(format!(
                            "resolved document field {key:?} is not registered in the current \
                         table's interner (dynamic keys must already exist; refusing to \
                         intern/guess)"
                        ))
                    })?;
                new_map.insert(field_id, query_value_to_dval(value, ctx)?);
            }
            Ok(DVal::Map(new_map))
        }
        other => Err(not_representable(other)),
    }
}

fn resolve_write_value_inner(value: &DVal, ctx: &FilterContext) -> Result<DVal, WriteValueError> {
    match value {
        DVal::Map(map) => {
            let mut new_map = shamir_types::types::common::new_map();
            for (k, v) in map {
                new_map.insert(*k, resolve_write_value_inner(v, ctx)?);
            }
            Ok(DVal::Map(new_map))
        }
        DVal::Array(arr) => {
            let mut new_arr = Vec::with_capacity(arr.len());
            for v in arr {
                new_arr.push(resolve_write_value_inner(v, ctx)?);
            }
            Ok(DVal::Array(new_arr))
        }
        DVal::Executable(fv) => {
            if let FilterValue::FnCall { call } = fv {
                if call.args().iter().any(filter_value_contains_field_ref) {
                    return Ok(value.clone());
                }
            }
            if let FilterValue::Param { slot } = fv {
                return match ctx.params.get(&slot.0) {
                    Some(v) => query_value_to_dval(v, ctx),
                    None => Err(WriteValueError::UnboundParam(slot.0)),
                };
            }
            if filter_value_is_marker(fv) {
                validate_marker_guards(fv, value)?;
                return resolve_filter_query(fv, &DUMMY_RECORD, ctx)
                    .ok_or_else(|| {
                        WriteValueError::MalformedMarker(format!(
                            "marker {value:?} failed to resolve (unknown alias/function, or a nested \
                             reference that itself did not resolve)"
                        ))
                    })
                    .and_then(|qv| query_value_to_dval(&qv, ctx));
            }
            Ok(value.clone())
        }
        other => Ok(other.clone()),
    }
}
