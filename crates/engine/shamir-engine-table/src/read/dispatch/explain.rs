use crate::read::vector::filtered_vector::try_extract_filtered_vector_query;
use crate::table_manager::TableManager;
use bytes::Bytes;
use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_engine_query::query::read::order::{
    apply_order_by_qv_yielding, stored_order_items, stored_order_keys_from_bytes,
};
use shamir_engine_query::query::read::{
    exec, AggregateField, CorruptRecordRef, ExplainPlan, PaginationInfo, PlanType, ReadQuery,
    Select, SelectItem,
};
use shamir_query_types::read::{FieldTarget, IdPath};

use crate::read::dispatch::paged::numeric_page;
use crate::read::execution::dispatch::is_select_simple;
use crate::read::numeric_row::RowContract;
use shamir_tunables::store_defaults::FULL_SCAN_BATCH;
use shamir_types::core::interner::InternerKey;
use shamir_types::types::common::TMap;

use shamir_storage::error::{DbError, DbResult};
use shamir_types::core::interner::Interner;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::{InnerValue, QueryValue};

impl TableManager {
    /// Build an [`ExplainPlan`] by running only the planner decision tree
    /// (the same cascade as `read_impl`) but without materialising any rows.
    pub(in crate::read) fn build_explain_plan(
        &self,
        query: &ReadQuery,
        interner: &Interner,
    ) -> ExplainPlan {
        // 1. Counter shortcut: count(*) without WHERE.
        if query.r#where.is_none()
            && query.group_by.is_none()
            && query.order_by.is_none()
            && !query.select.distinct
            && !query.count_total
            && query.pagination.is_none()
            && query.select.items.len() == 1
        {
            if let SelectItem::CountAll { .. } = &query.select.items[0] {
                return ExplainPlan {
                    plan_type: PlanType::CounterShortcut,
                    index_used: Some("__record_counter__".into()),
                    estimated_rows: None,
                };
            }
            // MIN aggregate via sorted index.
            if let SelectItem::Aggregate {
                func: shamir_query_types::read::AggFunc::Min,
                field: shamir_query_types::read::AggregateField::Field(path),
                input: None,
                ..
            } = &query.select.items[0]
            {
                let fp: Vec<u64> = path.segments().iter().map(|id| id.get()).collect();
                if let Some(def) = self.sorted_indexes().find_by_field_ready(&fp) {
                    return ExplainPlan {
                        plan_type: PlanType::MinMaxIndex,
                        index_used: Some(format!("sorted_idx_{}_min", def.name_interned)),
                        estimated_rows: Some(1),
                    };
                }
            }
        }

        // 1b. V3.1: filtered ANN (And[VectorSimilarity, ...residual]).
        if let Some(ref filter) = query.r#where {
            if try_extract_filtered_vector_query(filter).is_some() {
                return ExplainPlan {
                    plan_type: PlanType::Index2,
                    index_used: Some("filtered_vector_scan".into()),
                    estimated_rows: None,
                };
            }
        }

