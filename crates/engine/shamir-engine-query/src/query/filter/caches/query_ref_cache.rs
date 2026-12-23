//! `QueryRefCache` — lazy per-scan cache for `$query` path resolution (F2).
//!
//! `resolve_filter_query`'s `FilterValue::QueryRef` arm used to RE-PARSE the
//! `path` string (`rest.find(['.', '['])` / `usize::parse` / prefix strips,
//! one pass per path segment) AND re-walk the referenced `QueryResult`'s
//! `Map`/`List` structure on EVERY record — even though `path` (an
//! `Option<String>`) is static per query and the resolved target is invariant
//! across every row of one scan (`ctx.resolved_refs` is a fixed
//! `&'a TMap<OpSlot, QueryResult>` reference for the whole scan).
//!
//! This is the same family of redundancy F1 (`FieldPathCache`) and #643
//! (`CondCache`) already removed for `FieldRef`/`Cond`, BUT the mechanism is
//! structurally DIFFERENT from F1: see [`QueryRefCache`]'s doc comment.
//!
//! This module provides an opt-in cache keyed by the *content* of the
//! `QueryRef` node itself (see `query_ref_key`). Callers that build a
//! `QueryRefCache` once (e.g. `SelectProjection::new`) and thread it through
//! `FilterContext::query_ref_cache` skip the per-row path re-parse + target
//! re-walk on every record after the first; callers that never populate
//! `query_ref_cache` (the overwhelming majority — WHERE, `when`, `for_each`'s
//! `over`, write-value resolution) are completely unaffected —
//! `resolve_filter_query` falls back to `resolve_query_ref_value` exactly as
//! before.

use std::sync::OnceLock;

use shamir_types::types::common::TMap;
use shamir_types::types::value::QueryValue;

use crate::query::filter::{Filter, FilterValue};
use shamir_query_types::write::DVal;

/// Content-keyed cache mapping a `QueryRef` node (by its full `Debug`
/// representation, i.e. its typed `RefStep` (op slot + navigation steps),
/// via `query_ref_key`) to a
/// lazily-populated cell holding the resolved `Option<QueryValue>` for the
/// CURRENT scan.
///
/// # Why this is LAZY, not eager (the structural difference from F1)
///
/// F1's `FieldPathCache` could be populated EAGERLY at prescan time because
/// a `FieldRef`'s resolution (path → interned keys) is 100% static per query
/// — no scan data is involved. A `$query`/`QueryRef`'s resolution is NOT
/// static-at-compile-time in the same way: the actual referenced
/// `QueryResult` data (`ctx.resolved_refs`) only exists once the
/// sub-batch/read execution begins — it is NOT available at
/// `SelectProjection::new()`. So [`prescan_query_ref_cache`] can only
/// RESERVE a slot (`OnceLock::new()`, empty); the slot is FILLED lazily on
/// the first row that hits the node (via `OnceLock::get_or_init` in
/// `resolve_filter_query`'s `QueryRef` arm).
///
/// This is the exact same shape `In`'s `ref_column_sets`
/// (`filter_node.rs`) already uses in-tree — NOT `FieldPathCache`/
/// `CondCache`'s eager-prescan pattern. The resolved value depends on
/// per-scan runtime data (`ctx.resolved_refs`) that doesn't exist yet at
/// compile time, exactly the condition the brief flags for choosing the
/// OnceLock-per-node lazy template.
///
/// # What this caches (and what it does NOT)
///
/// On every row after the first, per `QueryRef` node, this cache removes:
/// the `resolved_refs` slot lookup (cheap already) and the multi-step typed
/// `NavStep` navigation walk over the referenced result to locate the target
/// value.
///
/// It does NOT remove the final `QueryValue::clone` of the resolved target —
/// `resolve_filter_query`'s public contract returns `Option<QueryValue>`
/// (owned) everywhere, and changing that to `Option<Cow<QueryValue>>` would
/// ripple through `FnCall`/`Expr`/`Cond`/`Array` resolution — a much larger,
/// riskier refactor explicitly out of scope for F2. Only the unavoidable
/// final `QueryValue::clone` remains; the per-row typed navigation walk is
/// gone.
///
/// # Why content, not raw address (Defect 2 / group 13 fix)
///
/// This used to be keyed on the raw pointer address of the enclosing
/// `FilterValue` (`fv as *const FilterValue as usize`), sound only as long
/// as the cache never outlives the exact allocation it was built from — an
/// invariant the type system never enforced. See `cond_cache.rs`'s doc
/// comment for the full address-reuse hazard this class of bug shares. The
/// key is now [`format!("{:?}", fv)`] (its typed `RefStep`): two `QueryRef`
/// nodes collide in this map if and only if they reference the same op slot
/// and navigation, regardless of memory address.
///
/// # Per-scan freshness
///
/// The cache MUST be rebuilt (`new_map()` + [`prescan_query_ref_cache`]) per
/// `SelectProjection`/scan, never reused across unrelated queries: the
/// cached `QueryValue` is a snapshot of ONE scan's `ctx.resolved_refs`, and
/// `resolved_refs` differs per scan. The `OnceLock` cells start empty for
/// each fresh scan, so the first row repopulates them against that scan's
/// own `resolved_refs`. `SelectProjection` owns its cache as a plain field
/// built in `new()`, guaranteeing one fresh cache per projection lifetime —
/// content-keying does not change this: two DIFFERENT `SelectProjection`s
/// never share a cache instance regardless of key type.
pub type QueryRefCache = TMap<String, OnceLock<Option<QueryValue>>>;

