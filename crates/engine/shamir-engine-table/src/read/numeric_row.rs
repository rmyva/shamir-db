//! Numeric (field-id / output-slot keyed) read-row emission helpers.
//!
//! The engine-table read producers emit [`QueryRecord`] rows. Under the
//! wire producer contract rows are numeric: `Full` (tag 22, `DVal` map +
//! record id) for SELECT * / DML output, `Projection` (tag 23,
//! slot-keyed) for plain and aggregate projections, and `Result` (tag 24,
//! non-map `DVal`) for non-map stored rows. The in-process local contract
//! keeps the historical name-keyed `Direct` rows (owner decision pending
//! on a full in-process cutover).

use shamir_collections::TMap;
use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_engine_query::query::read::projection::row_number::without_decimals;
use shamir_query_types::batch::ResultEncoding;
use shamir_query_types::read::group_by::GroupBy;
use shamir_query_types::read::{FieldId, FieldTarget, OutputSlot, QueryRecord, Select, SelectItem};
use shamir_query_types::write::DVal;
use shamir_storage::error::{DbError, DbResult};
use shamir_types::core::interner::Interner;
use shamir_types::types::common::{new_map, new_map_wc};
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;
use std::borrow::Cow;

/// Row contract for a read execution path.
///
/// `LocalDirect` keeps the in-process name-keyed `Direct` row contract
/// (local streaming SELECT `*` and plain projections stay readable by the
/// engine's own consumers). `Numeric` emits the typed field-id/slot-keyed
/// rows required by the wire producer contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RowContract {
    LocalDirect,
    Numeric(ResultEncoding),
}

impl RowContract {
    /// `true` when rows must be numeric (typed field-id rows).
    pub(crate) fn is_numeric(self) -> bool {
        matches!(self, RowContract::Numeric(_))
    }
}

/// Convert a name-keyed `QueryValue` into an id-keyed `DVal`.
///
/// Map keys are field spellings resolved through `resolve_id` (repo
/// interner, then the transaction-overlay forward dictionary for the read
/// paths); a key that is neither fails closed (no dynamic interning on the
/// read path). A `Big` integer takes its canonical `DVal` form: `Int` when
/// it fits `i64`, `Uint` above `i64::MAX` when it fits `u64` (the stored
/// form of an unsigned read-back), and a validation error outside `u64`.
/// `Dec`/`Set` payloads have no `DVal` representation and fail closed
/// rather than lose precision or silently drop values.
pub(crate) fn query_value_to_dval_with(
    value: &QueryValue,
    resolve_id: &dyn Fn(&str) -> Option<u64>,
) -> DbResult<DVal> {
    match value {
        QueryValue::Null => Ok(DVal::Null),
        QueryValue::Bool(v) => Ok(DVal::Bool(*v)),
        QueryValue::Int(v) => Ok(DVal::Int(*v)),
        QueryValue::Big(v) => {
            if let Ok(value) = i64::try_from(v.clone()) {
                Ok(DVal::Int(value))
            } else if let Ok(value) = u64::try_from(v.clone()) {
                Ok(DVal::Uint(value))
            } else {
                Err(DbError::Validation(format!(
                    "big integer {v} has no numeric DVal representation"
                )))
            }
        }
        QueryValue::F64(v) => Ok(DVal::Float(*v)),
        QueryValue::Str(v) => Ok(DVal::String(v.clone())),
        QueryValue::Bin(v) => Ok(DVal::Binary(v.clone())),
        QueryValue::List(items) => items
            .iter()
            .map(|item| query_value_to_dval_with(item, resolve_id))
            .collect::<DbResult<Vec<_>>>()
            .map(DVal::Array),
        QueryValue::Map(map) => {
            let mut out = new_map();
            for (key, inner) in map {
                let field_id = resolve_id(key).and_then(FieldId::new).ok_or_else(|| {
                    DbError::Validation(format!(
                        "projected document field {key:?} is not registered in the current \
                             table's interner"
                    ))
                })?;
                out.insert(field_id, query_value_to_dval_with(inner, resolve_id)?);
            }
            Ok(DVal::Map(out))
        }
        other => Err(DbError::Validation(format!(
            "value cannot be represented as a numeric row element: {other:?}"
        ))),
    }
}

