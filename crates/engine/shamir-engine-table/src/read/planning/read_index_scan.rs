//! Index-backed read execution for TableManager.
//!
//! Implements the sorted-index range scan (`read_sorted_index_scan`),
//! the ORDER BY + LIMIT K fast path (`read_order_limit_fast`), and the
//! equality/In index scan path (`read_index_scan`).

use std::time::Instant;

use bytes::Bytes;

use shamir_engine_query::query::filter::eval::FilterNode;
use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_engine_query::query::filter::{compile_filter_with_context, Filter};
use shamir_engine_query::query::read::order::PREALLOC_CAP;
use shamir_engine_query::query::read::{
    exec, QueryRecord, QueryResult, QueryStats, ReadQuery, SelectItem,
};
use shamir_index::base_index::sorted_index_manager::decode_covering_projection;
use shamir_query_types::read::{FieldTarget, OrderDirection};
use shamir_storage::error::{DbError, DbResult};
use shamir_types::core::interner::{Interner, InternerKey};
use shamir_types::types::common::{new_map, new_set};
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use crate::read::dispatch::explain::{
    apply_select_value_bytes, select_slot_keys, try_project_page_only, try_project_page_only_bytes,
};
use crate::read::execution::dispatch::{collect_versions, versions_from_matched};
use crate::read::numeric_row::RowContract;
use crate::table_manager::TableManager;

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

                                    for (id, pv) in &entries {
                                        match decode_covering_projection(pv) {
                                            Some((v, proj))
                                                if mvcc
                                                    .live_version(id.as_bytes())
                                                    .is_none_or(|hwm| hwm == v) =>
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
                                                // None (corrupt/empty posting) or version mismatch —
                                                // fall back to a full fetch.
                                                fallback.push(*id);
                                            }
                                        }
                                    }

                                    // Resolve fallbacks with a single get_many call.
                                    // A `None` result means the record was deleted after the
                                    // posting was written — silently skip it (no phantom).
                                    if !fallback.is_empty() {
                                        let recs = self.get_many(&fallback).await?;
                                        for (id, opt) in fallback.iter().zip(recs) {
                                            if let Some(record) = opt {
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
                                    let (paged_qv, pagination) = exec::apply_pagination(
                                        result_qv,
                                        &query.pagination,
                                        query.count_total,
                                    );
                                    let paged: Vec<QueryRecord> =
                                        crate::read::numeric_row::records_from_qvs(
                                            paged_qv,
                                            contract,
                                            &query.select,
                                            query.group_by.as_ref(),
                                            &[],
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

        // 2. Compile residual filter if present.
        let residual_cb: Option<FilterNode> = residual.map(|f| compile_filter_with_context(f, ctx));

        let has_group_by = query.group_by.is_some();
        let has_agg = exec::has_aggregates(&query.select);
        let needs_inner = has_group_by || has_agg;

        // S4: aggregate paths now use bytes + RecordView lens (same as the
        // plain SELECT branch). No full InnerValue decode per row.
        if needs_inner {
            // ── Aggregate / GROUP BY branch (S4 — zero-copy RecordView lens) ──
            let raw = self.get_many_bytes(&id_vec).await?;
            if let Some(meter) = ctx.row_byte_meter {
                meter.viewed(raw.iter().filter(|row| row.is_some()).count() as u64);
            }
            let mut matched: Vec<(RecordId, Bytes)> = Vec::with_capacity(id_vec.len());
            for (id, opt) in id_vec.iter().zip(raw) {
                if let Some(bytes) = opt {
                    let passes = match &residual_cb {
                        Some(cb) => {
                            match shamir_types::record_view::RecordView::new(&bytes) {
                                Ok(view) => cb.matches(&view, ctx),
                                Err(_) => {
                                    // Bare-scalar fallback: decode to InnerValue.
                                    match InnerValue::from_bytes(bytes.as_ref()) {
                                        Ok(iv) => cb.matches(&iv, ctx),
                                        Err(_) => false,
                                    }
                                }
                            }
                        }
                        None => true,
                    };
                    if passes {
                        matched.push((*id, bytes));
                    }
                }
            }

            let records_scanned = matched.len() as u64;
            // Row accounting is single-point at the get_many_bytes fetch above;
            // do not also count matched here (same rows, would double-count).

            // try_project_page_only gates out for aggregates/group_by (always
            // None here) — skip the call entirely on this branch.

            let mut result_qv = if has_group_by {
                exec::validate_aggregate_select(&query.select)?;
                #[expect(
                    clippy::unwrap_used,
                    reason = "guard: has_group_by selects this branch only when group_by is present"
                )]
                let group_by = query.group_by.as_ref().unwrap();
                exec::try_apply_group_by(&matched, group_by, &query.select, interner, ctx)?
            } else {
                exec::validate_aggregate_select(&query.select)?;
                exec::apply_aggregate_all_with_context(&matched, &query.select, interner, ctx)?
            };

            if let Some(ref order_by) = query.order_by {
                exec::apply_order_by_qv(
                    &mut result_qv,
                    order_by,
                    interner,
                    &select_slot_keys(&query.select, interner, ctx.interner_overlay_reverse())?,
                );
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
                    index_used: Some(format!("sorted_idx_{index_name}")),
                    records_scanned,
                    records_returned,
                    execution_time_us: start.elapsed().as_micros() as u64,
                },
            )
            .with_pagination(pagination))
        } else {
            // ── Plain SELECT branch (S3 — zero-copy RecordView lens) ─────────
            let raw = self.get_many_bytes(&id_vec).await?;
            if let Some(meter) = ctx.row_byte_meter {
                meter.viewed(raw.iter().filter(|row| row.is_some()).count() as u64);
            }
            let mut matched: Vec<(RecordId, Bytes)> = Vec::with_capacity(id_vec.len());
            for (id, opt) in id_vec.iter().zip(raw) {
                if let Some(bytes) = opt {
                    let passes = match &residual_cb {
                        Some(cb) => {
                            match shamir_types::record_view::RecordView::new(&bytes) {
                                Ok(view) => cb.matches(&view, ctx),
                                Err(_) => {
                                    // Bare-scalar fallback: decode to InnerValue.
                                    match InnerValue::from_bytes(bytes.as_ref()) {
                                        Ok(iv) => cb.matches(&iv, ctx),
                                        Err(_) => false,
                                    }
                                }
                            }
                        }
                        None => true,
                    };
                    if passes {
                        matched.push((*id, bytes));
                    }
                }
            }

            let records_scanned = matched.len() as u64;
            // Row accounting is single-point at the get_many_bytes fetch above;
            // do not also count matched here (same rows, would double-count).
            let mut corrupt: Vec<shamir_engine_query::query::read::CorruptRecordRef> = Vec::new();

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
                        index_used: Some(format!("sorted_idx_{index_name}")),
                        records_scanned,
                        records_returned,
                        execution_time_us: start.elapsed().as_micros() as u64,
                    },
                )
                .with_pagination(pagination)
                .with_corrupt_records(corrupt));
            }

            let mut result_qv = apply_select_value_bytes(
                &matched,
                &query.select,
                interner,
                ctx,
                self.name(),
                &mut corrupt,
            )?;

            if let Some(ref order_by) = query.order_by {
                exec::apply_order_by_qv(
                    &mut result_qv,
                    order_by,
                    interner,
                    &select_slot_keys(&query.select, interner, ctx.interner_overlay_reverse())?,
                );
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
                    index_used: Some(format!("sorted_idx_{index_name}")),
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
            .with_corrupt_records(corrupt))
        }
    }

    /// Execute the ORDER BY LIMIT K fast path: pull `skip + take`
    /// record ids from the sorted index in the requested direction,
    /// skip the offset, load + project.
    #[allow(clippy::too_many_arguments)] // read-path parameters mirror query plan fields
    pub(crate) async fn read_order_limit_fast(
        &self,
        query: &ReadQuery,
        ctx: &FilterContext<'_>,
        interner: &Interner,
        index_name: u64,
        take: usize,
        skip: usize,
        direction: shamir_query_types::read::OrderDirection,
        contract: RowContract,
        start: Instant,
    ) -> DbResult<QueryResult> {
        let want = skip.checked_add(take).ok_or_else(|| {
            shamir_storage::error::DbError::Validation("LIMIT + OFFSET overflow".to_string())
        })?;
        if want > 1_000_000 {
            return Err(DbError::Validation(
                "pagination window exceeds 1000000".into(),
            ));
        }

        let (ids, label) = match direction {
            OrderDirection::Asc => (
                self.sorted_indexes()
                    .lookup_first_k(index_name, want)
                    .await?,
                format!("sorted_idx_{index_name}_first_k"),
            ),
            OrderDirection::Desc => (
                self.sorted_indexes()
                    .lookup_last_k(index_name, want)
                    .await?,
                format!("sorted_idx_{index_name}_last_k"),
            ),
        };

        let records_scanned = ids.len() as u64;
        let needed: Vec<RecordId> = ids.into_iter().skip(skip).collect();
        let fetched = self.get_many_bytes(&needed).await?;
        if let Some(meter) = ctx.row_byte_meter {
            meter.viewed(fetched.iter().filter(|row| row.is_some()).count() as u64);
        }
        let mut matched: Vec<(RecordId, Bytes)> = Vec::with_capacity(take.min(PREALLOC_CAP));
        for (id, opt) in needed.iter().zip(fetched) {
            if matched.len() == take {
                break;
            }
            if let Some(bytes) = opt {
                matched.push((*id, bytes));
            }
        }

        let mut corrupt: Vec<shamir_engine_query::query::read::CorruptRecordRef> = Vec::new();
        let result_qv = apply_select_value_bytes(
            &matched,
            &query.select,
            interner,
            ctx,
            self.name(),
            &mut corrupt,
        )?;
        let records_returned = result_qv.len() as u64;
        let ids: Vec<RecordId> = matched.iter().map(|(id, _)| *id).collect();
        let result: Vec<QueryRecord> = crate::read::numeric_row::records_from_qvs(
            result_qv,
            contract,
            &query.select,
            query.group_by.as_ref(),
            &ids,
            interner,
            ctx,
        )?;

        Ok(QueryResult {
            records: result,
            stats: Some(QueryStats {
                index_used: Some(label),
                records_scanned,
                records_returned,
                execution_time_us: start.elapsed().as_micros() as u64,
            }),
            // #128 sibling regression: this sorted-index LIMIT fast path
            // dropped pagination the same way the top-K heap did. Route it
            // through the shared helper so the wire contract holds.
            pagination: exec::fast_path_pagination(&query.pagination),
            value: None,
            explain: None,
            skipped: false,
            // FG-2: order_limit_fast preserves sorted-index order (no
            // in-memory ORDER BY reorder) — thread versions directly.
            versions: {
                let ids: Vec<RecordId> = matched.iter().map(|(id, _)| *id).collect();
                collect_versions(query.with_version, self.mvcc_store_ref(), &ids)
            },
            corrupt_records: corrupt,
            ..Default::default()
        })
    }

    /// Execute the keyset-seek (Pagination::After) fast path.
    ///
    /// Uses the sorted index to fetch all record IDs in the half-plane
    /// beyond the seek key (inclusive boundary from `lookup_range`),
    /// then excludes rows whose ORDER BY value equals the seek value
    /// (exclusive semantics), sorts by ORDER BY direction, and takes
    /// `limit`.
    ///
    /// ASC  → lower bound = seek key, upper = open; strictly greater.
    /// DESC → lower = open, upper bound = seek key; strictly less.
    #[allow(clippy::too_many_arguments)] // read-path parameters mirror query plan fields
    pub(crate) async fn read_keyset_seek(
        &self,
        query: &ReadQuery,
        ctx: &FilterContext<'_>,
        interner: &Interner,
        index_name: u64,
        encoded_key: &[u8],
        after_id: Option<&RecordId>,
        limit: usize,
        direction: shamir_query_types::read::OrderDirection,
        contract: RowContract,
        start: Instant,
    ) -> DbResult<QueryResult> {
        // Audit 1.2: walk the sorted index in value order, dropping the
        // boundary rows (value == seek) inline and stopping after `limit`
        // survivors — O(limit + |rows == seek|) per page instead of the
        // old O(remaining table) fetch → project → full-sort → truncate.
        // The index returns IDs already in ORDER BY direction, so no
        // post-fetch sort is needed.
        //
        // G2 (#526): the index returns the first `limit` PHYSICAL entries,
        // but some may be STALE — the posting still lists a record id whose
        // body has been deleted / superseded, so `get_many_bytes` yields
        // `None` and the row is dropped. Naively that under-fills the page
        // even though more LIVE rows exist further in the range. Fix: loop —
        // keep pulling ordered pages (each resumed strictly past the previous
        // one via the index cursor) until we have `limit` LIVE rows OR the
        // index reports the range exhausted (`cursor == None`, a genuine last
        // page). Ordering is preserved because every page continues the same
        // value-ordered walk; the loop can never spin forever because an
        // exhausted range always returns `cursor == None`.
        let forward = matches!(direction, OrderDirection::Asc);

        let mut matched: Vec<(RecordId, Bytes)> = Vec::with_capacity(limit.min(PREALLOC_CAP));
        let mut after_key: Option<Bytes> = None;

        loop {
            let need = (limit - matched.len()).min(PREALLOC_CAP);
            // Task #537 (bug found by adversarial review, fixed here):
            // `after_id` must be passed on EVERY internal-loop iteration, not
            // just the first. This loop resumes multiple times WITHIN A
            // SINGLE client request whenever a stale/dead posting forces
            // another page (G2/#526); that is a different notion of "page"
            // from the client-visible page-to-page cursor. `after_id` is a
            // fixed reference (the row the CLIENT already has, from a
            // PREVIOUS request) — it only ever affects rows whose encoded
            // value still equals `seek_encoded` (`skip_boundary_row`'s `&&`
            // guard), so re-passing it on later internal iterations cannot
            // wrongly skip a row the walk has already moved past (its value
            // no longer matches `seek_encoded`, so the boundary check never
            // fires for it). Dropping it to `None` after the first internal
            // iteration (the original, buggy version of this line) made
            // `skip_boundary_row` unconditionally skip ALL remaining
            // boundary-value rows on that later iteration — reopening the
            // exact permanent-data-loss bug this task exists to fix, for any
            // tied row that happens to sit behind a stale posting.
            let (id_vec, cursor) = self
                .sorted_indexes()
                .lookup_range_first_k_page(
                    index_name,
                    encoded_key,
                    after_key.as_deref(),
                    after_id,
                    need,
                    forward,
                )
                .await?;

            // Fetch record bytes (already value-ordered, already ≤ need).
            let raw = self.get_many_bytes(&id_vec).await?;
            if let Some(meter) = ctx.row_byte_meter {
                meter.viewed(raw.iter().filter(|row| row.is_some()).count() as u64);
            }
            for (id, opt) in id_vec.iter().zip(raw) {
                if let Some(bytes) = opt {
                    matched.push((*id, bytes));
                    if matched.len() == limit {
                        break;
                    }
                }
            }

            // Stop when the page filled `limit`, or the index range is truly
            // exhausted (no resume cursor) — a genuine short last page.
            match cursor {
                Some(c) if matched.len() < limit => after_key = Some(c),
                _ => break,
            }
        }

        // Project to QueryValue in value order — no sort, no exclusion
        // filter (both are now handled by the ordered early-stop walk).
        let mut corrupt: Vec<shamir_engine_query::query::read::CorruptRecordRef> = Vec::new();
        let result_qv = apply_select_value_bytes(
            &matched,
            &query.select,
            interner,
            ctx,
            self.name(),
            &mut corrupt,
        )?;

        let records_scanned = matched.len() as u64;
        // Row accounting is single-point at the get_many_bytes fetch above;
        // do not also count matched here (same rows, would double-count).
        let records_returned = result_qv.len() as u64;

        // Task #537: surface each row's stable identity so a client can echo
        // it back as the `after_id` tie-breaker on the next page request.
        // We inject `_id` via the existing `InsertedRecord` wire pattern —
        // strictly additive: the `_id` key appears in the row map alongside
        // the projected fields; clients that ignore it are unaffected. This
        // is the ONLY read path that emits `_id`, and only because keyset
        // pagination is precisely where a per-row cursor is needed.
        // `result_qv` is in the same order as `matched`, so zip is aligned.
        let result: Vec<QueryRecord> = matched
            .iter()
            .map(|(id, _)| *id)
            .zip(result_qv)
            .map(|(id, fields)| match contract {
                // Local keyset rows keep the historical `InsertedRecord`
                // shape: name-keyed fields + the record id in the carrier
                // (the `_id` tie-breaker channel #537 relies on).
                RowContract::LocalDirect => Ok(QueryRecord::Inserted(
                    shamir_query_types::write::InsertedRecord {
                        id: Some(id),
                        fields,
                    },
                )),
                // Numeric rows are typed field-id `Full` rows, id in carrier.
                RowContract::Numeric(_) => crate::read::numeric_row::keyed_row(&fields, id, ctx),
            })
            .collect::<shamir_storage::error::DbResult<Vec<_>>>()?;

        Ok(QueryResult::with_stats(
            result,
            QueryStats {
                index_used: Some(format!("sorted_idx_{index_name}_keyset")),
                records_scanned,
                records_returned,
                execution_time_us: start.elapsed().as_micros() as u64,
            },
        )
        .with_pagination(exec::fast_path_pagination(&query.pagination))
        .with_corrupt_records(corrupt))
    }
    ///
    /// Index scan path: fetch records by index, apply residual filter + pipeline.
    ///
    /// `lookup_sets` contains one or more value sets to look up.
    /// For Eq — one set. For In — one set per value. Results are unioned.
    #[allow(clippy::too_many_arguments)] // read-path parameters mirror query plan fields
    pub(crate) async fn read_index_scan(
        &self,
        query: &ReadQuery,
        ctx: &FilterContext<'_>,
        interner: &Interner,
        index_name: u64,
        lookup_sets: &[Vec<InnerValue>],
        residual: Option<&Filter>,
        contract: RowContract,
        start: Instant,
    ) -> DbResult<Option<QueryResult>> {
        // 1. Lookup matching RecordIds from index (union across all sets)
        let mut record_ids = new_set::<RecordId>();
        for values in lookup_sets {
            // P0-3a (#1011): `None` = a DROP of this index is in its
            // drain→sweep window — the result is deliberately withheld. Return
            // `Ok(None)` so `read_impl` falls through to its full-scan tail
            // instead of returning a partial (wrong) row set here. Returning an
            // empty set would silently look identical to "the index has no
            // matches", which is strictly worse than the pre-fix status quo.
            let ids = match self
                .index_manager_ref()
                .lookup_by_index(index_name, values)
                .await?
            {
                Some(ids) => ids,
                None => return Ok(None),
            };
            // Audit 1.5/3.2: `ids` is now `Arc<[RecordId]>` — a sorted
            // slice (O(1) cache-hit). Iterate the contiguous buffer to
            // union into the result set.
            record_ids.extend(ids.iter().copied());
        }

        // 2. Compile residual filter if present
        let residual_cb: Option<FilterNode> = residual.map(|f| compile_filter_with_context(f, ctx));

        let id_vec: Vec<RecordId> = record_ids.iter().copied().collect();

        let has_group_by = query.group_by.is_some();
        let has_agg = exec::has_aggregates(&query.select);
        let needs_inner = has_group_by || has_agg;

        // Resolve index name for stats — needed by both paths below.
        let index_name_str = interner
            .get_str(&InternerKey::new(index_name))
            .map(|arc| arc.to_string())
            .unwrap_or_else(|| index_name.to_string());

        // S4: aggregate paths now use bytes + RecordView lens (same as the
        // plain SELECT branch). No full InnerValue decode per row.
        if needs_inner {
            // ── Aggregate / GROUP BY branch (S4 — zero-copy RecordView lens) ──
            let raw = self.get_many_bytes(&id_vec).await?;
            if let Some(meter) = ctx.row_byte_meter {
                meter.viewed(raw.iter().filter(|row| row.is_some()).count() as u64);
            }
            let mut matched: Vec<(RecordId, Bytes)> = Vec::with_capacity(id_vec.len());
            for (id, opt) in id_vec.iter().zip(raw) {
                if let Some(bytes) = opt {
                    let passes = match &residual_cb {
                        Some(cb) => {
                            match shamir_types::record_view::RecordView::new(&bytes) {
                                Ok(view) => cb.matches(&view, ctx),
                                Err(_) => {
                                    // Bare-scalar fallback: decode to InnerValue.
                                    match InnerValue::from_bytes(bytes.as_ref()) {
                                        Ok(iv) => cb.matches(&iv, ctx),
                                        Err(_) => false,
                                    }
                                }
                            }
                        }
                        None => true,
                    };
                    if passes {
                        matched.push((*id, bytes));
                    }
                }
            }

            let records_scanned = matched.len() as u64;
            // Row accounting is single-point at the get_many_bytes fetch above;
            // do not also count matched here (same rows, would double-count).

            // try_project_page_only gates out for aggregates/group_by (always
            // None here) — skip the call entirely on this branch.

            let mut result_qv = if has_group_by {
                exec::validate_aggregate_select(&query.select)?;
                #[expect(
                    clippy::unwrap_used,
                    reason = "guard: has_group_by selects this branch only when group_by is present"
                )]
                let group_by = query.group_by.as_ref().unwrap();
                exec::try_apply_group_by(&matched, group_by, &query.select, interner, ctx)?
            } else {
                exec::validate_aggregate_select(&query.select)?;
                exec::apply_aggregate_all_with_context(&matched, &query.select, interner, ctx)?
            };

            if query.select.distinct {
                result_qv = exec::apply_distinct_qv(result_qv);
            }
            if let Some(ref order_by) = query.order_by {
                exec::apply_order_by_qv(
                    &mut result_qv,
                    order_by,
                    interner,
                    &select_slot_keys(&query.select, interner, ctx.interner_overlay_reverse())?,
                );
            }

            let (records_qv, pagination) =
                exec::apply_pagination(result_qv, &query.pagination, query.count_total);

            let elapsed = start.elapsed();
            let records_returned = records_qv.len() as u64;
            let ids: Vec<RecordId> = matched.iter().map(|(id, _)| *id).collect();
            let records: Vec<QueryRecord> = crate::read::numeric_row::records_from_qvs(
                records_qv,
                contract,
                &query.select,
                query.group_by.as_ref(),
                &ids,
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
            let raw = self.get_many_bytes(&id_vec).await?;
            if let Some(meter) = ctx.row_byte_meter {
                meter.viewed(raw.iter().filter(|row| row.is_some()).count() as u64);
            }
            let mut matched: Vec<(RecordId, Bytes)> = Vec::with_capacity(id_vec.len());
            for (id, opt) in id_vec.iter().zip(raw) {
                if let Some(bytes) = opt {
                    let passes = match &residual_cb {
                        Some(cb) => {
                            match shamir_types::record_view::RecordView::new(&bytes) {
                                Ok(view) => cb.matches(&view, ctx),
                                Err(_) => {
                                    // Bare-scalar fallback: decode to InnerValue.
                                    match InnerValue::from_bytes(bytes.as_ref()) {
                                        Ok(iv) => cb.matches(&iv, ctx),
                                        Err(_) => false,
                                    }
                                }
                            }
                        }
                        None => true,
                    };
                    if passes {
                        matched.push((*id, bytes));
                    }
                }
            }

            let records_scanned = matched.len() as u64;
            // Row accounting is single-point at the get_many_bytes fetch above;
            // do not also count matched here (same rows, would double-count).
            let mut corrupt: Vec<shamir_engine_query::query::read::CorruptRecordRef> = Vec::new();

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
                    .with_corrupt_records(corrupt),
                ));
            }

            let mut result_qv = apply_select_value_bytes(
                &matched,
                &query.select,
                interner,
                ctx,
                self.name(),
                &mut corrupt,
            )?;

            if query.select.distinct {
                result_qv = exec::apply_distinct_qv(result_qv);
            }
            if let Some(ref order_by) = query.order_by {
                exec::apply_order_by_qv(
                    &mut result_qv,
                    order_by,
                    interner,
                    &select_slot_keys(&query.select, interner, ctx.interner_overlay_reverse())?,
                );
            }

            let (records_qv, pagination) =
                exec::apply_pagination(result_qv, &query.pagination, query.count_total);

            let elapsed = start.elapsed();
            let records_returned = records_qv.len() as u64;
            let ids: Vec<RecordId> = matched.iter().map(|(id, _)| *id).collect();
            let records: Vec<QueryRecord> = crate::read::numeric_row::records_from_qvs(
                records_qv,
                contract,
                &query.select,
                query.group_by.as_ref(),
                &ids,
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
                .with_versions(versions_from_matched(
                    query,
                    self.mvcc_store_ref(),
                    &matched,
                ))
                .with_corrupt_records(corrupt),
            ))
        }
    }
}