        // 2. Index2 (FTS / Functional / Vector).
        if let Some(ref filter) = query.r#where {
            if !self.index2_registry().is_empty() {
                // Check FTS / Vector / Computed shapes without actually running lookup.
                let might_use_index2 = matches!(
                    filter,
                    shamir_engine_query::query::filter::Filter::Fts { .. }
                        | shamir_engine_query::query::filter::Filter::VectorSimilarity { .. }
                        | shamir_engine_query::query::filter::Filter::Computed { .. }
                );
                if might_use_index2 {
                    return ExplainPlan {
                        plan_type: PlanType::Index2,
                        index_used: Some("index2".into()),
                        estimated_rows: None,
                    };
                }
            }
        }

        // 3. BTree index scan (Eq / In / And).
        if let Some(ref filter) = query.r#where {
            if let Some((idx_name, _lookup_sets, _residual)) =
                self.try_plan_index_scan(filter, interner)
            {
                return ExplainPlan {
                    plan_type: PlanType::IndexScan,
                    index_used: Some(format!("idx_{}", idx_name.name_interned())),
                    estimated_rows: None,
                };
            }
        }

        // 3b. MAX aggregate via sorted index.
        if query.r#where.is_none()
            && query.group_by.is_none()
            && query.order_by.is_none()
            && !query.select.distinct
            && !query.count_total
            && query.pagination.is_none()
            && query.select.items.len() == 1
        {
            if let SelectItem::Aggregate {
                func: shamir_query_types::read::AggFunc::Max,
                field: shamir_query_types::read::AggregateField::Field(path),
                input: None,
                ..
            } = &query.select.items[0]
            {
                let fp: Vec<u64> = path.segments().iter().map(|id| id.get()).collect();
                if let Some(def) = self.sorted_indexes().find_by_field_ready(&fp) {
                    return ExplainPlan {
                        plan_type: PlanType::MinMaxIndex,
                        index_used: Some(format!("sorted_idx_{}_max", def.name_interned)),
                        estimated_rows: Some(1),
                    };
                }
            }
        }

        // 4. Keyset seek.
        if let Some((idx_name, _encoded_key, _after_id, _limit, _direction)) =
            self.try_plan_keyset_seek_with_interner(query, interner, None)
        {
            return ExplainPlan {
                plan_type: PlanType::KeysetSeek,
                index_used: Some(format!("sorted_idx_{}", idx_name.name_interned)),
                estimated_rows: None,
            };
        }

        // 5. ORDER BY + LIMIT fast path.
        if let Some((idx_name, take, skip, _direction)) =
            self.try_plan_order_limit_fast_path_with_context(query, interner, None)
        {
            return ExplainPlan {
                plan_type: PlanType::OrderLimitFast,
                index_used: Some(format!("sorted_idx_{}", idx_name.name_interned)),
                estimated_rows: Some((skip + take) as u64),
            };
        }

        // 6. Sorted-index range scan (top-level).
        if let Some(ref filter) = query.r#where {
            if let Some((idx_name, _lo, _hi, _residual)) =
                self.try_plan_sorted_index_scan(filter, interner)
            {
                return ExplainPlan {
                    plan_type: PlanType::SortedIndexScan,
                    index_used: Some(format!("sorted_idx_{}", idx_name.name_interned)),
                    estimated_rows: None,
                };
            }
        }

        // 7. AND-range extraction.
        if let Some(ref filter) = query.r#where {
            if let Some((idx_name, _lo, _hi, _residual)) =
                self.try_plan_and_range_index_scan(filter, interner)
            {
                return ExplainPlan {
                    plan_type: PlanType::AndRangeIndexScan,
                    index_used: Some(format!("sorted_idx_{}", idx_name.name_interned)),
                    estimated_rows: None,
                };
            }
        }

        // `or` of indexed conditions.
        if let Some(filter @ shamir_engine_query::query::filter::Filter::Or { .. }) =
            query.r#where.as_ref()
        {
            if self.has_index_candidates(filter, interner) {
                return ExplainPlan {
                    plan_type: PlanType::IndexScan,
                    index_used: Some("index_or".into()),
                    estimated_rows: None,
                };
            }
        }

        // 8. Full scan (fallback).
        ExplainPlan {
            plan_type: PlanType::FullScan,
            index_used: None,
            estimated_rows: None,
        }
    }
}