/// Read-path variant: spellings resolve through the repo interner and then
/// the transaction-overlay forward dictionary (fields interned inside the
/// current tx are overlay ids, not repo-interner entries).
pub(crate) fn query_value_to_dval_ctx(
    value: &QueryValue,
    ctx: &FilterContext<'_>,
) -> DbResult<DVal> {
    query_value_to_dval_with(value, &|key: &str| ctx.resolve_interner_id(key))
}

/// Interner-only variant for non-read callers (insert staging / accessors),
/// which never see transaction-overlay spellings.
pub(crate) fn query_value_to_dval(value: &QueryValue, interner: &Interner) -> DbResult<DVal> {
    query_value_to_dval_with(value, &|key: &str| {
        interner.get_ind(key).map(|ind| ind.id())
    })
}

/// Build a typed non-map row: `Full` (tag 22) for a map, `Result` (tag 24)
/// for any other `DVal`.
pub(crate) fn typed_row(value: DVal, id: Option<RecordId>) -> DbResult<QueryRecord> {
    match value {
        DVal::Map(_) => Ok(QueryRecord::Full(value, id)),
        DVal::Executable(_) => Err(DbError::Validation(
            "executable operand cannot appear in a read row".to_owned(),
        )),
        _ => Ok(QueryRecord::Result(value, id)),
    }
}

/// Build a slot-keyed projection row from one select item's resolved
/// `QueryValue` (the shape the aggregate/explain producers already compute).
pub(crate) fn aggregate_slot_row_qv(
    slot: OutputSlot,
    value: &QueryValue,
    ctx: &FilterContext<'_>,
) -> DbResult<QueryRecord> {
    let dval = query_value_to_dval_ctx(value, ctx)?;
    Ok(QueryRecord::Projection(single_slot_map(slot, dval), None))
}

fn single_slot_map(slot: OutputSlot, value: DVal) -> TMap<OutputSlot, DVal> {
    let mut map = new_map_wc(1);
    map.insert(slot, value);
    map
}

/// Navigate a decoded `DVal` document along a field-id path.
///
/// Only map navigation is supported (an `IdPath` carries field ids, never
/// array indexes); a missing or non-map intermediate returns `None`, which
/// the caller maps to an absent slot.
pub(crate) fn navigate_dval_path<'a>(root: &'a DVal, path: &[FieldId]) -> Option<&'a DVal> {
    let mut current = root;
    for segment in path {
        current = match current {
            DVal::Map(map) => map.get(segment)?,
            _ => return None,
        };
    }
    Some(current)
}

/// Build a numeric projection row (`Projection`, tag 23) for the plain
/// field items of a select, navigating a decoded full `DVal` map.
///
/// A selected field absent on the row leaves its slot absent (§14); the
/// slot key is simply not inserted — the row is never demoted to a
/// name-keyed fallback. `None` means the select contains items this helper
/// does not project (aggregates, functions, expressions, output-slot
/// targets): the caller must produce the row itself or refuse.
pub(crate) fn field_projection_row(
    items: &[SelectItem],
    row: &DVal,
    id: RecordId,
) -> DbResult<Option<QueryRecord>> {
    let mut slots: TMap<OutputSlot, DVal> = new_map();
    for item in items {
        let SelectItem::Field { path, alias } = item else {
            return Ok(None);
        };
        let value = match path {
            FieldTarget::Source(path) => match navigate_dval_path(row, path.segments()) {
                Some(found) => found.clone(),
                None => continue, // absent slot: no key inserted
            },
            FieldTarget::RecordIdentity => DVal::String(id.to_string()),
            FieldTarget::Output(_) => return Ok(None),
        };
        slots.insert(*alias, value);
    }
    Ok(Some(QueryRecord::Projection(slots, Some(id))))
}

/// Registered spelling of a field id, resolving transaction-overlay ids
/// (`>= OVERLAY_ID_BASE`) through the overlay dictionary.
fn overlay_spelling(
    interner: &Interner,
    overlay: Option<&shamir_collections::TFxMap<u64, String>>,
    id: u64,
) -> Option<String> {
    if id >= shamir_tx::OVERLAY_ID_BASE {
        return overlay.and_then(|o| o.get(&id).cloned());
    }
    interner
        .get_str(&shamir_types::core::interner::InternerKey::new(id))
        .map(|spelling| spelling.to_string())
}

