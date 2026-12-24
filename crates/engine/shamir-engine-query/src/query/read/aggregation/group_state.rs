//! The running state of one group: fed row by row during the scan, so no
//! row is retained for it.

use shamir_funclib::agg::{Aggregator, DistinctWrapper};
use shamir_storage::error::{DbError, DbResult};
use shamir_types::core::interner::{Interner, InternerKey};
use shamir_types::record_view::{RecordRef, RecordView};
use shamir_types::types::common::{new_map_wc, TMap};
use shamir_types::types::value::{InnerValue, QueryValue};

use crate::query::filter::eval::resolve_filter_query;
use crate::query::filter::{
    prescan_cond_cache, prescan_field_path_cache, prescan_query_ref_cache, FilterContext,
    FilterValue, FnCall,
};
use crate::query::read::value_bytes::ValueBytes;
use crate::query::read::{AggregateField, Select, SelectItem};
use shamir_query_types::read::{FieldTarget, IdPath};

use super::accumulator::{aggregate_field_keys, step_aggregate_input, AggAccum, AggState};
use super::function_inputs::{
    aggregate_accumulation_error, make_aggregate_fn, resolve_aggregate_input,
};
use super::group_projection::{
    last_segment_spelling, path_spellings, scalar_ref_to_query, RowView,
};

/// Fixed charge of one group, and of each accumulator in it.
const GROUP_SHELL_BYTES: u64 = 56;
const SLOT_BYTES: u64 = 64;

/// Aggregates whose state does not grow with the number of rows.
fn has_bounded_state(name: &str) -> bool {
    matches!(
        name,
        "count"
            | "sum"
            | "avg"
            | "min"
            | "max"
            | "stddev"
            | "variance"
            | "first"
            | "last"
            | "bool_and"
            | "bool_or"
            | "range"
    )
}

struct FnSlot<'s> {
    key: String,
    path: Option<Vec<InternerKey>>,
    all_field: bool,
    agg: Option<Box<dyn Aggregator>>,
    input: Option<&'s FilterValue>,
    /// The aggregator keeps the values it is fed.
    retains: bool,
    /// The aggregator keeps one of them (min, max, first, last).
    keeps_one: bool,
    /// Largest value charged for the one it keeps.
    kept_bytes: u64,
}