/// Opt #3a — LIMIT push-down for index scan paths.
///
/// When the query has **no in-memory ORDER BY, no GROUP BY, no DISTINCT,
/// no aggregates** (plain filtered SELECT with LIMIT [+ optional OFFSET]),
/// project ONLY the page rows instead of every matched row. Semantics are
/// byte-identical to the full-projection path: LIMIT without ORDER BY
/// already returns "the first N in scan order"; we just stop projecting
/// the rest.
///
/// Returns `None` (caller falls through to the full pipeline) when any
/// of the gate conditions fails or when there is no finite LIMIT to push.
/// `count_total` is preserved: the full match count equals `matched.len()`
/// — we can read it without projecting any row beyond the page.
pub(in crate::read) fn try_project_page_only(
    query: &ReadQuery,
    matched: &[(RecordId, InnerValue)],
    interner: &Interner,
    ctx: &FilterContext<'_>,
    contract: RowContract,
) -> DbResult<
    Option<(
        Vec<shamir_engine_query::query::read::QueryRecord>,
        Option<PaginationInfo>,
    )>,
> {
    // Gate: every condition below disables the push-down.
    if query.order_by.is_some()
        || query.group_by.is_some()
        || query.select.distinct
        || exec::has_aggregates(&query.select)
    {
        return Ok(None);
    }
    if query.pagination.keyset().is_some() {
        return Err(DbError::Validation(
            "Pagination::After (keyset pagination) is not supported on the limit-pushdown read path"
                .to_string(),
        ));
    }

    // Need pagination or count_total — otherwise the original path is
    // already O(matches) and there's nothing to push down.
    if query.pagination.is_none() && !query.count_total {
        return Ok(None);
    }

    let (skip_u64, take_u64) = query.pagination.resolve();
    // Require a finite limit to project: without it, the page is the
    // whole tail and we'd still project every row. Skip-only optimisation
    // (no limit, offset > 0) would only save the prefix — not worth it
    // here; let the fall-through path handle it.
    let Some(take_u64) = take_u64 else {
        return Ok(None);
    };
    let take = take_u64 as usize;
    let skip = skip_u64 as usize;

    let total_matches = matched.len();
    let total_u64 = total_matches as u64;

    // Slice the page from `matched` before projection.
    let page_start = skip.min(total_matches);
    let page_end = skip.saturating_add(take).min(total_matches);
    let page_slice = &matched[page_start..page_end];

    let proj = exec::SelectProjection::new_with_context(
        &query.select,
        interner,
        ctx.scalars.clone(),
        Some(ctx),
    )?;
    let mut qvs: Vec<QueryValue> = Vec::with_capacity(page_slice.len());
    for (_, record) in page_slice {
        qvs.push(proj.project_value(record, interner)?);
    }
    let ids: Vec<RecordId> = page_slice.iter().map(|(id, _)| *id).collect();
    let paged = crate::read::numeric_row::records_from_qvs(
        qvs,
        contract,
        &query.select,
        query.group_by.as_ref(),
        &ids,
        interner,
        ctx,
    )?;

    // Pagination metadata mirrors `apply_pagination`'s semantics: when
    // count_total is set, `total_count` is the full match count
    // (= matched.len()); otherwise we still get page_size / has_prev
    // from PaginationInfo::compute.
    let pagination = if query.pagination.is_none() && query.count_total {
        // count_total without pagination — same shape as apply_pagination.
        Some(PaginationInfo {
            total_count: Some(total_u64),
            total_pages: None,
            current_page: None,
            page_size: None,
            has_next: false,
            has_prev: false,
        })
    } else {
        let total_for_info = if query.count_total {
            Some(total_u64)
        } else {
            None
        };
        Some(
            PaginationInfo::compute(&query.pagination, total_for_info)
                .with_has_next(page_end < total_matches),
        )
    };

    Ok(Some((paged, pagination)))
}

