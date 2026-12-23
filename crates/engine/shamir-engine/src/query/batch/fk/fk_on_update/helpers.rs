use crate::table::record_cow::RecordCow;

use super::plan::PendingMutation;

use bytes::Bytes;
use num_bigint::BigInt;
use std::collections::BTreeSet;

use shamir_query_types::admin::FkAction;
use shamir_query_types::write::DVal;
use shamir_types::record_view::{scalar_ref_numeric_eq, RecordRef, RecordView, ScalarRef};
use shamir_types::types::numeric_key::numeric_eq_values;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::{InnerValue, QueryValue};

use crate::query::filter::{FilterContext, FilterNode};
use crate::table::TableManager;

// ── Helpers ──────────────────────────────────────────────────────────────────

/// Whether no float of a `set` value is `NaN` or infinite.
pub(super) fn dval_is_finite(value: &DVal) -> bool {
    match value {
        DVal::Float(float) => float.is_finite(),
        DVal::Array(items) => items.iter().all(dval_is_finite),
        DVal::Map(entries) => entries.values().all(dval_is_finite),
        _ => true,
    }
}

pub(super) fn cow_to_bytes(cow: RecordCow) -> shamir_storage::error::DbResult<Bytes> {
    match cow {
        RecordCow::Borrowed(b) => Ok(b),
        RecordCow::Owned(tree) => tree.to_bytes().map_err(|e| {
            shamir_storage::error::DbError::Codec(format!("fk_on_update scan serialize: {e}"))
        }),
    }
}

pub(super) fn filter_matches(
    bytes: &Bytes,
    callback: &FilterNode,
    ctx: &FilterContext<'_>,
) -> bool {
    match RecordView::new(bytes) {
        Ok(view) => callback.matches(&view, ctx),
        Err(_) => {
            if let Ok(tree) = InnerValue::from_bytes(bytes.clone()) {
                callback.matches(&tree, ctx)
            } else {
                false
            }
        }
    }
}

pub(super) fn scalar_ref_matches_qv(actual: &ScalarRef<'_>, value: &QueryValue) -> bool {
    // Delegate to the EXACT numeric equality predicate (`scalar_ref_numeric_eq`,
    // RV-FUNCLIB-5FA455F7 S2) so that a parent key stored as `Int(5)` matches a
    // child FK field stored as `F64(5.0)` (and vice-versa) while Int↔Big stays
    // exact beyond 2^53 and NaN matches nothing.
    scalar_ref_numeric_eq(*actual, value)
}

/// Keyed by a schema-authoritative numeric `InternerKey` (from the child's
/// own FK declaration via `local_fk_refs_for`) instead of a field name, so
/// the match works for never-interned child fields and tx-overlay-sourced
/// rows alike.
pub(super) fn record_field_matches_by_id(
    record_bytes: &[u8],
    field_path: &[shamir_types::core::interner::InternerKey],
    value: &QueryValue,
) -> bool {
    let path = field_path;
    if let Ok(view) = RecordView::new(record_bytes) {
        if let Some(actual) = view.scalar_at(path) {
            return scalar_ref_matches_qv(&actual, value);
        }
        // `Big`/`Dec` leaves: `scalar_at` is `None` by design — materialize
        // the leaf (FULL path) and apply the ONE-RULE exact equality,
        // preserving `scalar_ref_numeric_eq` semantics for ordinary scalars.
        if let Some(leaf) = view.materialize_at(path) {
            return materialized_leaf_matches_qv(&leaf, value);
        }
        return false;
    }
    if let Ok(tree) = InnerValue::from_bytes(Bytes::copy_from_slice(record_bytes)) {
        if let Some(actual) = tree.scalar_at(path) {
            return scalar_ref_matches_qv(&actual, value);
        }
        if let Some(leaf) = tree.materialize_at(path) {
            return materialized_leaf_matches_qv(&leaf, value);
        }
    }
    false
}

