//! GROUP BY / aggregate-all execution entry points.
//!
//! Split out of the former `read/aggregate.rs` (bodies unchanged).

use bytes::Bytes;
use indexmap::map::Entry;
use shamir_funclib::scalar_resolver::ScalarResolver;
use shamir_storage::error::{DbError, DbResult};
use shamir_types::core::interner::{Interner, InternerKey};
use shamir_types::record_view::{HavingView, RecordRef, RecordView, ScalarRef};
use shamir_types::types::common::{new_map_wc, new_set_wc, TMap};
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::{InnerValue, QueryValue};

use crate::query::filter::{
    compile_filter_with_context, prescan_cond_cache, prescan_field_path_cache,
    prescan_query_ref_cache, CondCache, FieldPathCache, FilterContext, QueryRefCache,
};
use crate::query::read::{GroupBy, QueryResult, Select, SelectItem};
use shamir_query_types::read::{FieldTarget, IdPath, OpSlot};

use super::accumulator::{
    aggregate_field_keys, group_key_item_complex, group_key_item_scalar, GroupKeyItem,
};
use super::function_inputs::make_aggregate_fn;
use super::group_projection::{
    item_alias_slot, last_segment_spelling, scalar_ref_to_query, select_output_keys, RowView,
};
use super::group_state::GroupState;
use super::validation::validate_aggregate_select;

// ============================================================================

/// Groups finished before the runtime worker is given back.
const YIELD_GROUPS: usize = 1024;

/// Apply GROUP BY + aggregation + HAVING.
pub fn apply_group_by(
    records: &[(RecordId, Bytes)],
    group_by: &GroupBy,
    select: &Select,
    interner: &Interner,
    ctx: &FilterContext<'_>,
) -> DbResult<Vec<QueryValue>> {
    try_apply_group_by(records, group_by, select, interner, ctx)
}

/// Fallible grouped execution.
pub fn try_apply_group_by(
    records: &[(RecordId, Bytes)],
    group_by: &GroupBy,
    select: &Select,
    interner: &Interner,
    ctx: &FilterContext<'_>,
) -> DbResult<Vec<QueryValue>> {
    let mut scan = AggregateScan::new(select, Some(group_by), interner, ctx)?;
    scan.push(records)?;
    scan.finish()
}

/// Display label, source path and lens keys of one grouping field.
type GroupPath = (String, IdPath, Option<Vec<InternerKey>>);

/// Grouping and aggregation fed batch by batch: rows are accumulated, not
/// retained, and the byte budget is charged per group.
pub struct AggregateScan<'a, 'c> {
    select: &'a Select,
    group_by: Option<&'a GroupBy>,
    interner: &'a Interner,
    ctx: &'a FilterContext<'c>,
    /// The one group of an aggregate without GROUP BY.
    all: Option<GroupState<'a>>,
    groups: TMap<Vec<GroupKeyItem>, GroupState<'a>>,
    group_paths: Option<Vec<GroupPath>>,
    /// Backs `GroupKeyItem::NanOnce`: each NaN leaf is its own group.
    nan_counter: u64,
    cond_cache: CondCache,
    field_path_cache: FieldPathCache,
    query_ref_cache: QueryRefCache,
}