/// Byte-level twin of [`try_project_page_only`] — works on raw `Bytes`
/// instead of decoded `InnerValue`. Each row is wrapped in a zero-copy
/// `RecordView` for projection. Bare-scalar / non-map records where
/// `RecordView::new` fails are decoded via `InnerValue::from_bytes` as a
/// fallback (records are NEVER silently dropped).
///
/// F-30 (#823): `table` + `corrupt` let a row that fails BOTH decode
/// attempts be reported via the caller's `QueryResult::corrupt_records`
/// instead of silently vanishing (unchanged row-skip behaviour, only the
/// reporting changes — mirrors F-10/#800's convention in this same file).
pub(in crate::read) fn try_project_page_only_bytes(
    query: &ReadQuery,
    matched: &[(RecordId, Bytes)],
    interner: &Interner,
    contract: RowContract,
    ctx: &FilterContext<'_>,
    table: &str,
    corrupt: &mut Vec<CorruptRecordRef>,
) -> DbResult<
    Option<(
        Vec<shamir_engine_query::query::read::QueryRecord>,
        Option<PaginationInfo>,
    )>,
> {
    // Same eligibility gate as the InnerValue variant.
    if query.order_by.is_some()
        || query.group_by.is_some()
        || query.select.distinct
        || exec::has_aggregates(&query.select)
    {
        return Ok(None);
    }
    if query.pagination.keyset().is_some() {
        return Err(DbError::Validation(
            "Pagination::After (keyset pagination) is not supported on the limit-pushdown read path"
                .to_string(),
        ));
    }
    // A simple select under the numeric contract: stored bytes to reply, as a
    // scan answers it, paginated or not.
    if contract.is_numeric() && is_select_simple(&query.select, query.group_by.as_ref()) {
        return numeric_page(query, matched, table, corrupt).map(Some);
    }
    if query.pagination.is_none() && !query.count_total {
        return Ok(None);
    }
    let (skip_u64, take_u64) = query.pagination.resolve();
    let Some(take_u64) = take_u64 else {
        return Ok(None);
    };
    let take = take_u64 as usize;
    let skip = skip_u64 as usize;

    let total_matches = matched.len();
    let total_u64 = total_matches as u64;

    let page_start = skip.min(total_matches);
    let page_end = skip.saturating_add(take).min(total_matches);
    let page_slice = &matched[page_start..page_end];

    let proj = exec::SelectProjection::new_with_context(
        &query.select,
        interner,
        ctx.scalars.clone(),
        Some(ctx),
    )?;
    let mut qvs: Vec<QueryValue> = Vec::with_capacity(page_slice.len());
    for (rid, bytes) in page_slice {
        let qv = match shamir_types::record_view::RecordView::new(bytes) {
            Ok(view) => proj.project_value(&view, interner)?,
            Err(_) => match InnerValue::from_bytes(bytes.as_ref()) {
                Ok(iv) => proj.project_value(&iv, interner)?,
                Err(_) => {
                    corrupt.push(CorruptRecordRef {
                        table: table.to_string(),
                        id: *rid,
                    });
                    continue;
                }
            },
        };
        qvs.push(qv);
    }
    let ids: Vec<RecordId> = page_slice.iter().map(|(id, _)| *id).collect();
    let paged = crate::read::numeric_row::records_from_qvs(
        qvs,
        contract,
        &query.select,
        query.group_by.as_ref(),
        &ids,
        interner,
        ctx,
    )?;

    let pagination = if query.pagination.is_none() && query.count_total {
        Some(PaginationInfo {
            total_count: Some(total_u64),
            total_pages: None,
            current_page: None,
            page_size: None,
            has_next: false,
            has_prev: false,
        })
    } else {
        let total_for_info = if query.count_total {
            Some(total_u64)
        } else {
            None
        };
        Some(
            PaginationInfo::compute(&query.pagination, total_for_info)
                .with_has_next(page_end < total_matches),
        )
    };

    Ok(Some((paged, pagination)))
}