pub(super) struct GroupState<'s> {
    obj: indexmap::IndexMap<String, QueryValue, shamir_collections::THasher>,
    rows: u64,
    counts: bool,
    agg_slots: Vec<(String, AggAccum, Option<&'s FilterValue>)>,
    fn_slots: Vec<FnSlot<'s>>,
    field_slots: Vec<(String, &'s FieldTarget)>,
    func_slots: Vec<(String, FilterValue)>,
    /// Field and function values of the first row, in output order.
    firsts: Vec<(String, QueryValue)>,
    /// Bytes of the group itself, charged with its first row.
    shell_bytes: u64,
}

// Fail closed on duplicate derived labels: this row carrier is a
// STRING-keyed `QueryValue::Map`, so two select items deriving the same
// default label cannot both be represented.
fn checked_insert(
    obj: &mut indexmap::IndexMap<String, QueryValue, shamir_collections::THasher>,
    key: String,
    value: QueryValue,
) -> DbResult<()> {
    if obj.contains_key(&key) {
        return Err(DbError::Validation(format!(
            "grouped SELECT derives the output label {:?} more than once; the \
             string-keyed grouped row cannot represent both — use distinct aliases",
            key
        )));
    }
    obj.insert(key, value);
    Ok(())
}

impl<'s> GroupState<'s> {
    pub(super) fn new(
        select: &'s Select,
        group_key_values: Option<&[(String, IdPath, QueryValue)]>,
        interner: &Interner,
        ctx: &FilterContext<'_>,
    ) -> DbResult<Self> {
        let overlay = ctx.interner_overlay.as_deref();
        let mut obj = new_map_wc(select.items.len());
        let mut shell_bytes = GROUP_SHELL_BYTES;

        // A colliding label (e.g. a group key derived label `count` meeting a
        // declared COUNT(*) item) is a validation error.
        if let Some(keys) = group_key_values {
            for (key, _source, val) in keys {
                shell_bytes = shell_bytes
                    .saturating_add(key.len() as u64)
                    .saturating_add(ValueBytes::value(val));
                checked_insert(&mut obj, key.clone(), val.clone())?;
            }
        }

        let mut counts = false;
        let mut agg_slots = Vec::new();
        let mut field_slots: Vec<(String, &'s FieldTarget)> = Vec::new();
        let mut fn_slots = Vec::new();
        let mut func_slots: Vec<(String, FilterValue)> = Vec::new();

        for item in &select.items {
            match item {
                SelectItem::CountAll { .. } => {
                    // Default label: `count`; the number is set at the end.
                    checked_insert(&mut obj, "count".to_string(), QueryValue::Int(0))?;
                    counts = true;
                }
                SelectItem::Aggregate {
                    func, field, input, ..
                } => {
                    let key = match field {
                        AggregateField::Field(f) => {
                            format!("{:?}_{}", func, path_spellings(interner, overlay, f)?)
                                .to_lowercase()
                        }
                        AggregateField::All => format!("{:?}", func).to_lowercase(),
                    };
                    agg_slots.push((key, AggAccum::new(*func, field), input.as_ref()));
                }
                SelectItem::Field { path, .. } => {
                    // Output-slot / record-identity targets have no
                    // grouped-row field projection and are skipped.
                    let FieldTarget::Source(id_path) = path else {
                        continue;
                    };
                    // A plain field over the exact `IdPath` of a grouping
                    // field is already present under the group key's entry.
                    if let Some(keys) = group_key_values {
                        if keys.iter().any(|(_, source, _)| source == id_path) {
                            continue;
                        }
                    }
                    let key = last_segment_spelling(interner, overlay, id_path)?;
                    field_slots.push((key, path));
                }
                SelectItem::AggregateFn {
                    name,
                    field,
                    args,
                    distinct,
                    input,
                    ..
                } => {
                    let key = match field {
                        AggregateField::Field(f) => {
                            format!("{}_{}", name, path_spellings(interner, overlay, f)?)
                        }
                        AggregateField::All => name.clone(),
                    };
                    let (path, all_field) = match field {
                        AggregateField::Field(p) => (aggregate_field_keys(p), false),
                        AggregateField::All => (None, true),
                    };
                    let agg = make_aggregate_fn(name, args, ctx)?;
                    let agg = if *distinct {
                        agg.map(|a| Box::new(DistinctWrapper::new(a)) as Box<dyn Aggregator>)
                    } else {
                        agg
                    };
                    fn_slots.push(FnSlot {
                        key,
                        path,
                        all_field,
                        agg,
                        input: input.as_ref(),
                        retains: *distinct || !has_bounded_state(name),
                        keeps_one: matches!(name.as_str(), "min" | "max" | "first" | "last"),
                        kept_bytes: 0,
                    });
                }
                SelectItem::Function { name, args, .. } => {
                    let fv = FilterValue::FnCall {
                        call: FnCall::complex(name.clone(), args.clone()),
                    };
                    func_slots.push((name.clone(), fv));
                }
                // A computed expression is not itself an aggregate: the
                // group's first row represents it, as for a plain field.
                SelectItem::Expression { expr, .. } => {
                    func_slots.push(("expr".to_string(), expr.to_filter_value()));
                }
                SelectItem::All => {}
            }
        }
        shell_bytes = shell_bytes
            .saturating_add(SLOT_BYTES.saturating_mul((agg_slots.len() + fn_slots.len()) as u64));

        Ok(Self {
            obj,
            rows: 0,
            counts,
            agg_slots,
            fn_slots,
            field_slots,
            func_slots,
            firsts: Vec::new(),
            shell_bytes,
        })
    }

    fn charge(ctx: &FilterContext<'_>, bytes: impl FnOnce() -> u64) -> DbResult<()> {
        match ctx.row_byte_meter {
            Some(meter) if meter.byte_policy_enabled() => meter.charge(bytes()),
            _ => Ok(()),
        }
    }

    /// Follow a kept value that replaced another one.
    fn recharge(ctx: &FilterContext<'_>, before: u64, after: u64) -> DbResult<()> {
        match ctx.row_byte_meter {
            Some(meter) if meter.byte_policy_enabled() && after > before => {
                meter.charge(after - before)
            }
            Some(meter) if after < before => {
                meter.release(before - after);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// The aggregator does not say which value it kept: the largest one fed
    /// bounds it.
    fn charge_kept(ctx: &FilterContext<'_>, charged: &mut u64, value: &QueryValue) -> DbResult<()> {
        let Some(meter) = ctx.row_byte_meter.filter(|m| m.byte_policy_enabled()) else {
            return Ok(());
        };
        let bytes = ValueBytes::value(value);
        if bytes > *charged {
            meter.charge(bytes - *charged)?;
            *charged = bytes;
        }
        Ok(())
    }

    /// Feed one stored row. `input_ctx` carries the expression-input caches.
    pub(super) fn push(
        &mut self,
        bytes: &bytes::Bytes,
        interner: &Interner,
        ctx: &FilterContext<'_>,
        input_ctx: &FilterContext<'_>,
    ) -> DbResult<()> {
        if self.rows == 0 {
            self.first_row(bytes, interner, ctx)?;
            let shell = self.shell_bytes;
            let firsts = &self.firsts;
            Self::charge(ctx, || {
                firsts.iter().fold(shell, |total, (key, value)| {
                    total
                        .saturating_add(key.len() as u64)
                        .saturating_add(ValueBytes::value(value))
                })
            })?;
        }
        self.rows += 1;
        if self.agg_slots.is_empty() && self.fn_slots.is_empty() {
            return Ok(());
        }
        // Per-row lens: `RecordView` fails only for bare-scalar / non-map
        // records, which the `InnerValue` fallback reads.
        let view: RowView = match RecordView::new(bytes) {
            Ok(v) => RowView::Lens(v),
            Err(_) => match InnerValue::from_bytes(bytes.as_ref()) {
                Ok(iv) => RowView::Tree(iv),
                // Malformed row — skip defensively.
                Err(_) => return Ok(()),
            },
        };

        for (_, acc, input) in self.agg_slots.iter_mut() {
            let before = acc.kept_bytes();
            if let Some(input) = input {
                let value = view.with_ref(|r| resolve_aggregate_input(input, r, input_ctx))?;
                step_aggregate_input(acc, &value, interner)?;
            } else {
                view.with_ref(|r| acc.step(r));
            }
            Self::recharge(ctx, before, acc.kept_bytes())?;
        }
        for slot in self.fn_slots.iter_mut() {
            let Some(agg) = slot.agg.as_mut() else {
                continue;
            };
            if let Some(input) = slot.input {
                let value = view.with_ref(|r| resolve_aggregate_input(input, r, input_ctx))?;
                if !matches!(value, QueryValue::Null) {
                    agg.accumulate(&value)
                        .map_err(aggregate_accumulation_error)?;
                    if slot.retains {
                        Self::charge(ctx, || ValueBytes::value(&value))?;
                    } else if slot.keeps_one {
                        Self::charge_kept(ctx, &mut slot.kept_bytes, &value)?;
                    }
                }
                continue;
            }
            let value = if slot.all_field {
                Some(view.with_ref(|r| {
                    if ctx.interner_overlay.is_some() {
                        let mut inner = new_map_wc(0);
                        r.for_each_field(&mut |key, value| {
                            inner.insert(key, value);
                        });
                        let inner = InnerValue::Map(inner);
                        ctx.resolve_query_value(&inner)
                    } else {
                        r.to_query_value(interner)
                    }
                })?)
            } else {
                view.with_ref(|r| fn_value_for_aggregator(r, &slot.path, ctx))
            };
            if let Some(value) = value {
                // Preserve legacy field-input error handling.
                if let Err(error) = agg.accumulate(&value) {
                    if error.code.starts_with("result_too_large: ResultBytes ") {
                        return Err(aggregate_accumulation_error(error));
                    }
                } else if slot.retains {
                    Self::charge(ctx, || ValueBytes::value(&value))?;
                } else if slot.keeps_one {
                    Self::charge_kept(ctx, &mut slot.kept_bytes, &value)?;
                }
            }
        }
        Ok(())
    }

    /// Field projections and scalar functions of a group read its first row.
    fn first_row(
        &mut self,
        bytes: &bytes::Bytes,
        interner: &Interner,
        ctx: &FilterContext<'_>,
    ) -> DbResult<()> {
        for (key, path) in &self.field_slots {
            let value = first_field(bytes, path, ctx);
            self.firsts.push((key.clone(), value));
        }
        if self.func_slots.is_empty() {
            return Ok(());
        }
        let mut cond_cache = crate::query::filter::CondCache::new();
        let mut field_path_cache = new_map_wc(0);
        let mut query_ref_cache: TMap<_, _> = new_map_wc(0);
        for (_, fv) in &self.func_slots {
            prescan_cond_cache(fv, interner, &mut cond_cache);
            prescan_field_path_cache(fv, interner, &mut field_path_cache);
            prescan_query_ref_cache(fv, &mut query_ref_cache);
        }
        let fn_ctx = FilterContext::new(interner, ctx.resolved_refs)
            .with_params(ctx.params)
            .with_scalars(ctx.scalars.clone())
            .with_producer_interner(ctx.producer_interner)
            .with_producers(ctx.producers.clone())
            .with_overlay_snapshot(ctx.interner_overlay.clone())
            .with_overlay_ids_snapshot(ctx.interner_overlay_ids.clone())
            .with_cond_cache(&cond_cache)
            .with_field_path_cache(&field_path_cache)
            .with_query_ref_cache(&query_ref_cache);
        for (key, fv) in &self.func_slots {
            let view = match RecordView::new(bytes) {
                Ok(v) => Some(RowView::Lens(v)),
                Err(_) => InnerValue::from_bytes(bytes.as_ref())
                    .ok()
                    .map(RowView::Tree),
            };
            let value = view
                .as_ref()
                .and_then(|view| view.with_ref(|r| resolve_filter_query(fv, r, &fn_ctx)))
                .unwrap_or(QueryValue::Null);
            self.firsts.push((key.clone(), value));
        }
        Ok(())
    }

    pub(super) fn finish(mut self, interner: &Interner) -> DbResult<QueryValue> {
        if self.counts {
            self.obj
                .insert("count".to_string(), QueryValue::Int(self.rows as i64));
        }
        for (key, acc, input) in self.agg_slots {
            // Literal NULL has no non-NULL contributions. Keep legacy SUM's
            // zero identity for field inputs and other expression inputs.
            let value = if matches!(input, Some(FilterValue::Null))
                && matches!(&acc.state, AggState::Sum { .. })
            {
                QueryValue::Null
            } else {
                acc.finish(interner)
            };
            checked_insert(&mut self.obj, key, value)?;
        }
        for slot in self.fn_slots {
            let value = slot
                .agg
                .and_then(|agg| agg.finalize().ok())
                .unwrap_or(QueryValue::Null);
            checked_insert(&mut self.obj, slot.key, value)?;
        }
        // A group without rows (aggregate-all over an empty set) has no first
        // row: its projections are NULL.
        if self.rows == 0 {
            let empty = self
                .field_slots
                .iter()
                .map(|(key, _)| key.clone())
                .chain(self.func_slots.iter().map(|(key, _)| key.clone()));
            for key in empty {
                checked_insert(&mut self.obj, key, QueryValue::Null)?;
            }
        }
        for (key, value) in self.firsts {
            checked_insert(&mut self.obj, key, value)?;
        }
        Ok(QueryValue::Map(self.obj))
    }
}

/// The value a selected plain field has on `bytes`.
fn first_field(bytes: &bytes::Bytes, path: &FieldTarget, ctx: &FilterContext<'_>) -> QueryValue {
    let FieldTarget::Source(path) = path else {
        return QueryValue::Null;
    };
    let Some(keys) = aggregate_field_keys(path) else {
        return QueryValue::Null;
    };
    let read = |record: &dyn RecordRef| {
        record
            .scalar_at(keys.as_slice())
            .map(scalar_ref_to_query)
            .or_else(|| {
                // Container leaf — materialise once.
                record
                    .materialize_at(keys.as_slice())
                    .and_then(|iv| ctx.resolve_query_value(&iv).ok())
            })
    };
    match RecordView::new(bytes) {
        Ok(view) => read(&view),
        Err(_) => InnerValue::from_bytes(bytes.as_ref())
            .ok()
            .and_then(|iv| read(&iv)),
    }
    .unwrap_or(QueryValue::Null)
}

/// Build the `QueryValue` argument for a funclib aggregator at the funclib
/// boundary only. Scalars are constructed directly from `ScalarRef` (cheap);
/// container leaves (and `AggregateField::All`) materialise ONCE via
/// `materialize_at` → `inner_value_to_query_value`. This is the §5b boundary
/// #1 (funclib ABI takes owned) — there is no whole-record conversion.
#[inline]
fn fn_value_for_aggregator(
    record: &dyn RecordRef,
    path: &Option<Vec<InternerKey>>,
    ctx: &FilterContext<'_>,
) -> Option<QueryValue> {
    let path = path.as_deref()?;
    // Try scalar first (the hot case): no Value materialisation.
    if let Some(s) = record.scalar_at(path) {
        return Some(scalar_ref_to_query(s));
    }
    // Container / Dec / Big leaf — materialise this one field only.
    record
        .materialize_at(path)
        .and_then(|iv| ctx.resolve_query_value(&iv).ok())
}