impl<'a, 'c> AggregateScan<'a, 'c> {
    pub fn new(
        select: &'a Select,
        group_by: Option<&'a GroupBy>,
        interner: &'a Interner,
        ctx: &'a FilterContext<'c>,
    ) -> DbResult<Self> {
        validate_aggregate_select(select)?;
        let all = match group_by {
            Some(group_by) => {
                // §6 validation runs on EVERY group execution: `output_slots`
                // must be aligned with the grouping fields, unique, and reuse
                // a select slot only over the same source `IdPath`.
                validate_group_output_slots(group_by, select)?;
                // Validate bindings even when there are no groups to build.
                for item in &select.items {
                    if let SelectItem::AggregateFn { name, args, .. } = item {
                        make_aggregate_fn(name, args, ctx)?;
                    }
                }
                None
            }
            None => Some(GroupState::new(select, None, interner, ctx)?),
        };
        // Fresh caches: never inherit a producer/ForEach snapshot.
        let mut cond_cache = CondCache::new();
        let mut field_path_cache = new_map_wc(0);
        let mut query_ref_cache = new_map_wc(0);
        for item in &select.items {
            let input = match item {
                SelectItem::Aggregate { input, .. } | SelectItem::AggregateFn { input, .. } => {
                    input.as_ref()
                }
                _ => None,
            };
            if let Some(input) = input {
                prescan_cond_cache(input, interner, &mut cond_cache);
                prescan_field_path_cache(input, interner, &mut field_path_cache);
                prescan_query_ref_cache(input, &mut query_ref_cache);
            }
            // Scalar projections (`SelectItem::Function`) are evaluated on
            // each group's first row; prescanning their arguments here — at
            // query scope, into the same caches every group shares — keeps
            // `$cond` compilation once per query, not once per group
            // (#2599). The args live in the query's `Select`, so their
            // addresses stay valid for the cache's whole lifetime.
            if let SelectItem::Function { args, .. } = item {
                for arg in args {
                    prescan_cond_cache(arg, interner, &mut cond_cache);
                    prescan_field_path_cache(arg, interner, &mut field_path_cache);
                    prescan_query_ref_cache(arg, &mut query_ref_cache);
                }
            }
        }
        Ok(Self {
            select,
            group_by,
            interner,
            ctx,
            all,
            groups: new_map_wc(0),
            group_paths: None,
            nan_counter: 0,
            cond_cache,
            field_path_cache,
            query_ref_cache,
        })
    }

    /// Accumulate one batch of stored rows, in scan order.
    pub fn push(&mut self, records: &[(RecordId, Bytes)]) -> DbResult<()> {
        let (interner, ctx, select) = (self.interner, self.ctx, self.select);
        let unresolved = self.group_paths.is_none() && !records.is_empty();
        if let Some(group_by) = self.group_by.filter(|_| unresolved) {
            let paths = group_by
                .fields
                .iter()
                .map(|f| {
                    let label =
                        last_segment_spelling(interner, ctx.interner_overlay.as_deref(), f)?;
                    Ok((label, f.clone(), aggregate_field_keys(f)))
                })
                .collect::<DbResult<Vec<_>>>()?;
            self.group_paths = Some(paths);
        }
        let input_ctx = FilterContext::new(interner, ctx.resolved_refs)
            .with_params(ctx.params)
            .with_scalars(ctx.scalars.clone())
            .with_producer_interner(ctx.producer_interner)
            .with_producers(ctx.producers.clone())
            .with_overlay_snapshot(ctx.interner_overlay.clone())
            .with_overlay_ids_snapshot(ctx.interner_overlay_ids.clone())
            .with_cond_cache(&self.cond_cache)
            .with_field_path_cache(&self.field_path_cache)
            .with_query_ref_cache(&self.query_ref_cache);

        for (_, bytes) in records {
            if let Some(all) = self.all.as_mut() {
                all.push(bytes, interner, ctx, &input_ctx)?;
                continue;
            }
            let Some(group_paths) = self.group_paths.as_ref() else {
                continue;
            };
            let view: RowView = match RecordView::new(bytes) {
                Ok(v) => RowView::Lens(v),
                Err(_) => match InnerValue::from_bytes(bytes.as_ref()) {
                    Ok(iv) => RowView::Tree(iv),
                    Err(_) => continue, // malformed — skip defensively
                },
            };
            let nan_counter = &mut self.nan_counter;
            let key: Vec<GroupKeyItem> = group_paths
                .iter()
                .map(|(_, _, path)| {
                    view.with_ref(|r| {
                        group_key_from_lens(r, path.as_deref(), interner, ctx, nan_counter)
                    })
                })
                .collect();
            let group = match self.groups.entry(key) {
                Entry::Occupied(e) => e.into_mut(),
                Entry::Vacant(v) => {
                    let values: Vec<(String, IdPath, QueryValue)> = group_paths
                        .iter()
                        .map(|(label, source, path)| {
                            let value =
                                view.with_ref(|r| group_value_to_query(r, path.as_deref(), ctx));
                            (label.clone(), source.clone(), value)
                        })
                        .collect();
                    v.insert(GroupState::new(select, Some(&values), interner, ctx)?)
                }
            };
            group.push(bytes, interner, ctx, &input_ctx)?;
        }
        Ok(())
    }