/// Byte-level twin of [`exec::apply_select_value`] — projects raw `Bytes`
/// rows via zero-copy `RecordView` instead of decoded `InnerValue`.
/// Bare-scalar / non-map records fall back to `InnerValue::from_bytes`.
///
/// F-26 (#819): fallible — `SelectProjection::new` rejects
/// `SelectItem::Expression`.
///
/// F-30 (#823): `table` + `corrupt` let a row that fails BOTH decode
/// attempts be reported via the caller's `QueryResult::corrupt_records`
/// instead of silently becoming a `QueryValue::Null` placeholder row
/// (unchanged row-skip-from-projection behaviour, only the reporting
/// changes — mirrors F-10/#800's convention in this same file).
pub(in crate::read) async fn apply_select_value_bytes(
    matched: &[(RecordId, Bytes)],
    select: &shamir_engine_query::query::read::Select,
    interner: &Interner,
    ctx: &FilterContext<'_>,
    table: &str,
    corrupt: &mut Vec<CorruptRecordRef>,
) -> DbResult<Vec<QueryValue>> {
    let proj =
        exec::SelectProjection::new_with_context(select, interner, ctx.scalars.clone(), Some(ctx))?;
    let mut values = Vec::with_capacity(matched.len());
    for (chunk_at, chunk) in matched.chunks(FULL_SCAN_BATCH).enumerate() {
        // A scalar function over many rows gives the worker back in between.
        if chunk_at > 0 {
            tokio::task::yield_now().await;
        }
        for (rid, bytes) in chunk {
            values.push(match shamir_types::record_view::RecordView::new(bytes) {
                Ok(view) => proj.project_value(&view, interner)?,
                Err(_) => match InnerValue::from_bytes(bytes.as_ref()) {
                    Ok(iv) => proj.project_value(&iv, interner)?,
                    Err(_) => {
                        corrupt.push(CorruptRecordRef {
                            table: table.to_string(),
                            id: *rid,
                        });
                        QueryValue::Null
                    }
                },
            });
        }
    }
    Ok(values)
}

/// Vector predicates have no row-level full-scan representation.
pub(in crate::read) fn contains_vector_similarity(
    filter: &shamir_engine_query::query::filter::Filter,
) -> bool {
    match filter {
        shamir_engine_query::query::filter::Filter::VectorSimilarity { .. } => true,
        shamir_engine_query::query::filter::Filter::And { filters }
        | shamir_engine_query::query::filter::Filter::Or { filters } => {
            filters.iter().any(contains_vector_similarity)
        }
        shamir_engine_query::query::filter::Filter::Not { filter } => {
            contains_vector_similarity(filter)
        }
        _ => false,
    }
}

/// Whether the condition holds a predicate an index2 backend answers.
pub(in crate::read) fn needs_search_index(
    filter: &shamir_engine_query::query::filter::Filter,
) -> bool {
    match filter {
        shamir_engine_query::query::filter::Filter::VectorSimilarity { .. }
        | shamir_engine_query::query::filter::Filter::Fts { .. }
        | shamir_engine_query::query::filter::Filter::Computed { .. } => true,
        shamir_engine_query::query::filter::Filter::And { filters }
        | shamir_engine_query::query::filter::Filter::Or { filters } => {
            filters.iter().any(needs_search_index)
        }
        shamir_engine_query::query::filter::Filter::Not { filter } => needs_search_index(filter),
        _ => false,
    }
}

/// Registered spelling of one field id (overlay ids through the snapshot).
fn spelling(
    interner: &Interner,
    overlay: Option<&shamir_collections::TFxMap<u64, String>>,
    id: u64,
) -> DbResult<String> {
    if id >= shamir_tx::OVERLAY_ID_BASE {
        return overlay
            .and_then(|o| o.get(&id).cloned())
            .ok_or_else(|| DbError::Validation("field_not_registered".into()));
    }
    interner
        .get_str(&InternerKey::new(id))
        .map(|spelling| spelling.to_string())
        .ok_or_else(|| DbError::Validation("field_not_registered".into()))
}

