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

use crate::query::filter::{compile_filter_with_context, FilterContext};
use crate::query::read::{GroupBy, QueryResult, Select, SelectItem};
use shamir_query_types::read::{FieldTarget, IdPath, OpSlot};

use super::accumulator::{
    aggregate_field_keys, group_key_item_complex, group_key_item_scalar, GroupKeyItem,
};
use super::function_inputs::make_aggregate_fn;
use super::group_projection::{
    build_aggregate_object, item_alias_slot, last_segment_spelling, scalar_ref_to_query,
    select_output_keys, RowView,
};
use super::validation::validate_aggregate_select;

// ============================================================================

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
    validate_aggregate_select(select)?;
    // §6 validation runs on EVERY group execution (not only when a HAVING
    // filter is present): `GroupBy.output_slots` must be exactly aligned
    // one-to-one with the grouping fields, unique, and either REUSE a
    // declared select-item slot for the SAME source `IdPath` or be fresh
    // (no collision with any declared select slot). Source equality is
    // compared on the actual `IdPath` — never on display labels.
    validate_group_output_slots(group_by, select)?;
    // Validate bindings even when there are no groups to build.
    for item in &select.items {
        if let SelectItem::AggregateFn { name, args, .. } = item {
            make_aggregate_fn(name, args, ctx)?;
        }
    }
    if records.is_empty() {
        return Ok(Vec::new());
    }

    // Group-by field paths: numeric lens keys, the `IdPath` source (for
    // output-slot reuse checks and key-value pairing) plus the default
    // display label (registered spelling of the last path segment).
    let group_paths: Vec<(String, IdPath, Option<Vec<InternerKey>>)> = group_by
        .fields
        .iter()
        .map(|f| {
            let display_name = last_segment_spelling(interner, ctx.interner_overlay.as_deref(), f)?;
            Ok((display_name, f.clone(), aggregate_field_keys(f)))
        })
        .collect::<DbResult<Vec<_>>>()?;

    // Build groups: typed `Vec<GroupKeyItem>` key drives an `IndexMap`
    // hashed via FxHasher. Each group's key values stay alongside the
    // record list so the output projection can read them without re-hitting
    // the records.
    #[allow(clippy::type_complexity)] // grouped aggregate accumulator; clarity over brevity
    let mut groups: TMap<
        Vec<GroupKeyItem>,
        (Vec<(RecordId, Bytes)>, Vec<(String, IdPath, QueryValue)>),
    > = new_map_wc(0);

    // Per-execution counter backing GroupKeyItem::NanOnce — advanced once
    // per NaN leaf, so each NaN occurrence is its own group (NaN != NaN).
    let mut nan_counter: u64 = 0;
    for (id, bytes) in records {
        // Per-row lens for the group-key resolution (same hot/fallback pair
        // as the accumulator loop). The bytes are refcounted `Bytes` —
        // cheap to clone into the group bucket.
        let key_items: Vec<GroupKeyItem> = match RecordView::new(bytes) {
            Ok(v) => group_paths
                .iter()
                .map(|(_, _, path)| {
                    group_key_from_lens(&v, path.as_deref(), interner, ctx, &mut nan_counter)
                })
                .collect(),
            Err(_) => match InnerValue::from_bytes(bytes.as_ref()) {
                Ok(iv) => group_paths
                    .iter()
                    .map(|(_, _, path)| {
                        group_key_from_lens(&iv, path.as_deref(), interner, ctx, &mut nan_counter)
                    })
                    .collect(),
                Err(_) => continue, // malformed — skip defensively
            },
        };

        match groups.entry(key_items) {
            Entry::Occupied(mut e) => {
                e.get_mut().0.push((*id, bytes.clone()));
            }
            Entry::Vacant(v) => {
                // First row of a new group — compute the output key values
                // (QueryValue form, for the projection). Same per-row lens.
                let mut key_qv_values = Vec::with_capacity(group_paths.len());
                let view = match RecordView::new(bytes) {
                    Ok(rv) => RowView::Lens(rv),
                    Err(_) => match InnerValue::from_bytes(bytes.as_ref()) {
                        Ok(iv) => RowView::Tree(iv),
                        // Unreachable: the key_items arm above already
                        // skipped malformed rows. Keep a safe fallback.
                        Err(_) => RowView::Tree(InnerValue::Null),
                    },
                };
                for (field_name, field_source, interned_path) in &group_paths {
                    let qv =
                        view.with_ref(|r| group_value_to_query(r, interned_path.as_deref(), ctx));
                    key_qv_values.push((field_name.clone(), field_source.clone(), qv));
                }
                v.insert((vec![(*id, bytes.clone())], key_qv_values));
            }
        }
    }

    // The previous `BTreeMap<String, _>` ordering produced alphabetical
    // group output; tests depend on that. IndexMap::sort_keys does the
    // same in-place.
    groups.sort_keys();

    let mut result: Vec<QueryValue> = Vec::with_capacity(groups.len());
    for (_k, (recs, key_vals)) in &groups {
        result.push(build_aggregate_object(
            recs,
            select,
            Some(key_vals),
            interner,
            ctx,
        )?);
    }

    // Apply HAVING filter — S4: compare via the `QueryValue` result map
    // directly (no `query_value_to_inner` bridge). `HavingView` is a thin
    // `RecordRef` adapter that re-keys String → `InternerKey` once and
    // serves leaves as `ScalarRef` straight off the `QueryValue`.
    if let Some(having_filter) = &group_by.having {
        let having_cb = compile_filter_with_context(having_filter, ctx);
        // Slot-keyed HAVING: resolve each projected row's visible output
        // slots once (slot → derived label → row value), then evaluate the
        // compiled predicate with a per-row context carrying those values.
        // FieldTarget::Output is slot-native; there is no label lookup by
        // re-interning anywhere on this path.
        let mut item_slot_keys =
            select_output_keys(select, interner, ctx.interner_overlay.as_deref())?;
        // Alignment / uniqueness / reuse-by-source of `output_slots` was
        // already validated by `validate_group_output_slots` above (it runs
        // whether or not a HAVING filter exists). Here, only the HAVING
        // visibility surface is built: a group-key slot that reuses a
        // declared select-item slot keeps the item's own label; a fresh
        // slot becomes visible under the group field's derived label —
        // never overwriting a declared item's label.
        for (index, slot) in group_by.output_slots.iter().enumerate() {
            if let Some(field) = group_by.fields.get(index) {
                let label =
                    last_segment_spelling(interner, ctx.interner_overlay.as_deref(), field)?;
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
        result.retain(|qv| {
            let mut slot_values: TMap<u64, QueryValue> = new_map_wc(item_slot_keys.len());
            for (slot, label) in &item_slot_keys {
                if let Some(value) = qv.get(label) {
                    slot_values.insert(*slot, value.clone());
                }
            }
            let row_ctx = ctx.row_context(&slot_values);
            let view = if ctx.interner_overlay_ids.is_some() {
                HavingView::new_with_resolver(qv, &|name| ctx.resolve_interner_id(name))
            } else {
                HavingView::new(qv, interner)
            };
            having_cb.matches(&view, &row_ctx)
        });
    }

    Ok(result)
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
    validate_aggregate_select(select)?;
    let obj = build_aggregate_object(records, select, None, interner, ctx)?;
    Ok(vec![obj])
}
