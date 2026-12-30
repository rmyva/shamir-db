//! Index-backed read execution for TableManager.
//!
//! Implements the sorted-index range scan (`read_sorted_index_scan`) and the
//! equality/In index scan path (`read_index_scan`).

use std::time::Instant;

use bytes::Bytes;

use shamir_engine_query::query::filter::eval::FilterNode;
use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_engine_query::query::filter::Filter;
use shamir_engine_query::query::read::aggregate::AggregateScan;
use shamir_engine_query::query::read::{
    exec, CorruptRecordRef, QueryRecord, QueryResult, QueryStats, ReadQuery, SelectItem,
};
use shamir_index::base_index::sorted_index_manager::decode_covering_projection;
use shamir_query_types::read::FieldTarget;
use shamir_storage::error::{DbError, DbResult};
use shamir_types::core::interner::{Interner, InternerKey};
use shamir_types::types::common::{new_map, new_set};
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::{InnerValue, QueryValue};

use crate::read::dispatch::explain::{
    apply_select_value_bytes, finalize_qvs, order_slot_keys, paginate_ids, try_project_page_only,
    try_project_page_only_bytes,
};
use crate::read::execution::dispatch::{collect_versions, versions_from_matched};
use crate::read::execution::eq_index::EqIndex;
use crate::read::execution::page_bound::{page_bound, readable_row};
use crate::read::numeric_row::RowContract;
use crate::table_manager::TableManager;

/// Whether a row found by an index satisfies the whole condition.
pub(in crate::read) fn row_passes(
    filter: Option<&FilterNode>,
    bytes: &Bytes,
    ctx: &FilterContext<'_>,
) -> bool {
    let Some(filter) = filter else { return true };
    match shamir_types::record_view::RecordView::new(bytes) {
        Ok(view) => filter.matches(&view, ctx),
        // Bare scalar; an unreadable row passes to whoever reports it.
        Err(_) => match InnerValue::from_bytes(bytes.as_ref()) {
            Ok(value) => filter.matches(&value, ctx),
            Err(_) => true,
        },
    }
}