/// Registered spelling of the last segment of a path.
fn last_spelling(
    interner: &Interner,
    overlay: Option<&shamir_collections::TFxMap<u64, String>>,
    path: &IdPath,
) -> DbResult<String> {
    path.segments()
        .last()
        .map(|&id| spelling(interner, overlay, id.get()))
        .unwrap_or_else(|| Err(DbError::Validation("field_not_registered".into())))
}

/// Derived output labels for every select item keyed by its output slot
/// (`OutputSlot::get()`). Local twin of the grouped executor's label
/// derivation: it resolves each default label through the repo dictionary
/// (last path segment, dotted path for aggregates, function/expression
/// names) so ORDER BY / HAVING can resolve a visible output slot against
/// de-interned rows. Transaction-overlay ids (`>= OVERLAY_ID_BASE`) resolve
/// through the caller's overlay snapshot, never through the base interner.
/// Pure lookup — a missing spelling is a validation error, never an invented
/// name.
pub(crate) fn select_slot_keys(
    select: &Select,
    interner: &Interner,
    overlay: Option<&shamir_collections::TFxMap<u64, String>>,
) -> DbResult<TMap<u64, String>> {
    fn path_spelling(
        interner: &Interner,
        overlay: Option<&shamir_collections::TFxMap<u64, String>>,
        path: &IdPath,
    ) -> DbResult<String> {
        let mut out = String::new();
        for (index, &id) in path.segments().iter().enumerate() {
            if index > 0 {
                out.push('.');
            }
            out.push_str(&spelling(interner, overlay, id.get())?);
        }
        Ok(out)
    }

    fn item_label(
        item: &SelectItem,
        interner: &Interner,
        overlay: Option<&shamir_collections::TFxMap<u64, String>>,
    ) -> DbResult<Option<(u64, String)>> {
        let slot = match item {
            SelectItem::Field { alias, .. }
            | SelectItem::Aggregate { alias, .. }
            | SelectItem::CountAll { alias }
            | SelectItem::AggregateFn { alias, .. }
            | SelectItem::Function { alias, .. }
            | SelectItem::Expression { alias, .. } => *alias,
            // `All` has no output slot and no label.
            SelectItem::All => {
                return Ok(None);
            }
        };
        let label = match item {
            SelectItem::CountAll { .. } => "count".to_string(),
            SelectItem::Aggregate { func, field, .. } => match field {
                AggregateField::Field(f) => {
                    format!("{:?}_{}", func, path_spelling(interner, overlay, f)?).to_lowercase()
                }
                AggregateField::All => format!("{:?}", func).to_lowercase(),
            },
            SelectItem::Field {
                path: FieldTarget::Source(id_path),
                ..
            } => last_spelling(interner, overlay, id_path)?,
            // Output-slot / record-identity projections keep no label.
            SelectItem::Field { .. } => {
                return Ok(None);
            }
            SelectItem::AggregateFn { name, field, .. } => match field {
                AggregateField::Field(f) => {
                    format!("{}_{}", name, path_spelling(interner, overlay, f)?)
                }
                AggregateField::All => name.clone(),
            },
            SelectItem::Function { name, .. } => name.clone(),
            SelectItem::Expression { .. } => "expr".to_string(),
            SelectItem::All => {
                return Ok(None);
            }
        };
        Ok(Some((slot.0, label)))
    }

    let mut keys: TMap<u64, String> = shamir_types::types::common::new_map_wc(select.items.len());
    for item in &select.items {
        if let Some((slot, label)) = item_label(item, interner, overlay)? {
            keys.insert(slot, label);
        }
    }
    Ok(keys)
}

