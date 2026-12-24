//! Helpers of the group-level aggregate projection: row lens, leaf
//! conversion and derived output labels.

use shamir_storage::error::{DbError, DbResult};
use shamir_types::core::interner::{Interner, InternerKey};
use shamir_types::record_view::{RecordRef, RecordView, ScalarRef};
use shamir_types::types::value::{InnerValue, QueryValue};

use crate::query::read::{AggregateField, Select, SelectItem};
use shamir_query_types::read::{FieldTarget, IdPath, OutputSlot};

/// Per-row view carrier: a small enum that abstracts over `RecordView` (hot)
/// and `InnerValue` (bare-scalar fallback) so the accumulator loop can be
/// written once. Both arms implement `RecordRef`.
pub(super) enum RowView<'a> {
    Lens(RecordView<'a>),
    Tree(InnerValue),
}

impl<'a> RowView<'a> {
    /// Apply `f` to the underlying `RecordRef`.
    ///
    /// `v: &'a RecordView<'a>` (via match ergonomics on `&'a self`) coerces
    /// to `&'a dyn RecordRef`; `t: &'a InnerValue` coerces likewise.
    /// Both avoid dereferencing to a value type (RecordView is Copy but &T →
    /// &dyn Trait requires a reference; InnerValue is not Copy so `*t` would
    /// move out from behind a reference).
    #[inline]
    pub(super) fn with_ref<R, O>(&'a self, f: R) -> O
    where
        R: FnOnce(&dyn RecordRef) -> O,
    {
        match self {
            RowView::Lens(v) => f(v),
            RowView::Tree(t) => f(t),
        }
    }
}

/// Convert a `ScalarRef` to a `QueryValue` (the only leaf-level conversion;
/// cheap — no interner touch). Used at the funclib feed boundary and for
/// field-projection fallbacks.
#[inline]
pub(super) fn scalar_ref_to_query(s: ScalarRef<'_>) -> QueryValue {
    match s {
        ScalarRef::Null => QueryValue::Null,
        ScalarRef::Bool(b) => QueryValue::Bool(b),
        ScalarRef::Int(i) => QueryValue::Int(i),
        ScalarRef::F64(f) => QueryValue::F64(f),
        ScalarRef::Str(s) => QueryValue::Str(s.into()),
        ScalarRef::Bin(b) => QueryValue::Bin(b.into()),
    }
}

/// Registered spelling of a path's last segment (the default output label).
pub(in crate::query::read) fn last_segment_spelling(
    interner: &Interner,
    overlay: Option<&shamir_collections::TFxMap<u64, String>>,
    path: &IdPath,
) -> DbResult<String> {
    path.segments()
        .last()
        .and_then(|&id| {
            if id.get() >= shamir_tx::OVERLAY_ID_BASE {
                return overlay.and_then(|o| o.get(&id.get()).cloned());
            }
            interner
                .get_str(&InternerKey::new(id.get()))
                .map(|spelling| spelling.to_string())
        })
        .ok_or_else(|| DbError::Validation("field_not_registered".into()))
}

/// Dot-joined registered spellings of a whole path (default aggregate
/// labels like `sum_<path>`).
pub(in crate::query::read) fn path_spellings(
    interner: &Interner,
    overlay: Option<&shamir_collections::TFxMap<u64, String>>,
    path: &IdPath,
) -> DbResult<String> {
    let mut out = String::new();
    for (index, &id) in path.segments().iter().enumerate() {
        if index > 0 {
            out.push('.');
        }
        let spelling = if id.get() >= shamir_tx::OVERLAY_ID_BASE {
            overlay
                .and_then(|o| o.get(&id.get()).cloned())
                .ok_or_else(|| DbError::Validation("field_not_registered".into()))?
        } else {
            interner
                .get_str(&InternerKey::new(id.get()))
                .ok_or_else(|| DbError::Validation("field_not_registered".into()))?
                .to_string()
        };
        out.push_str(&spelling);
    }
    Ok(out)
}

/// Derived output labels for every select item keyed by its output slot
/// (`OutputSlot::get()`). Used by the grouped executor to resolve HAVING
/// slot references against each projected row.
pub(in crate::query::read) fn select_output_keys(
    select: &Select,
    interner: &Interner,
    overlay: Option<&shamir_collections::TFxMap<u64, String>>,
) -> DbResult<shamir_types::types::common::TMap<u64, String>> {
    let mut keys = shamir_types::types::common::new_map_wc(select.items.len());
    for item in &select.items {
        let label = match item {
            SelectItem::CountAll { .. } => "count".to_string(),
            SelectItem::Aggregate { func, field, .. } => match field {
                AggregateField::Field(f) => {
                    format!("{:?}_{}", func, path_spellings(interner, overlay, f)?).to_lowercase()
                }
                AggregateField::All => format!("{:?}", func).to_lowercase(),
            },
            SelectItem::Field { path, .. } => {
                let FieldTarget::Source(id_path) = path else {
                    continue;
                };
                last_segment_spelling(interner, overlay, id_path)?
            }
            SelectItem::AggregateFn { name, field, .. } => match field {
                AggregateField::Field(f) => {
                    format!("{}_{}", name, path_spellings(interner, overlay, f)?)
                }
                AggregateField::All => name.clone(),
            },
            SelectItem::Function { name, .. } => name.clone(),
            SelectItem::Expression { .. } => "expr".to_string(),
            SelectItem::All => continue,
        };
        if let Some(slot) = item_alias_slot(item) {
            keys.insert(slot.0, label);
        }
    }
    Ok(keys)
}

/// The output slot declared by a select item, if any.
pub(in crate::query::read) fn item_alias_slot(item: &SelectItem) -> Option<OutputSlot> {
    match item {
        SelectItem::Field { alias, .. }
        | SelectItem::Aggregate { alias, .. }
        | SelectItem::CountAll { alias }
        | SelectItem::AggregateFn { alias, .. }
        | SelectItem::Function { alias, .. }
        | SelectItem::Expression { alias, .. } => Some(*alias),
        SelectItem::All => None,
    }
}