/// Compute the content-derived cache key for a `QueryRef` node.
#[inline]
pub(in crate::query::filter) fn query_ref_key(fv: &FilterValue) -> String {
    format!("{fv:?}")
}

/// Recursively walk a `FilterValue` tree, RESERVING an empty cache slot for
/// every nested `QueryRef` node (at ANY nesting depth — inside `FnCall`
/// args, `Expr` operands, `Cond` `then`/`or_else` branches, `Array`
/// elements, and inside the condition `Filter` trees themselves, which may
/// embed further `FilterValue`s — e.g. an `Eq`'s `value` — that in turn
/// contain nested `QueryRef`s).
///
/// Mirrors `resolve_filter_query`'s own dispatch structure (and
/// `prescan_field_path_cache`/`prescan_cond_cache`'s recursion shape) so
/// every `FilterValue` shape capable of containing a `QueryRef` is visited.
///
/// NOTE the signature difference from `prescan_field_path_cache` /
/// `prescan_cond_cache`: this prescan takes NO `interner` and NO
/// `resolved_refs` parameter. It CANNOT resolve the value at prescan time —
/// `ctx.resolved_refs` does not exist yet at `SelectProjection::new()` time
/// (it only materialises once the scan/sub-batch begins). So this prescan
/// only RESERVES the slot; the value is filled lazily during
/// `resolve_filter_query`'s `QueryRef` arm via `OnceLock::get_or_init` on
/// the first row that hits the node.
pub fn prescan_query_ref_cache(fv: &FilterValue, cache: &mut QueryRefCache) {
    match fv {
        FilterValue::Null
        | FilterValue::Bool(_)
        | FilterValue::Int(_)
        | FilterValue::Float(_)
        | FilterValue::String(_)
        | FilterValue::Binary(_)
        | FilterValue::FieldRef { .. }
        | FilterValue::Param { .. }
        // Reactive built-ins (wire tag 16) are event-scope fields, never
        // evaluated on this path: typed refusal, nothing to reserve.
        | FilterValue::Reactive { .. } => {}
        FilterValue::QueryRef { .. } => {
            // Reserve a slot — an EMPTY `OnceLock`, no value yet. The value
            // is filled lazily on the first row via `get_or_init` (see
            // `resolve.rs`'s `QueryRef` arm). The key is the enclosing
            // node's CONTENT (its typed `RefStep`, via `query_ref_key`), not
            // its address — see this module's doc comment. `or_default()`
            // constructs an empty `OnceLock` (its `Default` impl) —
            // zero-cost.
            cache.entry(query_ref_key(fv)).or_default();
        }
        // Row-10 reflection leaves: `LiteralKey` is a bare `FieldId` and
        // `Navigation` is a list of `NavStep`s — neither can embed a
        // `FilterValue`, hence no nested `QueryRef` is possible.
        FilterValue::LiteralKey { .. } | FilterValue::Navigation { .. } => {}
        // The only `DVal` shape that can carry a `QueryRef` is
        // `DVal::Executable(FilterValue)`; `prescan_dval` recurses only
        // through the container/executable variants and leaf-ignores the
        // literal ones.
        FilterValue::LiteralDocument { value } => prescan_dval(value, cache),
        FilterValue::Array(items) => {
            for item in items {
                prescan_query_ref_cache(item, cache);
            }
        }
        FilterValue::FnCall { call } => {
            for arg in call.args() {
                prescan_query_ref_cache(arg, cache);
            }
        }
        FilterValue::Expr { expr } => {
            for arg in &expr.args {
                prescan_query_ref_cache(arg, cache);
            }
        }
        FilterValue::Cond { cond } => {
            // The condition's `Filter` tree may itself embed `FilterValue`s
            // (e.g. `Filter::Eq { value, .. }`) that contain further nested
            // `QueryRef`s — walk it too so those get reserved.
            prescan_filter(&cond.condition, cache);
            prescan_query_ref_cache(&cond.then, cache);
            prescan_query_ref_cache(&cond.or_else, cache);
        }
    }
}