/// Like [`record_field_matches_by_id`], but tests a SINGLE decoded row
/// against every member of `values` — the row is decoded exactly once
/// regardless of how many values are probed, closing the redundant
/// per-probe re-decode `any_child_references`'s old per-value shape caused.
pub(super) fn record_field_matches_any_by_id(
    record_bytes: &[u8],
    field_path: &[shamir_types::core::interner::InternerKey],
    values: &[&QueryValue],
) -> bool {
    let path = field_path;
    if let Ok(view) = RecordView::new(record_bytes) {
        if let Some(actual) = view.scalar_at(path) {
            return values.iter().any(|v| scalar_ref_matches_qv(&actual, v));
        }
        // `Big`/`Dec` leaves: see `record_field_matches_by_id`.
        if let Some(leaf) = view.materialize_at(path) {
            return values
                .iter()
                .any(|v| materialized_leaf_matches_qv(&leaf, v));
        }
        return false;
    }
    if let Ok(tree) = InnerValue::from_bytes(Bytes::copy_from_slice(record_bytes)) {
        if let Some(actual) = tree.scalar_at(path) {
            return values.iter().any(|v| scalar_ref_matches_qv(&actual, v));
        }
        if let Some(leaf) = tree.materialize_at(path) {
            return values
                .iter()
                .any(|v| materialized_leaf_matches_qv(&leaf, v));
        }
    }
    false
}

/// Row decoded once for testing against multiple probes — see `decode_row`.
enum DecodedRow<'a> {
    View(RecordView<'a>),
    Tree(InnerValue),
}

impl DecodedRow<'_> {
    fn scalar_at(
        &self,
        path: &[shamir_types::core::interner::InternerKey],
    ) -> Option<ScalarRef<'_>> {
        match self {
            DecodedRow::View(v) => v.scalar_at(path),
            DecodedRow::Tree(t) => t.scalar_at(path),
        }
    }

    /// Owned materialization of the leaf at `path` — covers the `Big`/`Dec`
    /// leaves `scalar_at` deliberately cannot represent.
    fn materialize_at(
        &self,
        path: &[shamir_types::core::interner::InternerKey],
    ) -> Option<InnerValue> {
        match self {
            DecodedRow::View(v) => v.materialize_at(path),
            DecodedRow::Tree(t) => t.materialize_at(path),
        }
    }
}

/// Exact ONE-RULE equality between a materialized `InnerValue` leaf
/// (converted to `QueryValue`) and a probe `QueryValue` — the typed twin of
/// `scalar_ref_numeric_eq` for leaves the borrowed lens cannot represent
/// (`Big`/`Dec`). Non-scalar leaves never match.
fn materialized_leaf_matches_qv(leaf: &InnerValue, value: &QueryValue) -> bool {
    inner_value_scalar_to_qv(leaf).is_some_and(|actual| numeric_eq_values(&actual, value))
}

/// Convert a materialized `InnerValue` scalar leaf (including `Big`/`Dec`,
/// which `scalar_at` deliberately maps to `None`) to an exact `QueryValue`.
/// Containers and non-scalar variants return `None`.
pub(super) fn inner_value_scalar_to_qv(leaf: &InnerValue) -> Option<QueryValue> {
    match leaf {
        InnerValue::Null => Some(QueryValue::Null),
        InnerValue::Bool(b) => Some(QueryValue::Bool(*b)),
        InnerValue::Int(i) => Some(QueryValue::Int(*i)),
        InnerValue::F64(f) => Some(QueryValue::F64(*f)),
        InnerValue::Str(s) => Some(QueryValue::Str(s.clone())),
        InnerValue::Bin(b) => Some(QueryValue::Bin(b.clone())),
        InnerValue::Dec(d) => Some(QueryValue::Dec(*d)),
        InnerValue::Big(b) => Some(QueryValue::Big(b.clone())),
        _ => None,
    }
}

/// FULL-PATH probe of a decoded row against `value`: `scalar_at` first
/// (preserving `scalar_ref_numeric_eq` for ordinary scalars), falling back
/// to a materialized comparison for `Big`/`Dec` leaves. Never truncated to
/// the leading segment.
fn row_matches(
    row: &DecodedRow<'_>,
    path: &[shamir_types::core::interner::InternerKey],
    value: &QueryValue,
) -> bool {
    if let Some(actual) = row.scalar_at(path) {
        return scalar_ref_matches_qv(&actual, value);
    }
    row.materialize_at(path)
        .is_some_and(|leaf| materialized_leaf_matches_qv(&leaf, value))
}