impl TableManager {
    /// Scan a sorted index for a range of record_ids, then apply the
    /// usual read pipeline (residual filter, projection, group_by,
    /// aggregates, sort, paginate).
    #[allow(clippy::too_many_arguments)] // read-path parameters mirror query plan fields
    pub(crate) async fn read_sorted_index_scan(
        &self,
        query: &ReadQuery,
        ctx: &FilterContext<'_>,
        interner: &Interner,
        index_name: u64,
        lower_encoded: Option<&[u8]>,
        upper_encoded: Option<&[u8]>,
        residual: Option<&Filter>,
        contract: RowContract,
        start: Instant,
    ) -> DbResult<QueryResult> {
        if query.pagination.keyset().is_some() {
            return Err(DbError::Validation(
                "Pagination::After (keyset pagination) is not supported on the index-scan read path"
                    .to_string(),
            ));
        }
        // ── Covering index-only eligibility gate (slice A3) ──────────────────
        //
        // If ALL conditions below hold, we can serve the result entirely from
        // the index postings without fetching records from the data store.
        // Any failed guard falls through to the existing full-fetch path BELOW
        // (unchanged).
        //
        // Guard 1: an MvccStore is attached (version authority for freshness).
        // Guard 2: no residual filter (would need the full record to evaluate).
        // Guard 3: no GROUP BY, no ORDER BY, no count_total.
        // Guard 4: no aggregates, no DISTINCT.
        // Guard 5: SELECT items are non-empty and every item is a top-level Field.
        // Guard 6: the index definition is a covering index.
        // Guard 7: every selected field is present in the index's included_fields.
        if let Some(mvcc) = self.mvcc_store_ref() {
            if residual.is_none()
                && query.group_by.is_none()
                && query.order_by.is_none()
                && !query.count_total
                && !exec::has_aggregates(&query.select)
                && !query.select.distinct
                && !query.with_version
                && !query.select.items.is_empty()
            {
                // Guard 5: every item must be SelectItem::Field { path: [single_seg], .. }
                let all_top_level_fields = query.select.items.iter().all(|item| {
                    matches!(
                        item,
                        SelectItem::Field { path, .. }
                            if matches!(path, FieldTarget::Source(p) if p.segments().len() == 1)
                    )
                });

                if all_top_level_fields {
                    // Collect the selected field ids (single segment each).
                    let selected_fields: Vec<u64> = query
                        .select
                        .items
                        .iter()
                        .filter_map(|item| match item {
                            SelectItem::Field {
                                path: FieldTarget::Source(p),
                                ..
                            } => p.segments().first().map(|id| id.get()),
                            _ => None,
                        })
                        .collect();

                    // Guard 6: the definition is a covering index.
                    if let Some(def) = self
                        .sorted_indexes()
                        .find_by_name_interned(index_name)
                        .filter(|d| d.is_covering())
                    {
                        // Guard 7: every selected field is present in the
                        // pre-interned covering projection (id paths only).
                        let all_covered = selected_fields.iter().all(|sel_field| {
                            def.included_fields_interned
                                .iter()
                                .any(|inc| inc.len() == 1 && inc[0] == *sel_field)
                        });

                        if all_covered {
                            // ── Index-only execution path ─────────────────────
                            // P0-3a (#1037): if the index is being dropped, fall through to
                            // the full-fetch path below. This preserves the pre-fix behavior
                            // (which would have served the full scan anyway) and is strictly
                            // better than a silent empty result.
                            let entries_opt = self
                                .sorted_indexes()
                                .lookup_range_with_values(index_name, lower_encoded, upper_encoded)
                                .await;

                            match entries_opt {
                                Err(DbError::IndexDrainInProgress(_)) => {
                                    // Index is in drain window — fall back to full scan.
                                    // This matches slice 1's behavior (read_index_scan.rs:660-679).
                                }
                                Err(e) => return Err(e),
                                Ok(entries) => {
                                    // Single accounting point: this covering-index
                                    // path builds and returns rows directly — it
                                    // never streams through collect/paged, so
                                    // counting the candidate entries here is the
                                    // only viewed accounting for the path.
                                    if let Some(meter) = ctx.row_byte_meter {
                                        meter.viewed(entries.len() as u64);
                                    }
                                    let mut matched: Vec<(RecordId, InnerValue)> =
                                        Vec::with_capacity(entries.len());
                                    let mut fallback: Vec<RecordId> = Vec::new();
                                    // A direct write posts before it publishes.
                                    let committed = mvcc.current_committed_version();

                                    for (id, pv) in &entries {
                                        match decode_covering_projection(pv) {
                                            Some((v, proj))
                                                if v <= committed
                                                    && mvcc
                                                        .live_version(id.as_bytes())
                                                        .is_some_and(|hwm| hwm == v) =>
                                            {
                                                // Posting is fresh — reconstruct the row.
                                                let mut inner_map = new_map();
                                                for (dotted_name, leaf) in proj {
                                                    // dotted_name is a single segment here
                                                    // (eligibility gate ensures top-level fields only).
                                                    let key = interner
                                                        .touch_ind(dotted_name.as_str())
                                                        .map_err(|e| {
                                                            shamir_storage::error::DbError::Codec(
                                                                e.to_string(),
                                                            )
                                                        })?
                                                        .into_key();
                                                    inner_map.insert(key, leaf);
                                                }
                                                matched.push((*id, InnerValue::Map(inner_map)));
                                            }
                                            _ => {
                                                // None (corrupt/empty posting), version mismatch or
                                                // a version not visible yet — fall back to a full
                                                // fetch.
                                                fallback.push(*id);
                                            }
                                        }
                                    }

                                    // Resolve fallbacks with a single get_many call.
                                    // A `None` result means the record was deleted after the
                                    // posting was written — silently skip it (no phantom).
                                    if !fallback.is_empty() {
                                        // A row may have several entries: take
                                        // it once, and only if it still matches.
                                        let mut taken: shamir_collections::TFxSet<RecordId> =
                                            matched.iter().map(|(id, _)| *id).collect();
                                        fallback.retain(|id| taken.insert(*id));
                                        let filter = self
                                            .compile_row_filter_opt(query.r#where.as_ref())
                                            .await?;
                                        let recs = self.get_many(&fallback).await?;
                                        for (id, opt) in fallback.iter().zip(recs) {
                                            if let Some(record) = opt.filter(|record| {
                                                filter
                                                    .as_ref()
                                                    .is_none_or(|f| f.matches(record, ctx))
                                            }) {
                                                matched.push((*id, record));
                                            }
                                            // None → deleted record; skip to prevent phantom reads.
                                        }
                                    }

                                    let records_scanned = matched.len() as u64;

                                    // Pipeline tail: no residual, no group_by, no aggregates,
                                    // no order_by (all excluded by the eligibility guard above).
                                    if let Some((paged, pagination)) = try_project_page_only(
                                        query, &matched, interner, ctx, contract,
                                    )? {
                                        let records_returned = paged.len() as u64;
                                        return Ok(QueryResult::with_stats(
                                            paged,
                                            QueryStats {
                                                index_used: Some(format!(
                                                    "sorted_idx_{index_name}_covering"
                                                )),
                                                records_scanned,
                                                records_returned,
                                                execution_time_us: start.elapsed().as_micros()
                                                    as u64,
                                            },
                                        )
                                        .with_pagination(pagination));
                                    }

                                    let result_qv = exec::apply_select_value_with_context(
                                        &matched,
                                        &query.select,
                                        interner,
                                        ctx,
                                    )?;
                                    let (paged_qv, paged_ids, pagination) = paginate_ids(
                                        result_qv,
                                        matched.iter().map(|(id, _)| *id),
                                        contract.is_numeric(),
                                        query,
                                    );
                                    let paged: Vec<QueryRecord> =
                                        crate::read::numeric_row::records_from_qvs(
                                            paged_qv,
                                            contract,
                                            &query.select,
                                            query.group_by.as_ref(),
                                            &paged_ids,
                                            interner,
                                            ctx,
                                        )?;
                                    let records_returned = paged.len() as u64;
                                    return Ok(QueryResult::with_stats(
                                        paged,
                                        QueryStats {
                                            index_used: Some(format!(
                                                "sorted_idx_{index_name}_covering"
                                            )),
                                            records_scanned,
                                            records_returned,
                                            execution_time_us: start.elapsed().as_micros() as u64,
                                        },
                                    )
                                    .with_pagination(pagination));
                                }
                            }
                        }
                    }
                }
            }
        }
        // ── End covering index-only gate ─────────────────────────────────────
        // Fall through to the existing full-fetch path (byte-identical below).

        // 1. Lookup matching RecordIds from the sorted index. F-12 (#1079):
        //    `lookup_range` now returns an already-sorted, already-deduped
        //    `Vec<RecordId>` directly, so no second collect is needed here.
        let id_vec = self
            .sorted_indexes()
            .lookup_range(index_name, lower_encoded, upper_encoded)
            .await?;

        self.read_candidate_ids(
            query,
            ctx,
            interner,
            &id_vec,
            format!("sorted_idx_{index_name}"),
            contract,
            start,
        )
        .await
    }

    /// The read pipeline over the rows an index named, in id order.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn read_candidate_ids(
        &self,
        query: &ReadQuery,
        ctx: &FilterContext<'_>,
        interner: &Interner,
        id_vec: &[RecordId],
        index_used: String,
        contract: RowContract,
        start: Instant,
    ) -> DbResult<QueryResult> {
        // 2. The whole condition, not only what the index leaves open: the rows
        //    are read after the lookup, and one may have changed in between.
        let filter_cb: Option<FilterNode> =
            self.compile_row_filter_opt(query.r#where.as_ref()).await?;

        let has_group_by = query.group_by.is_some();
        let has_agg = exec::has_aggregates(&query.select);
        let needs_inner = has_group_by || has_agg;

        // S4: aggregate paths now use bytes + RecordView lens (same as the
        // plain SELECT branch). No full InnerValue decode per row.
        if needs_inner {
            // ── Aggregate / GROUP BY branch (S4 — zero-copy RecordView lens) ──
            let (mut result_qv, records_scanned) = self
                .aggregate_rows(query, id_vec, filter_cb.as_ref(), interner, ctx)
                .await?;

            if query.select.distinct {
                result_qv = exec::apply_distinct_qv_yielding(result_qv).await?;
            }
            if let Some(ref order_by) = query.order_by {
                shamir_engine_query::query::read::order::apply_order_by_qv_yielding(
                    &mut result_qv,
                    None,
                    None,
                    order_by,
                    interner,
                    ctx.interner_overlay_reverse(),
                    &order_slot_keys(query, interner, ctx.interner_overlay_reverse())?,
                )
                .await?;
            }

            let (paged_qv, pagination) =
                exec::apply_pagination(result_qv, &query.pagination, query.count_total);
            let paged: Vec<QueryRecord> = crate::read::numeric_row::records_from_qvs(
                paged_qv,
                contract,
                &query.select,
                query.group_by.as_ref(),
                &[],
                interner,
                ctx,
            )?;
            let records_returned = paged.len() as u64;

            Ok(QueryResult::with_stats(
                paged,
                QueryStats {
                    index_used: Some(index_used),
                    records_scanned,
                    records_returned,
                    execution_time_us: start.elapsed().as_micros() as u64,
                },
            )
            .with_pagination(pagination))
        } else {
            // ── Plain SELECT branch (S3 — zero-copy RecordView lens) ─────────
            let mut matched: Vec<(RecordId, Bytes)> = Vec::new();
            let mut corrupt: Vec<CorruptRecordRef> = Vec::new();
            let read = self
                .visit_rows(id_vec, page_bound(query), |id, bytes| {
                    if !readable_row(&bytes) {
                        corrupt.push(CorruptRecordRef {
                            table: self.name().to_string(),
                            id,
                        });
                    } else if row_passes(filter_cb.as_ref(), &bytes, ctx) {
                        matched.push((id, bytes));
                    }
                    matched.len()
                })
                .await?;
            if let Some(meter) = ctx.row_byte_meter {
                meter.viewed(read);
            }

            let records_scanned = matched.len() as u64;
            // Row accounting is single-point at the get_many_bytes fetch above;
            // do not also count matched here (same rows, would double-count).

            // Opt #3a (LIMIT push-down)
            if let Some((paged, pagination)) = try_project_page_only_bytes(
                query,
                &matched,
                interner,
                contract,
                ctx,
                self.name(),
                &mut corrupt,
            )? {
                let records_returned = paged.len() as u64;
                return Ok(QueryResult::with_stats(
                    paged,
                    QueryStats {
                        index_used: Some(index_used),
                        records_scanned,
                        records_returned,
                        execution_time_us: start.elapsed().as_micros() as u64,
                    },
                )
                .with_pagination(pagination)
                .with_versions(versions_from_matched(
                    query,
                    self.mvcc_store_ref(),
                    &matched,
                ))
                .with_corrupt_records(corrupt));
            }

            let result_qv = apply_select_value_bytes(
                &matched,
                &query.select,
                interner,
                ctx,
                self.name(),
                &mut corrupt,
            )
            .await?;
            let keep_ids = (contract.is_numeric() || query.with_version) && !query.select.distinct;
            let (paged_qv, paged_ids, pagination) =
                finalize_qvs(result_qv, &matched, keep_ids, query, interner, ctx).await?;
            let paged: Vec<QueryRecord> = crate::read::numeric_row::records_from_qvs(
                paged_qv,
                contract,
                &query.select,
                query.group_by.as_ref(),
                &paged_ids,
                interner,
                ctx,
            )?;
            let records_returned = paged.len() as u64;

            Ok(QueryResult::with_stats(
                paged,
                QueryStats {
                    index_used: Some(index_used),
                    records_scanned,
                    records_returned,
                    execution_time_us: start.elapsed().as_micros() as u64,
                },
            )
            .with_pagination(pagination)
            .with_versions(collect_versions(
                query.with_version,
                self.mvcc_store_ref(),
                &paged_ids,
            ))
            .with_corrupt_records(corrupt))
        }
    }

    /// Index scan path: fetch records by index, apply the whole filter + pipeline.
    ///
    /// `lookup_sets` contains one or more value sets to look up.
    /// For Eq — one set. For In — one set per value. Results are unioned.
    #[allow(clippy::too_many_arguments)] // read-path parameters mirror query plan fields
    pub(crate) async fn read_index_scan(
        &self,
        query: &ReadQuery,
        ctx: &FilterContext<'_>,
        interner: &Interner,
        index: EqIndex,
        lookup_sets: &[Vec<InnerValue>],
        contract: RowContract,
        start: Instant,
    ) -> DbResult<Option<QueryResult>> {
        if query.pagination.keyset().is_some() {
            return Err(DbError::Validation(
                "Pagination::After (keyset pagination) is not supported on the index-scan read path"
                    .to_string(),
            ));
        }
        // 1. Lookup matching RecordIds from index (union across all sets)
        let mut record_ids = new_set::<RecordId>();
        for values in lookup_sets {
            // P0-3a (#1011): `None` = a DROP of this index is in its
            // drain→sweep window — the result is deliberately withheld. Return
            // `Ok(None)` so `read_impl` falls through to its full-scan tail
            // instead of returning a partial (wrong) row set here. Returning an
            // empty set would silently look identical to "the index has no
            // matches", which is strictly worse than the pre-fix status quo.
            let ids = match self.lookup_equal(index, values).await? {
                Some(ids) => ids,
                None => return Ok(None),
            };
            // Audit 1.5/3.2: `ids` is now `Arc<[RecordId]>` — a sorted
            // slice (O(1) cache-hit). Iterate the contiguous buffer to
            // union into the result set.
            record_ids.extend(ids.iter().copied());
        }

        // 2. The whole condition, as in the sorted scan above.
        let filter_cb: Option<FilterNode> =
            self.compile_row_filter_opt(query.r#where.as_ref()).await?;

        let id_vec: Vec<RecordId> = record_ids.iter().copied().collect();

        let has_group_by = query.group_by.is_some();
        let has_agg = exec::has_aggregates(&query.select);
        let needs_inner = has_group_by || has_agg;

        let index_name = index.name_interned();

        // Resolve index name for stats — needed by both paths below.
        let index_name_str = interner
            .get_str(&InternerKey::new(index_name))
            .map(|arc| arc.to_string())
            .unwrap_or_else(|| index_name.to_string());

        // S4: aggregate paths now use bytes + RecordView lens (same as the
        // plain SELECT branch). No full InnerValue decode per row.
        if needs_inner {
            // ── Aggregate / GROUP BY branch (S4 — zero-copy RecordView lens) ──
            let (mut result_qv, records_scanned) = self
                .aggregate_rows(query, &id_vec, filter_cb.as_ref(), interner, ctx)
                .await?;

            if query.select.distinct {
                result_qv = exec::apply_distinct_qv_yielding(result_qv).await?;
            }
            if let Some(ref order_by) = query.order_by {
                shamir_engine_query::query::read::order::apply_order_by_qv_yielding(
                    &mut result_qv,
                    None,
                    None,
                    order_by,
                    interner,
                    ctx.interner_overlay_reverse(),
                    &order_slot_keys(query, interner, ctx.interner_overlay_reverse())?,
                )
                .await?;
            }

            let (records_qv, pagination) =
                exec::apply_pagination(result_qv, &query.pagination, query.count_total);

            let elapsed = start.elapsed();
            let records_returned = records_qv.len() as u64;
            let records: Vec<QueryRecord> = crate::read::numeric_row::records_from_qvs(
                records_qv,
                contract,
                &query.select,
                query.group_by.as_ref(),
                &[],
                interner,
                ctx,
            )?;

            Ok(Some(
                QueryResult::with_stats(
                    records,
                    QueryStats {
                        index_used: Some(index_name_str),
                        records_scanned,
                        records_returned,
                        execution_time_us: elapsed.as_micros() as u64,
                    },
                )
                .with_pagination(pagination),
            ))
        } else {
            // ── Plain SELECT branch (S3 — zero-copy RecordView lens) ─────────
            let mut matched: Vec<(RecordId, Bytes)> = Vec::new();
            let mut corrupt: Vec<CorruptRecordRef> = Vec::new();
            let read = self
                .visit_rows(&id_vec, page_bound(query), |id, bytes| {
                    if !readable_row(&bytes) {
                        corrupt.push(CorruptRecordRef {
                            table: self.name().to_string(),
                            id,
                        });
                    } else if row_passes(filter_cb.as_ref(), &bytes, ctx) {
                        matched.push((id, bytes));
                    }
                    matched.len()
                })
                .await?;
            if let Some(meter) = ctx.row_byte_meter {
                meter.viewed(read);
            }

            let records_scanned = matched.len() as u64;
            // Row accounting is single-point at the get_many_bytes fetch above;
            // do not also count matched here (same rows, would double-count).

            // Opt #3a (LIMIT push-down)
            if let Some((paged, pagination)) = try_project_page_only_bytes(
                query,
                &matched,
                interner,
                contract,
                ctx,
                self.name(),
                &mut corrupt,
            )? {
                let elapsed = start.elapsed();
                let records_returned = paged.len() as u64;
                return Ok(Some(
                    QueryResult::with_stats(
                        paged,
                        QueryStats {
                            index_used: Some(index_name_str),
                            records_scanned,
                            records_returned,
                            execution_time_us: elapsed.as_micros() as u64,
                        },
                    )
                    .with_pagination(pagination)
                    .with_versions(versions_from_matched(
                        query,
                        self.mvcc_store_ref(),
                        &matched,
                    ))
                    .with_corrupt_records(corrupt),
                ));
            }

            let keep_ids = !query.select.distinct;
            let result_qv = apply_select_value_bytes(
                &matched,
                &query.select,
                interner,
                ctx,
                self.name(),
                &mut corrupt,
            )
            .await?;
            let (records_qv, row_ids, pagination) =
                finalize_qvs(result_qv, &matched, keep_ids, query, interner, ctx).await?;

            let elapsed = start.elapsed();
            let records_returned = records_qv.len() as u64;
            let records: Vec<QueryRecord> = crate::read::numeric_row::records_from_qvs(
                records_qv,
                contract,
                &query.select,
                query.group_by.as_ref(),
                &row_ids,
                interner,
                ctx,
            )?;

            Ok(Some(
                QueryResult::with_stats(
                    records,
                    QueryStats {
                        index_used: Some(index_name_str),
                        records_scanned,
                        records_returned,
                        execution_time_us: elapsed.as_micros() as u64,
                    },
                )
                .with_pagination(pagination)
                .with_versions(collect_versions(
                    query.with_version,
                    self.mvcc_store_ref(),
                    &row_ids,
                ))
                .with_corrupt_records(corrupt),
            ))
        }
    }

    /// GROUP BY / aggregates over the rows `ids` name, read in chunks and
    /// accumulated on the way. Answers the output rows and the rows matched.
    async fn aggregate_rows(
        &self,
        query: &ReadQuery,
        ids: &[RecordId],
        filter: Option<&FilterNode>,
        interner: &Interner,
        ctx: &FilterContext<'_>,
    ) -> DbResult<(Vec<QueryValue>, u64)> {
        let mut scan = AggregateScan::new(&query.select, query.group_by.as_ref(), interner, ctx)?;
        let mut matched = 0u64;
        let mut batch: Vec<(RecordId, Bytes)> = Vec::new();
        for chunk in ids.chunks(shamir_tunables::store_defaults::FULL_SCAN_BATCH) {
            let rows = self.get_many_bytes(chunk).await?;
            tokio::task::yield_now().await;
            if let Some(meter) = ctx.row_byte_meter {
                meter.viewed(rows.iter().filter(|row| row.is_some()).count() as u64);
            }
            batch.extend(chunk.iter().zip(rows).filter_map(|(id, row)| {
                row.filter(|bytes| row_passes(filter, bytes, ctx))
                    .map(|bytes| (*id, bytes))
            }));
            matched += batch.len() as u64;
            scan.push(&batch)?;
            batch.clear();
        }
        Ok((scan.finish_yielding().await?, matched))
    }
}