/// Walk a `DVal` operand tree reserving slots for nested `QueryRef`s. Only
/// `DVal::Executable` can contain a `FilterValue` (and therefore a
/// `QueryRef`); `Array`/`Map` are containers; every literal variant is a
/// leaf.
fn prescan_dval(dval: &DVal, cache: &mut QueryRefCache) {
    match dval {
        DVal::Executable(fv) => prescan_query_ref_cache(fv, cache),
        DVal::Array(items) => {
            for item in items {
                prescan_dval(item, cache);
            }
        }
        DVal::Map(entries) => {
            for value in entries.values() {
                prescan_dval(value, cache);
            }
        }
        DVal::Null
        | DVal::Bool(_)
        | DVal::Int(_)
        // Canonical unsigned literal (> i64::MAX): a leaf, no nested refs.
        | DVal::Uint(_)
        | DVal::Float(_)
        | DVal::Binary(_)
        | DVal::String(_)
        | DVal::ReflectiveKey { .. } => {}
    }
}

/// Walk a `Filter` AST's embedded `FilterValue`s (comparison operands,
/// membership lists, etc.) looking for further nested `QueryRef`s, and
/// recurse into logical combinators (`And`/`Or`/`Not`). Mirrors
/// `field_path_cache.rs`'s / `cond_cache.rs`'s `prescan_filter` dispatch
/// shape.
fn prescan_filter(filter: &Filter, cache: &mut QueryRefCache) {
    match filter {
        Filter::Eq { value, .. }
        | Filter::Ne { value, .. }
        | Filter::Gt { value, .. }
        | Filter::Gte { value, .. }
        | Filter::Lt { value, .. }
        | Filter::Lte { value, .. }
        | Filter::FieldEq { value, .. }
        | Filter::Contains { value, .. } => {
            prescan_query_ref_cache(value, cache);
        }
        Filter::In { values, .. }
        | Filter::NotIn { values, .. }
        | Filter::ContainsAny { values, .. }
        | Filter::ContainsAll { values, .. } => {
            for v in values {
                prescan_query_ref_cache(v, cache);
            }
        }
        Filter::Between { from, to, .. } => {
            prescan_query_ref_cache(from, cache);
            prescan_query_ref_cache(to, cache);
        }
        Filter::ValueCompare { left, right, .. } => {
            prescan_query_ref_cache(left, cache);
            prescan_query_ref_cache(right, cache);
        }
        Filter::Computed {
            expr_args, value, ..
        } => {
            if let Some(args) = expr_args {
                for a in args {
                    prescan_query_ref_cache(a, cache);
                }
            }
            prescan_query_ref_cache(value, cache);
        }
        Filter::And { filters } | Filter::Or { filters } => {
            for f in filters {
                prescan_filter(f, cache);
            }
        }
        Filter::Not { filter } => prescan_filter(filter, cache),
        Filter::Like { .. }
        | Filter::ILike { .. }
        | Filter::Regex { .. }
        | Filter::IsNull { .. }
        | Filter::IsNotNull { .. }
        | Filter::Exists { .. }
        | Filter::NotExists { .. }
        | Filter::Fts { .. }
        | Filter::VectorSimilarity { .. } => {}
    }
}