    /// [`finish`](Self::finish) for a read over many groups: their keys are
    /// ordered on the blocking pool, and finishing and HAVING yield between
    /// runs of them.
    pub async fn finish_yielding(mut self) -> DbResult<Vec<QueryValue>> {
        let (interner, ctx, select) = (self.interner, self.ctx, self.select);
        let Some(group_by) = self.group_by else {
            return self.finish();
        };
        let (keys, groups): (Vec<_>, Vec<_>) = std::mem::take(&mut self.groups).into_iter().unzip();
        let order = if keys.len() <= YIELD_GROUPS {
            key_order(&keys)
        } else {
            tokio::task::spawn_blocking(move || key_order(&keys))
                .await
                .map_err(|error| DbError::Internal(format!("group sort task failed: {error}")))?
        };
        let mut groups: Vec<Option<GroupState<'_>>> = groups.into_iter().map(Some).collect();
        let mut result: Vec<QueryValue> = Vec::with_capacity(groups.len());
        // Every index of `order` is in range and appears once.
        for group in order.into_iter().filter_map(|at| groups[at].take()) {
            result.push(group.finish(interner)?);
            if result.len().is_multiple_of(YIELD_GROUPS) {
                tokio::task::yield_now().await;
            }
        }
        if result.is_empty() {
            return Ok(result);
        }
        if let Some(keep) = having_predicate(group_by, select, interner, ctx)? {
            let mut kept = Vec::with_capacity(result.len());
            for chunk in result.chunks(YIELD_GROUPS) {
                kept.extend(chunk.iter().map(&keep));
                tokio::task::yield_now().await;
            }
            let mut kept = kept.into_iter();
            result.retain(|_| kept.next() == Some(true));
        }
        Ok(result)
    }

    /// The output rows: groups in key order, then HAVING.
    pub fn finish(self) -> DbResult<Vec<QueryValue>> {
        let (interner, ctx, select) = (self.interner, self.ctx, self.select);
        let Some(group_by) = self.group_by else {
            return self
                .all
                .map(|all| all.finish(interner))
                .into_iter()
                .collect();
        };
        let mut groups = self.groups;
        // Alphabetical group output, as tests pin it.
        groups.sort_keys();
        let mut result: Vec<QueryValue> = Vec::with_capacity(groups.len());
        for (_, group) in groups {
            result.push(group.finish(interner)?);
        }
        if result.is_empty() {
            return Ok(result);
        }
        if let Some(keep) = having_predicate(group_by, select, interner, ctx)? {
            result.retain(keep);
        }
        Ok(result)
    }
}

/// The positions of `keys` in ascending key order. The keys are distinct.
fn key_order(keys: &[Vec<GroupKeyItem>]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..keys.len()).collect();
    order.sort_unstable_by(|&a, &b| keys[a].cmp(&keys[b]));
    order
}