fn overlay_last_spelling(
    interner: &Interner,
    overlay: Option<&shamir_collections::TFxMap<u64, String>>,
    path: &shamir_query_types::read::IdPath,
) -> DbResult<String> {
    path.segments()
        .last()
        .and_then(|&id| overlay_spelling(interner, overlay, id.get()))
        .ok_or_else(|| DbError::Validation("field_not_registered".into()))
}

/// Slot → label map for the numeric projection of one query: the derived
/// output labels of the select items (keys-only metadata — the SAME labels
/// `SelectProjection` derives, so they match the name-keyed row maps
/// exactly, but built without building the projection or compiling any
/// projection `$cond`, #2599) plus the GROUP BY key slots and their labels.
struct NumericRowKeys {
    slots: TMap<OutputSlot, String>,
    group_slots: Vec<(OutputSlot, String)>,
    /// Computed slots whose decimals a row converts; `true` = always `F64`.
    computed: TMap<OutputSlot, bool>,
    all: bool,
}

/// The slots a query computes. A picked stored value (field, `min`, `max`) is
/// not computed, so a stored decimal stays refused.
fn computed_slots(select: &Select) -> TMap<OutputSlot, bool> {
    select
        .items
        .iter()
        .filter_map(|item| match item {
            SelectItem::AggregateFn { name, alias, .. } => match name.as_str() {
                "avg" | "stddev" | "variance" => Some((*alias, true)),
                "sum" | "range" => Some((*alias, false)),
                _ => None,
            },
            SelectItem::Function { alias, .. } | SelectItem::Expression { alias, .. } => {
                Some((*alias, false))
            }
            _ => None,
        })
        .collect()
}

fn numeric_row_keys(
    select: &Select,
    group_by: Option<&GroupBy>,
    interner: &Interner,
    ctx: &FilterContext<'_>,
) -> DbResult<NumericRowKeys> {
    // #2599: keys-only metadata. A full SelectProjection prescans the
    // projections' `$cond`s — compiling them again here, on top of the
    // producing path's own preparation, broke the once-per-query counter.
    let proj_labels = shamir_engine_query::query::read::exec::select_output_keys_only(
        select,
        interner,
        Some(ctx),
    )?;
    let mut slots: TMap<OutputSlot, String> = new_map();
    for (slot, label) in proj_labels {
        slots.insert(OutputSlot(slot), label);
    }
    let mut group_slots = Vec::new();
    if let Some(group_by) = group_by {
        for (slot, path) in group_by.output_slots.iter().zip(&group_by.fields) {
            let label = overlay_last_spelling(interner, ctx.interner_overlay_reverse(), path)?;
            group_slots.push((*slot, label));
        }
    }
    Ok(NumericRowKeys {
        slots,
        group_slots,
        computed: computed_slots(select),
        all: crate::read::execution::dispatch::is_select_all(select),
    })
}

/// Convert one name-keyed projected `QueryValue` into its numeric row under
/// the [`RowContract::Numeric`] contract: a slot-keyed `Projection` for
/// label-matched maps (select outputs are slot-keyed projections, not
/// document fields — aggregate/group labels never go through the interner),
/// a `Full`/`Result` row for SELECT * / scalar rows. A label absent on the
/// row leaves its slot absent (§14).
fn numeric_qv_row(
    qv: &QueryValue,
    keys: &NumericRowKeys,
    id: Option<RecordId>,
    ctx: &FilterContext<'_>,
) -> DbResult<QueryRecord> {
    // No overlay lookup here on purpose: slot labels and row-map keys are
    // both SPELLINGS already overlay-resolved by SelectProjection, so the
    // label match below is string equality; only map-valued leaves re-enter
    // `query_value_to_dval_ctx`, which resolves overlay ids through `ctx`.
    let QueryValue::Map(map) = qv else {
        return typed_row(query_value_to_dval_ctx(qv, ctx)?, id);
    };
    if keys.all {
        return typed_row(query_value_to_dval_ctx(qv, ctx)?, id);
    }
    let mut slots: TMap<OutputSlot, DVal> = new_map();
    for (slot, label) in &keys.slots {
        if let Some(value) = map.get(label) {
            let value = match keys.computed.get(slot) {
                Some(&always_float) => without_decimals(value, always_float),
                None => Cow::Borrowed(value),
            };
            slots.insert(*slot, query_value_to_dval_ctx(&value, ctx)?);
        }
    }
    for (slot, label) in &keys.group_slots {
        if let Some(value) = map.get(label) {
            slots
                .entry(*slot)
                .or_insert(query_value_to_dval_ctx(value, ctx)?);
        }
    }
    Ok(QueryRecord::Projection(slots, id))
}