/// Decode `bytes` once via `RecordView`, falling back to `InnerValue` for
/// non-map records — shared across every probe tested against the SAME row
/// (closes the redundant per-probe re-decode `record_field_matches_by_id`
/// caused when invoked once per probe for one row in `classify_row_update`).
fn decode_row(bytes: &[u8]) -> Option<DecodedRow<'_>> {
    if let Ok(view) = RecordView::new(bytes) {
        return Some(DecodedRow::View(view));
    }
    if let Ok(tree) = InnerValue::from_bytes(Bytes::copy_from_slice(bytes)) {
        return Some(DecodedRow::Tree(tree));
    }
    None
}

/// F-53c: per-row fan-out resolution shared by the index fast-path and the
/// `list_stream_tx` scan fallback in `plan_fk_on_update`. Mutates `mutations`
/// exactly as the original inline loop did: the UPDATE path is PER-FIELD (a
/// single row may carry two distinct FK fields that both reference the old
/// value, and each must be re-keyed or nulled according to its own FK's
/// action). Extracting this into a shared helper guarantees the two paths
/// produce byte-for-byte identical results whether or not a supporting
/// index exists on the FK column.
pub(super) fn classify_row_update(
    id: RecordId,
    bytes: &[u8],
    resolved_probes: &[(&QueryValue, &QueryValue, FkAction, Vec<u64>)],
    field_label: &str,
    child_table: &TableManager,
    mutations: &mut Vec<PendingMutation>,
) {
    // Decode the row ONCE regardless of how many probes it's tested
    // against — `record_field_matches_by_id` previously re-decoded these
    // SAME bytes from scratch on every probe iteration below.
    let Some(row) = decode_row(bytes) else {
        // Corrupt row: every probe below would already have failed its own
        // decode identically, so "no match for this row" is the same
        // outcome as before.
        return;
    };
    // For this row, apply EVERY matching probe.  A field is a single FK with
    // a single action, and a row's field value can equal at most one `old`
    // value, so at most one probe per field matches a given row — there is
    // no per-field Cascade/SetNull conflict to resolve.
    for (old, new, action, child_path) in resolved_probes {
        let path: Vec<shamir_types::core::interner::InternerKey> = child_path
            .iter()
            .map(|&seg| shamir_types::core::interner::InternerKey::new(seg))
            .collect();
        // Full-path match — never truncated to the leading segment.
        let matches = row_matches(&row, &path, old);
        if !matches {
            continue;
        }
        match action {
            FkAction::Cascade => {
                mutations.push(PendingMutation::UpdateField {
                    table: child_table.clone(),
                    id,
                    child_path: child_path.clone(),
                    field_label: field_label.to_string(),
                    new_value: (*new).clone(),
                });
            }
            FkAction::SetNull => {
                mutations.push(PendingMutation::SetNull {
                    table: child_table.clone(),
                    id,
                    child_path: child_path.clone(),
                    field_label: field_label.to_string(),
                });
            }
            _ => {}
        }
    }
}