/// HAVING over one projected row, compared via `HavingView`; `None` without
/// a HAVING clause.
fn having_predicate<'a>(
    group_by: &GroupBy,
    select: &Select,
    interner: &'a Interner,
    ctx: &'a FilterContext<'a>,
) -> DbResult<Option<impl Fn(&QueryValue) -> bool + 'a>> {
    let Some(having_filter) = &group_by.having else {
        return Ok(None);
    };
    let having_cb = compile_filter_with_context(having_filter, ctx);
    // #2599: prescan the HAVING filter's nested `$cond`s ONCE at query
    // scope. `row_context` resets the per-row local cache for every group,
    // so without this each group recompiled the conditions. The prepared
    // cache is consulted before the local one (`resolve.rs`), so one
    // compilation serves every group.
    let mut having_cond_cache = CondCache::new();
    having_cond_cache.prescan_having(having_filter, interner);
    // Slot-keyed HAVING: resolve each projected row's visible output
    // slots once (slot → derived label → row value), then evaluate the
    // compiled predicate with a per-row context carrying those values.
    // FieldTarget::Output is slot-native; there is no label lookup by
    // re-interning anywhere on this path.
    let mut item_slot_keys = select_output_keys(select, interner, ctx.interner_overlay.as_deref())?;
    // Alignment / uniqueness / reuse-by-source of `output_slots` was
    // already validated by `validate_group_output_slots` above (it runs
    // whether or not a HAVING filter exists). Here, only the HAVING
    // visibility surface is built: a group-key slot that reuses a
    // declared select-item slot keeps the item's own label; a fresh
    // slot becomes visible under the group field's derived label —
    // never overwriting a declared item's label.
    for (index, slot) in group_by.output_slots.iter().enumerate() {
        if let Some(field) = group_by.fields.get(index) {
            let label = last_segment_spelling(interner, ctx.interner_overlay.as_deref(), field)?;
            item_slot_keys.entry(slot.0).or_insert(label);
        }
    }
    // Fail closed on ambiguity: if two output slots share one derived
    // label, the string-keyed grouped row cannot say which slot a HAVING
    // `FieldTarget::Output` reads — refuse at this string-row boundary
    // instead of resolving one slot into another slot's value. Slot-native
    // HAVING needs a slot-keyed row carrier (e.g. `QueryValue::SlotMap`)
    // in the shared crate.
    {
        let labels: std::collections::BTreeSet<&str> =
            item_slot_keys.values().map(|s| s.as_str()).collect();
        if labels.len() != item_slot_keys.len() {
            return Err(DbError::Validation(
                    "grouped SELECT output slots share a derived label; HAVING cannot                      disambiguate them in the string-keyed grouped row — use distinct aliases"
                        .to_string(),
                ));
        }
    }
    Ok(Some(move |qv: &QueryValue| {
        let mut slot_values: TMap<u64, QueryValue> = new_map_wc(item_slot_keys.len());
        for (slot, label) in &item_slot_keys {
            if let Some(value) = qv.get(label) {
                slot_values.insert(*slot, value.clone());
            }
        }
        let row_ctx = ctx
            .row_context(&slot_values)
            .with_cond_cache(&having_cond_cache);
        let view = if ctx.interner_overlay_ids.is_some() {
            HavingView::new_with_resolver(qv, &|name| ctx.resolve_interner_id(name))
        } else {
            HavingView::new(qv, interner)
        };
        having_cb.matches(&view, &row_ctx)
    }))
}

/// §6 — validate `GroupBy.output_slots` on every grouped execution
/// (independent of whether a HAVING filter exists).
///
/// - exact alignment: when declared, one slot per grouping field;
/// - uniqueness: no slot declared twice;
/// - reuse by SOURCE: a slot may reuse a declared select item's slot only
///   when that item is a plain `Field` projection over the SAME `IdPath`
///   source as the grouping field — equality of the actual source path,
///   never of display labels;
/// - freshness: any other slot must not collide with a declared select
///   item's slot (that would silently shadow the item's output).
fn validate_group_output_slots(group_by: &GroupBy, select: &Select) -> DbResult<()> {
    if group_by.output_slots.is_empty() {
        // Legacy shape: no declared slots, nothing to check.
        return Ok(());
    }
    if group_by.output_slots.len() != group_by.fields.len() {
        return Err(DbError::Validation(format!(
            "GROUP BY output_slots has {} entries but {} grouping fields; \
             they must be aligned one-to-one",
            group_by.output_slots.len(),
            group_by.fields.len()
        )));
    }
    let mut seen_group_slots = new_set_wc(group_by.output_slots.len());
    for (index, slot) in group_by.output_slots.iter().enumerate() {
        if !seen_group_slots.insert(slot.0) {
            return Err(DbError::Validation(format!(
                "GROUP BY declares output slot {} more than once",
                slot.0
            )));
        }
        let Some(field) = group_by.fields.get(index) else {
            continue;
        };
        let reuses_same_source = select.items.iter().any(|item| {
            matches!(
                item,
                SelectItem::Field {
                    path: FieldTarget::Source(path),
                    alias,
                } if alias == slot && path == field
            )
        });
        if !reuses_same_source
            && select
                .items
                .iter()
                .any(|item| item_alias_slot(item) == Some(*slot))
        {
            return Err(DbError::Validation(format!(
                "GROUP BY output slot {} collides with a declared select item but is not \
                 a plain field projection over the same source path — reuse requires the \
                 exact same source IdPath",
                slot.0
            )));
        }
    }
    Ok(())
}