/// Convert a batch of projected `QueryValue` rows to the contract's row
/// shape. Both contracts carry the record id in the row carrier when `ids`
/// aligns 1:1 with the projected rows (1:1 = no collapse: no aggregates,
/// GROUP BY or DISTINCT on the producing path) — §14: a projection row's
/// `record_id?` member is part of the row contract, not the numeric
/// grammar, so the local contract keeps it too.
///
/// `Numeric` emits the typed rows (`Full` / `Projection` / `Result`).
/// `LocalDirect` emits slot-keyed `Projection` rows for plain field
/// projections (the output slot is the projection identity per §6) and
/// keeps the name-keyed `Direct` rows for `SELECT *` / non-map rows, where
/// no in-process id carrier exists.
pub(crate) fn records_from_qvs(
    qvs: Vec<QueryValue>,
    contract: RowContract,
    select: &Select,
    group_by: Option<&GroupBy>,
    ids: &[RecordId],
    interner: &Interner,
    ctx: &FilterContext<'_>,
) -> DbResult<Vec<QueryRecord>> {
    let has_agg = shamir_engine_query::query::read::exec::has_aggregates(select);
    let aligned = ids.len() == qvs.len() && group_by.is_none() && !select.distinct && !has_agg;
    let RowContract::Numeric(_) = contract else {
        // §6/§14: a collapsed DISTINCT or aggregate projection is still
        // output-slot keyed (its row has no single record id). Preserve the
        // legacy name-keyed `Direct` shape for SELECT *, non-map rows, and
        // un-collapsed rows whose producer supplied no 1:1 id slice.
        let collapsed_slot_row = select.distinct || (has_agg && group_by.is_none());
        if !aligned && !collapsed_slot_row {
            return Ok(qvs.into_iter().map(QueryRecord::Direct).collect());
        }
        let keys = numeric_row_keys(select, group_by, interner, ctx)?;
        if keys.all {
            return Ok(qvs.into_iter().map(QueryRecord::Direct).collect());
        }
        return qvs
            .iter()
            .enumerate()
            .map(|(index, qv)| match qv {
                QueryValue::Map(_) => {
                    let id = if aligned { Some(ids[index]) } else { None };
                    numeric_qv_row(qv, &keys, id, ctx)
                }
                _ => Ok(QueryRecord::Direct(qv.clone())),
            })
            .collect();
    };
    let keys = numeric_row_keys(select, group_by, interner, ctx)?;
    qvs.iter()
        .enumerate()
        .map(|(index, qv)| {
            let id = if aligned { Some(ids[index]) } else { None };
            numeric_qv_row(qv, &keys, id, ctx)
        })
        .collect()
}

/// One HISTORY temporal row under the read contract. Under the numeric
/// contract SELECT * carries the timeline metadata (`_version` / `_ts`)
/// under its resolved field ids when the dictionary supplies them; a
/// slot-keyed projection emits only the declared select slots, since the
/// timeline metadata has no output slot.
pub(crate) fn numeric_history_row(
    qv: QueryValue,
    contract: RowContract,
    select: &Select,
    interner: &Interner,
    ctx: &FilterContext<'_>,
) -> DbResult<QueryRecord> {
    let RowContract::Numeric(_) = contract else {
        return Ok(QueryRecord::Direct(qv));
    };
    let keys = numeric_row_keys(select, None, interner, ctx)?;
    numeric_qv_row(&qv, &keys, None, ctx)
}

#[cfg(test)]
#[path = "tests/numeric_row_tests.rs"]
mod tests;
