//! `FieldPathCache` — prebuilt numeric `FieldRef` path keys (F1).
//!
//! Paths are ID-native: an `IdPath`'s segments are repository-published
//! `FieldId`s and the record lens keys are the same numbers wrapped as
//! `InternerKey` (`InternerKey::new(field_id.get())`). No interning exists
//! on this path any more; the cache now only pre-allocates the compact key
//! path (`SmallVec<[InternerKey; 4]>`) once per `FieldRef` so the per-row
//! hit path reuses the allocation instead of rebuilding it per record.
//!
//! The mechanism mirrors the original F1 shape: callers that build a
//! `FieldPathCache` once (e.g. `SelectProjection::new`) and thread it
//! through `FilterContext::field_path_cache` reuse prebuilt paths for every
//! `FieldRef`; callers that never populate it are unaffected —
//! `resolve_filter_query` builds the identical path from the ids directly.

use shamir_types::types::common::TMap;
use smallvec::SmallVec;

use shamir_query_types::read::{FieldTarget, IdPath};
use shamir_types::core::interner::InternerKey;

use crate::query::filter::{Filter, FilterValue};

/// Cache of numeric field paths and their prebuilt lens-key representations.
pub type FieldPathCache = TMap<IdPath, SmallVec<[InternerKey; 4]>>;

/// Prebuilt lens keys for a source path: same numbers, wrapped once.
#[inline]
fn path_keys(path: &IdPath) -> SmallVec<[InternerKey; 4]> {
    path.segments()
        .iter()
        .map(|&id| InternerKey::new(id.get()))
        .collect()
}

/// Recursively walk a `FilterValue` tree, prebuilding the lens-key path for
/// every nested `FieldRef` **source** path (at ANY nesting depth — inside
/// `FnCall` args, `Expr` operands, `Cond` branches, `Array` elements, and
/// inside the condition `Filter` trees themselves). Output-slot and
/// record-identity targets are not field paths and are skipped, as are all
/// literal/reflective variants.
pub fn prescan_field_path_cache(
    fv: &FilterValue,
    _interner: &shamir_types::core::interner::Interner,
    cache: &mut FieldPathCache,
) {
    match fv {
        FilterValue::FieldRef {
            path: FieldTarget::Source(path),
        } => {
            cache.entry(path.clone()).or_insert_with(|| path_keys(path));
        }
        FilterValue::Array(items) => {
            for item in items {
                prescan_field_path_cache(item, _interner, cache);
            }
        }
        FilterValue::FnCall { call } => {
            for arg in call.args() {
                prescan_field_path_cache(arg, _interner, cache);
            }
        }
        FilterValue::Expr { expr } => {
            for arg in &expr.args {
                prescan_field_path_cache(arg, _interner, cache);
            }
        }
        FilterValue::Cond { cond } => {
            // The condition's `Filter` tree may itself embed `FilterValue`s
            // (e.g. `Filter::Eq { value, .. }`) that contain further nested
            // `FieldRef`s — walk it too so those get cached.
            prescan_filter(&cond.condition, _interner, cache);
            prescan_field_path_cache(&cond.then, _interner, cache);
            prescan_field_path_cache(&cond.or_else, _interner, cache);
        }
        _ => {}
    }
}

/// Walk a `Filter` AST's embedded `FilterValue`s (comparison operands,
/// membership lists, etc.) looking for further nested `FieldRef`s, and
/// recurse into logical combinators (`And`/`Or`/`Not`). Mirrors
/// `cond_cache.rs`'s `prescan_filter` dispatch shape.
fn prescan_filter(
    filter: &Filter,
    interner: &shamir_types::core::interner::Interner,
    cache: &mut FieldPathCache,
) {
    match filter {
        Filter::Eq { value, .. }
        | Filter::Ne { value, .. }
        | Filter::Gt { value, .. }
        | Filter::Gte { value, .. }
        | Filter::Lt { value, .. }
        | Filter::Lte { value, .. }
        | Filter::FieldEq { value, .. }
        | Filter::Contains { value, .. } => {
            prescan_field_path_cache(value, interner, cache);
        }
        Filter::In { values, .. }
        | Filter::NotIn { values, .. }
        | Filter::ContainsAny { values, .. }
        | Filter::ContainsAll { values, .. } => {
            for v in values {
                prescan_field_path_cache(v, interner, cache);
            }
        }
        Filter::Between { from, to, .. } => {
            prescan_field_path_cache(from, interner, cache);
            prescan_field_path_cache(to, interner, cache);
        }
        Filter::ValueCompare { left, right, .. } => {
            prescan_field_path_cache(left, interner, cache);
            prescan_field_path_cache(right, interner, cache);
        }
        Filter::Computed {
            expr_args, value, ..
        } => {
            if let Some(args) = expr_args {
                for a in args {
                    prescan_field_path_cache(a, interner, cache);
                }
            }
            prescan_field_path_cache(value, interner, cache);
        }
        Filter::And { filters } | Filter::Or { filters } => {
            for f in filters {
                prescan_filter(f, interner, cache);
            }
        }
        Filter::Not { filter } => prescan_filter(filter, interner, cache),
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