/// Resolve a single group-by field to a `GroupKeyItem` from a `RecordRef`
/// lens. Scalar leaves go through the lens directly; container / Dec / Big
/// leaves fall back to one `materialize_at` + canonical string form (rare).
#[inline]
fn group_key_from_lens<R: RecordRef + ?Sized>(
    record: &R,
    path: Option<&[InternerKey]>,
    interner: &Interner,
    ctx: &FilterContext<'_>,
    nan_counter: &mut u64,
) -> GroupKeyItem {
    let Some(path) = path else {
        return GroupKeyItem::Missing;
    };
    if let Some(s) = record.scalar_at(path) {
        // Per-occurrence NaN (S2): every NaN leaf gets its own
        // occurrence-unique key; `group_key_item_scalar` cannot allocate
        // the id (no counter), so the NaN check happens here.
        if let ScalarRef::F64(f) = s {
            if f.is_nan() {
                *nan_counter += 1;
                return GroupKeyItem::NanOnce(*nan_counter);
            }
        }
        return group_key_item_scalar(Some(s));
    }
    // Container / Dec / Big — materialise this one field only.
    match record.materialize_at(path) {
        Some(v) => group_key_item_complex(&v, interner, ctx.interner_overlay.as_deref()),
        None => GroupKeyItem::Missing,
    }
}

/// Resolve a single group-by field to its `QueryValue` output form (for the
/// group-key projection). Scalars are built from `ScalarRef` directly;
/// containers materialise once at the boundary.
#[inline]
fn group_value_to_query<R: RecordRef + ?Sized>(
    record: &R,
    path: Option<&[InternerKey]>,
    ctx: &FilterContext<'_>,
) -> QueryValue {
    let Some(path) = path else {
        return QueryValue::Null;
    };
    if let Some(s) = record.scalar_at(path) {
        return scalar_ref_to_query(s);
    }
    match record.materialize_at(path) {
        Some(v) => ctx.resolve_query_value(&v).unwrap_or(QueryValue::Null),
        None => QueryValue::Null,
    }
}

// ============================================================================
// Aggregate All (no GROUP BY but aggregates in SELECT)
// ============================================================================

/// When SELECT contains aggregates but no GROUP BY — aggregate over the entire set.
pub fn apply_aggregate_all(
    records: &[(RecordId, Bytes)],
    select: &Select,
    interner: &Interner,
    scalars: ScalarResolver,
) -> DbResult<Vec<QueryValue>> {
    let empty_refs: TMap<OpSlot, QueryResult> = new_map_wc(0);
    let ctx = FilterContext::new(interner, &empty_refs).with_scalars(scalars);
    apply_aggregate_all_with_context(records, select, interner, &ctx)
}

/// Aggregate one execution with its resolved references and parameters.
/// The scalar-only wrapper remains compatible with existing callers.
pub fn apply_aggregate_all_with_context(
    records: &[(RecordId, Bytes)],
    select: &Select,
    interner: &Interner,
    ctx: &FilterContext<'_>,
) -> DbResult<Vec<QueryValue>> {
    let mut scan = AggregateScan::new(select, None, interner, ctx)?;
    scan.push(records)?;
    scan.finish()
}