/// F-53c: index fast-path candidate gathering, mirroring
/// `fk_restrict::child_has_reference`'s index lookup exactly (and the
/// identical helper in `fk_actions.rs`). See `fk_actions::index_candidate_ids`
/// for the full contract. The caller MUST have already recorded the RI-barrier
/// token at entry (before this call), preserving the F-40b mutual-serialization
/// ordering exactly as `child_has_reference` does. Callers MUST filter
/// probes to SINGLE-SEGMENT child paths (`child_path.len() == 1`): a
/// leading-segment index hit does not imply a match at a nested
/// `scalar_at(path)`, so nested probes bail to the tx-aware scan instead.
pub(super) async fn index_candidate_ids(
    table: &TableManager,
    probes: &[(u64, &QueryValue)],
) -> shamir_storage::error::DbResult<Option<Vec<RecordId>>> {
    let mut all: BTreeSet<RecordId> = BTreeSet::new();
    for (field_id, value) in probes {
        let inner = match qv_scalar_to_inner(value) {
            Some(InnerValue::Null) | None => return Ok(None),
            Some(iv) => iv,
        };
        let base_field_id = shamir_types::core::interner::InternerKey::new(*field_id);
        let field_path = [base_field_id.id()];
        let idx_name = match table.plan_single_field_index(&field_path) {
            Some(n) => n,
            None => return Ok(None),
        };
        let ids = match table
            .index_manager_ref()
            .lookup_planned(idx_name, std::slice::from_ref(&inner))
            .await?
        {
            // P0-3a (#1011): `None` = a DROP of this index is in its drain→sweep
            // window — index momentarily unusable. Bail to a full scan
            // (`Ok(None)`) instead of treating it as "no matches".
            Some(ids) => ids,
            None => return Ok(None),
        };
        all.extend(ids.iter().copied());
    }
    Ok(Some(all.into_iter().collect()))
}

/// Convert a wire `set` assignment (`DVal`) to a literal-scalar `QueryValue`
/// for ON UPDATE propagation planning. Returns `None` for anything that is
/// not a literal scalar — including `DVal::Executable` / `ReflectiveKey`
/// (computed values) — so the caller can reject them loudly instead of
/// silently skipping the FK action.
pub(super) fn dval_scalar_to_qv(value: &DVal) -> Option<QueryValue> {
    match value {
        DVal::Null => Some(QueryValue::Null),
        DVal::Bool(b) => Some(QueryValue::Bool(*b)),
        DVal::Int(i) => Some(QueryValue::Int(*i)),
        DVal::Uint(u) => Some(QueryValue::Big(BigInt::from(*u))),
        DVal::Float(f) => Some(QueryValue::F64(*f)),
        DVal::String(s) => Some(QueryValue::Str(s.clone())),
        DVal::Binary(b) => Some(QueryValue::Bin(b.clone())),
        _ => None,
    }
}

pub(super) fn qv_scalar_to_inner(qv: &QueryValue) -> Option<InnerValue> {
    match qv {
        QueryValue::Null => Some(InnerValue::Null),
        QueryValue::Bool(b) => Some(InnerValue::Bool(*b)),
        QueryValue::Int(i) => Some(InnerValue::Int(*i)),
        QueryValue::F64(f) => Some(InnerValue::F64(*f)),
        QueryValue::Str(s) => Some(InnerValue::Str(s.clone())),
        QueryValue::Bin(b) => Some(InnerValue::Bin(b.clone())),
        QueryValue::Dec(d) => Some(InnerValue::Dec(*d)),
        QueryValue::Big(b) => Some(InnerValue::Big(b.clone())),
        _ => None,
    }
}

/// Convert a query-value scalar to its inner (interner-keyed) form for the
/// storage byte-merge.  Non-scalar types fall back to Null (they are rejected
/// earlier by `qv_is_supported_scalar`).
pub(super) fn qv_to_inner_scalar(qv: &QueryValue) -> InnerValue {
    qv_scalar_to_inner(qv).unwrap_or(InnerValue::Null)
}

/// A `new_value` we can propagate at plan time: a literal scalar.
///
/// `Map` / `List` / `Set` are non-scalar; the `$fn`/`$ref`/`$expr` markers
/// surface here as `Map`/`List` (the reference carrier shape), so this guard
/// rejects them too.
pub(super) fn qv_is_supported_scalar(qv: &QueryValue) -> bool {
    matches!(
        qv,
        QueryValue::Null
            | QueryValue::Bool(_)
            | QueryValue::Int(_)
            | QueryValue::F64(_)
            | QueryValue::Str(_)
            | QueryValue::Bin(_)
            | QueryValue::Dec(_)
            | QueryValue::Big(_)
    )
}

pub(super) fn action_name(a: FkAction) -> &'static str {
    match a {
        FkAction::NoAction => "no_action",
        FkAction::Restrict => "restrict",
        FkAction::Cascade => "cascade",
        FkAction::SetNull => "set_null",
    }
}