/// Output labels an ORDER BY can address: the select items plus, for a grouped
/// query, the grouping fields that only GROUP BY declares (grouped rows carry
/// every key). Two slots under one label would make the sort ambiguous, so
/// ordering by such a grouping slot is refused.
pub(crate) fn order_slot_keys(
    query: &ReadQuery,
    interner: &Interner,
    overlay: Option<&shamir_collections::TFxMap<u64, String>>,
) -> DbResult<TMap<u64, String>> {
    let mut keys = select_slot_keys(&query.select, interner, overlay)?;
    let (Some(group_by), Some(order_by)) = (&query.group_by, &query.order_by) else {
        return Ok(keys);
    };
    for (slot, field) in group_by.output_slots.iter().zip(&group_by.fields) {
        let ordered = order_by
            .items
            .iter()
            .any(|item| item.field == FieldTarget::Output(*slot));
        if !ordered || keys.contains_key(&slot.0) {
            continue;
        }
        let label = last_spelling(interner, overlay, field)?;
        if keys.values().any(|existing| *existing == label) {
            return Err(DbError::Validation(format!(
                "ORDER BY output slot {} repeats the selected output {label:?}; order by the \
                 selected slot",
                slot.0
            )));
        }
        keys.insert(slot.0, label);
    }
    Ok(keys)
}

/// Paginate projected QueryValues, optionally slicing row ids in lockstep.
pub(in crate::read) fn paginate_ids(
    result_qv: Vec<QueryValue>,
    ids: impl IntoIterator<Item = RecordId>,
    keep_ids: bool,
    query: &ReadQuery,
) -> (Vec<QueryValue>, Vec<RecordId>, Option<PaginationInfo>) {
    if keep_ids {
        let paired: Vec<(QueryValue, RecordId)> = result_qv.into_iter().zip(ids).collect();
        let (sliced, pagination) =
            exec::apply_pagination(paired, &query.pagination, query.count_total);
        let (qvs, ids) = sliced.into_iter().unzip();
        (qvs, ids, pagination)
    } else {
        let (qvs, pagination) =
            exec::apply_pagination(result_qv, &query.pagination, query.count_total);
        (qvs, Vec::new(), pagination)
    }
}

/// Apply DISTINCT, ORDER BY and pagination, keeping row ids aligned when
/// `keep_ids`. `stored` holds the source rows of a plain projection, in the
/// same order as `result_qv`.
pub(in crate::read) async fn finalize_qvs(
    mut result_qv: Vec<QueryValue>,
    stored: &[(RecordId, Bytes)],
    keep_ids: bool,
    query: &ReadQuery,
    interner: &Interner,
    ctx: &FilterContext<'_>,
) -> DbResult<(Vec<QueryValue>, Vec<RecordId>, Option<PaginationInfo>)> {
    // ORDER BY breaks ties of plain rows by record id.
    let sort_by_id = query.order_by.is_some()
        && query.group_by.is_none()
        && !exec::has_aggregates(&query.select);
    let collect_ids = keep_ids || sort_by_id;
    let mut row_ids: Vec<RecordId> = if collect_ids {
        stored.iter().map(|(id, _)| *id).collect()
    } else {
        Vec::new()
    };
    // An ORDER BY on an unselected field sorts before DISTINCT collapses rows.
    let by_stored = stored_order_items(query).map(|items| {
        stored
            .iter()
            .map(|(_, bytes)| stored_order_keys_from_bytes(bytes, items))
            .collect::<Vec<_>>()
    });
    if query.select.distinct && !sort_by_id {
        result_qv = exec::apply_distinct_qv_yielding(result_qv).await?;
    }
    if let Some(ref order_by) = query.order_by {
        let overlay = ctx.interner_overlay_reverse();
        let slot_keys = order_slot_keys(query, interner, overlay)?;
        apply_order_by_qv_yielding(
            &mut result_qv,
            collect_ids.then_some(&mut row_ids),
            by_stored.as_deref(),
            order_by,
            interner,
            overlay,
            &slot_keys,
        )
        .await?;
    }
    if query.select.distinct && sort_by_id {
        result_qv = exec::apply_distinct_qv_yielding(result_qv).await?;
    }
    Ok(paginate_ids(result_qv, row_ids, keep_ids, query))
}
