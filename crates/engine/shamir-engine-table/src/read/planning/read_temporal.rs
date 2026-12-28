//! Temporal read strategies for TableManager.
//!
//! Implements `read_as_of` (point-in-time / MVCC snapshot) and
//! `read_history` (per-record version timeline).

use std::time::Instant;

use futures::StreamExt;

use super::read_planner::encode_dval_for_sort;
use crate::read::dispatch::scan::KeysetSource;
use bytes::Bytes;
use shamir_engine_query::query::filter::eval::FilterNode;
use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_engine_query::query::read::aggregate::AggregateScan;
use shamir_engine_query::query::read::order::{stored_order_items, stored_order_keys_from_bytes};
use shamir_engine_query::query::read::value_bytes::ValueBytes;
use shamir_engine_query::query::read::{
    exec, At, OrderDirection, QueryRecord, QueryResult, QueryStats, ReadQuery, Temporal,
};
use shamir_engine_repo::gate_visibility::observe_gate_with_budget;
use shamir_query_types::batch::{VisibilityPendingReason, VisibilityState};
use shamir_storage::error::{DbError, DbResult};
use shamir_tunables::store_defaults::FULL_SCAN_BATCH;
use shamir_tx::{RequestCancelled, WaitState};
use shamir_types::core::interner::Interner;
use shamir_types::types::record_id::RecordId;

use crate::read::execution::page_bound::{page_bound, readable_row};
use crate::read::numeric_row::RowContract;
use crate::read::planning::read_shape::check_read_shape;
use shamir_types::types::value::{InnerValue, QueryValue};

use crate::read::dispatch::explain::{
    apply_select_value_bytes, finalize_qvs, try_project_page_only_bytes,
};
use crate::support::storage::record_cow::RecordCow;
use crate::table_manager::TableManager;

impl TableManager {
    /// The next page of an unordered point-in-time read: rows of the version
    /// `query` names whose ids are greater than `after`, in id order. Nothing
    /// before `after` is read. `query` has no ORDER BY, grouping, DISTINCT,
    /// aggregate or `count_total`.
    pub async fn read_snapshot_after(
        &self,
        query: &ReadQuery,
        ctx: &FilterContext<'_>,
        after: RecordId,
    ) -> DbResult<QueryResult> {
        let start = Instant::now();
        let interner = self.interner().get().await?;
        let checked = check_read_shape(query, interner, ctx.interner_overlay_reverse())?;
        let query = checked.as_ref().unwrap_or(query);
        let Temporal::AsOf { at } = &query.temporal else {
            return Err(DbError::Validation(
                "resuming after a record id needs a point-in-time read".to_string(),
            ));
        };
        let contract = RowContract::Numeric(Default::default());
        self.read_as_of(
            query,
            ctx,
            interner,
            at.clone(),
            contract,
            start,
            Some(after),
        )
        .await
    }

    /// T4-asof: point-in-time read — return table state as it existed at
    /// the given `at` version or timestamp.
    ///
    /// Strategy: full-scan-at-version. Secondary/sorted indexes reflect the
    /// CURRENT state and cannot be used here — a record that matches a WHERE
    /// condition NOW may not have matched at `at`, and vice versa. We
    /// enumerate every record id, read each record AT the as-of version via
    /// `MvccStore::get_at`, apply the WHERE filter to the as-of value, then
    /// project. O(n) — versioned indexes are a later performance slice.
    ///
    /// Requires an MVCC-backed table; a non-MVCC table returns a clear error.
    ///
    /// `At::Version(v)` is validated against the contiguous completion floor;
    /// allocated but unsettled versions wait, unallocated versions are rejected.
    /// `At::Timestamp(t)` is resolved via `MvccStore::version_at_or_before_ts`;
    /// if no version has a recorded ts ≤ `t` this returns a clear error rather
    /// than silently treating it as Latest.
    ///
    /// `Latest` and `History` arms are NOT handled here — `read()` routes them
    /// before reaching this method.
    #[expect(
        clippy::too_many_arguments,
        reason = "the resume id joins the inputs of the shared read path"
    )]
    pub(crate) async fn read_as_of(
        &self,
        query: &ReadQuery,
        ctx: &FilterContext<'_>,
        interner: &Interner,
        at: At,
        contract: RowContract,
        start: Instant,
        after: Option<RecordId>,
    ) -> DbResult<QueryResult> {
        let mvcc = self.mvcc_store_ref().ok_or_else(|| {
            shamir_storage::error::DbError::Validation(
                "AsOf temporal read requires an MVCC-backed table".to_string(),
            )
        })?;

        // ── 1. Resolve `at` to a concrete version number. ──────────────────
        let version: u64 = match at {
            At::Version(v) => v,
            At::Timestamp(t) => match mvcc.version_at_or_before_ts(t).await? {
                Some(v) => v,
                None => {
                    // The commit times before the floor are gone with their versions.
                    let floor = mvcc.history_floor().await?;
                    if floor > 0 {
                        return Err(DbError::AsOfBelowHistoryFloor {
                            requested: 0,
                            floor,
                        });
                    }
                    return Err(shamir_storage::error::DbError::Validation(format!(
                            "AsOf(Timestamp({t})): no committed version with recorded ts ≤ {t}ms found; \
                             ensure the table has MVCC history and the timestamp is not earlier than all \
                             recorded versions"
                        )));
                }
            },
        };
        // Refused below the history floor; kept readable until this read ends.
        let _history = mvcc.pin_as_of(version).await?;
        // #2610 test seam: park AFTER the pin but BEFORE any row is read, so
        // a test can run an explicit vacuum in that window. Only for the
        // AGGREGATE scan path (`AggregateScan` below) — the seek arm has its
        // own F-58 hook deeper in, which this must not hijack. Reuses the
        // F-58 hook via the cfg(test) helper in `read_asof_seek`.
        #[cfg(test)]
        if exec::has_aggregates(&query.select) {
            super::read_asof_seek::fire_asof_aggregate_pause_test_hook().await;
        }

        // The changefeed handle carries the same repo gate as the MVCC store.
        // Standalone MVCC tables must attach it too: an eager floor cannot
        // establish that an explicit snapshot is stable.
        let gate = &self
            .changefeed
            .as_ref()
            .ok_or_else(|| DbError::Validation("AsOf read requires a repo gate".into()))?
            .gate;
        if version > gate.visible_floor() {
            let allocated = gate.version_allocation_high_water_mark();
            if version > allocated {
                return Err(DbError::AsOfFutureVersion {
                    requested: version,
                    allocated,
                });
            }
            // Cancel-safe: observation owns only a temporary gate waiter.
            let observe =
                observe_gate_with_budget(gate, version, ctx.remaining_read_visibility_budget());
            let visibility = if let Some(cancel) = ctx.cancel_handle() {
                let _wait = cancel.park(WaitState::Visibility);
                tokio::select! {
                    biased;
                    _ = cancel.wait_cancelled() => {
                        return Err(DbError::Io(std::io::Error::other(RequestCancelled)));
                    }
                    result = observe => result,
                }
            } else {
                observe.await
            }?;
            match visibility {
                VisibilityState::Visible => {}
                VisibilityState::Pending {
                    reason: VisibilityPendingReason::ReopenRequired,
                    visible_through,
                    blocking_version,
                } => {
                    if gate.visibility().reserve_pending_warning() {
                        log::warn!(
                            "AsOf read visibility wait ended in reopen-required: requested={version}, visible_through={visible_through}, blocking_version={blocking_version}",
                        );
                    }
                    return Err(DbError::AsOfReopenRequired { requested: version });
                }
                VisibilityState::Pending {
                    visible_through,
                    blocking_version,
                    ..
                } => {
                    gate.visibility().record_read_wait_timeout();
                    if gate.visibility().reserve_pending_warning() {
                        log::warn!(
                            "AsOf read visibility wait timed out: requested={version}, visible_through={visible_through}, blocking_version={blocking_version}",
                        );
                    }
                    return Err(DbError::AsOfVisibilityTimeout {
                        requested: version,
                        visible_through,
                        blocking_version,
                    });
                }
            }
        }

        // F-53b Step 2 (#878) / F-67 (#893): AsOf-aware sorted-index keyset
        // seek fast path.
        //
        // When the query is single-column indexed ORDER BY + keyset
        // pagination (`Pagination::After`) AND the per-index mutation
        // high-water gate confirms no concurrent write to THIS SPECIFIC
        // index (`idx_name`, the index `try_plan_keyset_seek` planned the
        // seek against) could have moved/removed a pinned posting
        // (`last_mutation_version(idx_name) <= version`), dispatch to the
        // seek arm BEFORE the inline-top-K and full-scan tails. The seek
        // walks the sorted index in ORDER BY direction
        // (`lookup_range_first_k_page`) and classifies each candidate
        // against the pinned snapshot via `version_of` + `get_at` —
        // `O(page_size)` per page instead of `O(N)`. A miss signal
        // (`Ok(None)` — `concurrent_modified > 0`, defence-in-depth) falls
        // through to the existing paths below.
        //
        // F-67 (#893) scope-narrowing: the gate is keyed per-index
        // (`name_interned`), not manager-wide. A concurrent write to an
        // UNRELATED sorted index on the same table no longer disables this
        // cursor's fast path — only a write to `idx_name` itself does. See
        // `SortedIndexManager::last_mutation_version`'s doc for the full
        // per-index monotonic-counter proof (re-derived from F-58's
        // manager-wide version).
        //
        // The gate is the load-bearing safety piece (see the spike memo §1.3
        // + §5.1): a current-state index CANNOT correctly serve an AsOf ORDER
        // BY query when a concurrent UPDATE to the indexed field MOVES a
        // posting or a concurrent DELETE REMOVES one. The gate makes those
        // cases impossible on this path; the classifier's
        // `concurrent_modified` counter is the belt-and-suspenders fallback.
        if let Some((idx_name, encoded_key, after_id, limit, direction)) =
            self.try_plan_keyset_seek_with_interner(query, interner, Some(ctx))
        {
            let planned = idx_name;
            let idx_name = planned.name_interned;
            if self.sorted_indexes().last_mutation_version(idx_name) <= version {
                if let Some(result) = self
                    .read_as_of_keyset_seek(
                        query,
                        ctx,
                        interner,
                        idx_name,
                        &encoded_key,
                        after_id.as_ref(),
                        limit,
                        direction,
                        version,
                        contract,
                        start,
                    )
                    .await?
                {
                    if self.sorted_indexes().is_current(planned) {
                        return Ok(result);
                    }
                }
                // `Ok(None)` — defence-in-depth fallback (concurrent_modified
                // > 0 under a gate that should have declined). Fall through to
                // the existing full-scan path below for this page.
            }
        }

        if let Some((key, _)) = query.pagination.keyset() {
            if query.r#where.is_some() {
                return Err(DbError::Validation(
                    "Pagination::After (keyset pagination) with WHERE is not supported on the AsOf full-scan read path"
                        .to_string(),
                ));
            }
            // The scan takes a complete scalar key over plain rows. An empty
            // key starts from the top, and the other shapes are a cursor's to
            // fall back from: the full scan below answers them.
            let seekable = query
                .order_by
                .as_ref()
                .is_some_and(|order| order.items.len() == key.len())
                && !key.is_empty()
                && key
                    .iter()
                    .all(|value| encode_dval_for_sort(value).is_some())
                && query.group_by.is_none()
                && !query.select.distinct
                && !exec::has_aggregates(&query.select);
            if seekable {
                let mut result = self
                    .read_keyset_scan(
                        query,
                        ctx,
                        interner,
                        KeysetSource::AsOf(version),
                        contract,
                        start,
                    )
                    .await?;
                if let Some(stats) = result.stats.as_mut() {
                    stats.index_used = Some("temporal_asof".to_string());
                }
                return Ok(result);
            }
        }

        // ── 2. Compile the WHERE filter (will be applied to AS-OF values). ──
        let filter_cb: Option<FilterNode> =
            self.compile_row_filter_opt(query.r#where.as_ref()).await?;

        // ── 3. One pass over the versions visible at `version`, in record-id
        //       order. It yields rows deleted after `version` and no row born
        //       after it. `after` resumes strictly past a record id.
        //
        //       NOTE: secondary/sorted indexes reflect the CURRENT state and are
        //       intentionally NOT used here. A versioned index is a later slice.
        self.ensure_repo_readable()?;
        let stream = mvcc.snapshot_stream_range(
            FULL_SCAN_BATCH,
            version,
            after.map(|id| id.to_bytes()),
            None,
        );
        futures::pin_mut!(stream);

        let mut matched: Vec<(RecordId, Bytes)> = Vec::new();
        let mut records_scanned: u64 = 0;

        // F-53a (#874): mirror read_collecting's inline top-K bounded heap.
        // When the query has ORDER BY + finite LIMIT (no distinct/group_by/
        // agg), project + push each WHERE-passing AS-OF row straight into a
        // `k = skip + take` heap DURING the scan, never accumulating the full
        // `matched` Vec. The pre-F-53a path always materialised every matched
        // `(RecordId, Bytes)` THEN sorted+paged post-hoc — full O(N) memory
        // even with a LIMIT. `read_as_of` carries the full `ReadQuery`, so the
        // order/limit spec IS in scope at the scan loop (unlike the brief's
        // hypothetical "needs separate follow-up" case) — this is the same
        // class of fix as read_collecting's.
        //
        // `with_version` is not supported on the temporal path (it always
        // returns `versions: None`), so the heap never needs to carry ids
        // here. `count_total` composes via the independent running counter.
        let has_group_by = query.group_by.is_some();
        let has_agg = exec::has_aggregates(&query.select);
        let (skip_resolved, take_resolved) = query
            .pagination
            .try_resolve()
            .map_err(|e| shamir_storage::error::DbError::Validation(e.to_string()))?;
        let use_topk = query.order_by.is_some()
            && take_resolved.is_some()
            && !query.select.distinct
            && !has_group_by
            && !has_agg;
        let slot_keys = if use_topk {
            Some(crate::read::dispatch::explain::select_slot_keys(
                &query.select,
                interner,
                ctx.interner_overlay_reverse(),
            )?)
        } else {
            None
        };
        let keep_ids = contract.is_numeric() && !query.select.distinct && !has_group_by && !has_agg;
        let mut topk_heap: Option<exec::TopKHeap<'_>> = if use_topk {
            #[expect(
                clippy::unwrap_used,
                reason = "guard: use_topk proves order_by and finite take are present"
            )]
            let order_by = query.order_by.as_ref().unwrap();
            #[expect(
                clippy::unwrap_used,
                reason = "guard: use_topk proves finite take is present"
            )]
            let take = take_resolved.unwrap() as usize;
            Some(exec::TopKHeap::new_with_overlay(
                order_by,
                interner,
                ctx.interner_overlay_reverse(),
                slot_keys.as_ref().ok_or_else(|| {
                    shamir_storage::error::DbError::Validation(
                        "top-K output slot keys are unavailable".to_string(),
                    )
                })?,
                skip_resolved as usize,
                take,
                keep_ids,
            ))
        } else {
            None
        };
        // Aggregates accumulate during the scan.
        let mut aggregate = if has_group_by || has_agg {
            Some(AggregateScan::new(
                &query.select,
                query.group_by.as_ref(),
                interner,
                ctx,
            )?)
        } else {
            None
        };
        // Rows taken in scan order: `skip + limit + 1` of them answer a page.
        let enough = page_bound(query);
        let topk_proj = if use_topk {
            Some(exec::SelectProjection::new_with_context(
                &query.select,
                interner,
                ctx.scalars.clone(),
                Some(ctx),
            )?)
        } else {
            None
        };
        let stored_order = stored_order_items(query);
        let mut topk_total: u64 = 0;
        // Declared up here (not after the loop, as pre-F-53a) so the inline
        // top-K projection can report corrupt rows during the scan.
        let mut corrupt: Vec<shamir_engine_query::query::read::CorruptRecordRef> = Vec::new();

        while enough.is_none_or(|enough| matched.len() < enough) {
            let Some(batch_result) = stream.next().await else {
                break;
            };
            let batch = batch_result?;
            records_scanned += batch.len() as u64;
            if let Some(meter) = ctx.row_byte_meter {
                meter.viewed(batch.len() as u64);
            }
            tokio::task::yield_now().await;

            let mut rows: Vec<(RecordId, Bytes)> = Vec::new();
            for (key, bytes) in batch {
                // A key that is not a record id is skipped, as a scan does.
                let Ok(id) = <[u8; 16]>::try_from(key.as_ref()).map(RecordId) else {
                    continue;
                };
                if after == Some(id) {
                    continue;
                }
                if enough.is_some_and(|enough| matched.len() >= enough) {
                    break;
                }
                if !readable_row(&bytes) {
                    corrupt.push(shamir_engine_query::query::read::CorruptRecordRef {
                        table: self.name().to_string(),
                        id,
                    });
                    continue;
                }
                // Apply the WHERE filter to the AS-OF value (NOT the current
                // value). This ensures `AsOf` semantics: the filter evaluates
                // the world as it was at `version`.
                // S4: filter via RecordView lens (bare-scalar fallback to
                // InnerValue for non-map records).
                let passes = match filter_cb.as_ref() {
                    Some(cb) => match shamir_types::record_view::RecordView::new(&bytes) {
                        Ok(view) => cb.matches(&view, ctx),
                        Err(_) => match InnerValue::from_bytes(bytes.as_ref()) {
                            Ok(iv) => cb.matches(&iv, ctx),
                            Err(_) => false,
                        },
                    },
                    None => true,
                };
                if passes {
                    if let Some(heap) = topk_heap.as_mut() {
                        // F-53a (#874): inline bounded heap — project the AS-OF
                        // bytes straight into the heap (RecordView, with the
                        // bare-scalar InnerValue fallback). `topk_total` is the
                        // independent `count_total` counter.
                        topk_total += 1;
                        #[expect(
                            clippy::unwrap_used,
                            reason = "guard: use_topk initializes the projection before scanning"
                        )]
                        let projection = topk_proj.as_ref().unwrap();
                        let qv = match shamir_types::record_view::RecordView::new(&bytes) {
                            Ok(view) => projection.project_value(&view, interner)?,
                            Err(_) => {
                                let value = InnerValue::from_bytes(bytes.as_ref())
                                    .map_err(|e| DbError::Codec(e.to_string()))?;
                                projection.project_value(&value, interner)?
                            }
                        };
                        let meter = ctx
                            .row_byte_meter
                            .filter(|meter| meter.byte_policy_enabled());
                        if let Some(meter) = meter {
                            meter.charge(ValueBytes::row_bytes(&qv))?;
                        }
                        let stored =
                            stored_order.map(|items| stored_order_keys_from_bytes(&bytes, items));
                        // Only what the heap holds stays charged.
                        let dropped = heap.push_stored(qv, Some(id), stored);
                        if let (Some(meter), Some(dropped)) = (meter, dropped) {
                            meter.release(ValueBytes::row_bytes(&dropped));
                        }
                    } else if aggregate.is_some() {
                        rows.push((id, bytes));
                    } else {
                        matched.push((id, bytes));
                    }
                }
            }
            if let Some(aggregate) = aggregate.as_mut() {
                aggregate.push(&rows)?;
            }
        }

        // F-53a (#874): inline bounded-heap short-circuit. When the query has
        // ORDER BY + finite LIMIT (no distinct/group_by/agg), the heap already
        // applied ORDER BY + skip/take during the scan — drain, sort, and
        // return. No full `matched` Vec was accumulated for this path, so the
        // `try_project_page_only_bytes` / `apply_select_value_bytes` /
        // `apply_order_by_qv` / `apply_pagination` tail below is skipped
        // entirely.
        if let Some(heap) = topk_heap {
            let (qvs, ids) = heap.into_sorted();
            let pagination =
                exec::topk_pagination(&query.pagination, query.count_total, topk_total);
            let records_returned = qvs.len() as u64;
            let ids: &[RecordId] = if keep_ids { &ids } else { &[] };
            let records: Vec<QueryRecord> = crate::read::numeric_row::records_from_qvs(
                qvs,
                contract,
                &query.select,
                query.group_by.as_ref(),
                ids,
                interner,
                ctx,
            )?;
            if let Some(meter) = ctx
                .row_byte_meter
                .filter(|meter| meter.byte_policy_enabled())
            {
                meter.credit_survivors(&records);
            }
            return Ok(QueryResult::with_stats(
                records,
                QueryStats {
                    index_used: Some("temporal_asof".to_string()),
                    records_scanned,
                    records_returned,
                    execution_time_us: start.elapsed().as_micros() as u64,
                },
            )
            .with_pagination(pagination)
            .with_corrupt_records(corrupt));
        }

        // Pipeline tail — same helpers as the collecting / index-scan paths.
        // S4: matched is now Bytes-typed; all three branches consume Bytes.
        // (has_group_by / has_agg / corrupt were declared above, before the
        // scan loop, so the inline top-K path could use them.)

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
                    index_used: Some("temporal_asof".to_string()),
                    records_scanned,
                    records_returned,
                    execution_time_us: start.elapsed().as_micros() as u64,
                },
            )
            .with_pagination(pagination)
            .with_corrupt_records(corrupt));
        }

        let result_qv = if let Some(aggregate) = aggregate {
            aggregate.finish_yielding().await?
        } else {
            apply_select_value_bytes(
                &matched,
                &query.select,
                interner,
                ctx,
                self.name(),
                &mut corrupt,
            )
            .await?
        };

        let (records_qv, row_ids, pagination) =
            finalize_qvs(result_qv, &matched, keep_ids, query, interner, ctx).await?;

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
        Ok(QueryResult::with_stats(
            records,
            QueryStats {
                index_used: Some("temporal_asof".to_string()),
                records_scanned,
                records_returned,
                execution_time_us: start.elapsed().as_micros() as u64,
            },
        )
        .with_pagination(pagination)
        .with_corrupt_records(corrupt))
    }

    /// T4-history: the per-record version timeline.
    ///
    /// Semantics: "the history of the LIVE rows that currently match".
    /// A deleted record contributes NO rows — its past versions are
    /// visible only through `AsOf` reads.
    /// The matched record ids are resolved with the EXISTING
    /// current-state filter path (a streaming scan + the compiled
    /// `where` callback — the same machinery `read_collecting` uses,
    /// but we keep only the ids). For each matched id we ask the
    /// table's `MvccStore` for its full version timeline
    /// (`MvccStore::history_of`), then apply the `History`
    /// range / order / limit.
    ///
    /// Each output row is the projected fields (via `apply_select` on
    /// the single `(id, decoded_version_value)` pair) PLUS `_version`
    /// (u64) and `_ts` (millis or null).
    ///
    /// Requires an MvccStore; a non-MVCC table returns a clear error.
    /// No versioned indexes are consulted (History is orthogonal to
    /// them). `Latest`/`AsOf` are NOT handled here — `read()` routes
    /// them before reaching this method.
    #[allow(clippy::too_many_lines)] // one cohesive read strategy
    pub(crate) async fn read_history(
        &self,
        query: &ReadQuery,
        ctx: &FilterContext<'_>,
        interner: &Interner,
        contract: RowContract,
        start: Instant,
    ) -> DbResult<QueryResult> {
        let mvcc = self.mvcc_store_ref().ok_or_else(|| {
            shamir_storage::error::DbError::Validation(
                "History temporal read requires an MVCC-backed table".to_string(),
            )
        })?;

        // ── 1. Resolve matched record ids (reuse the current-state
        //     filter path). We stream every record, apply the compiled
        //     `where` callback, and keep only the RecordIds of the
        //     records that match RIGHT NOW. Deleted records are not
        //     matched by this scan, so `history()` covers live rows
        //     only; a deleted record's past versions are visible only
        //     through `AsOf` reads.
        let filter_cb: Option<FilterNode> =
            self.compile_row_filter_opt(query.r#where.as_ref()).await?;

        let stream = self.list_stream(FULL_SCAN_BATCH);
        futures::pin_mut!(stream);
        let mut matched_ids: Vec<RecordId> = Vec::new();
        let mut corrupt: Vec<shamir_engine_query::query::read::CorruptRecordRef> = Vec::new();
        while let Some(batch_result) = stream.next().await {
            let batch = batch_result?;
            if let Some(meter) = ctx.row_byte_meter {
                meter.viewed(batch.len() as u64);
            }
            tokio::task::yield_now().await;
            for (id, cow) in batch {
                let passes = match (&filter_cb, &cow) {
                    (Some(cb), RecordCow::Borrowed(b)) => {
                        match shamir_types::record_view::RecordView::new(b) {
                            Ok(view) => cb.matches(&view, ctx),
                            // A bare scalar, or a row the condition cannot read.
                            Err(_) => match InnerValue::from_bytes(b.as_ref()) {
                                Ok(value) => cb.matches(&value, ctx),
                                Err(_) => {
                                    corrupt.push(
                                        shamir_engine_query::query::read::CorruptRecordRef {
                                            table: self.name().to_string(),
                                            id,
                                        },
                                    );
                                    false
                                }
                            },
                        }
                    }
                    (Some(cb), RecordCow::Owned(record)) => cb.matches(record, ctx),
                    (None, _) => true,
                };
                if passes {
                    matched_ids.push(id);
                }
            }
        }

        // ── 2. For each matched id, pull its full timeline.
        let temporal = &query.temporal;
        let (from, to, limit, order) = match temporal {
            shamir_engine_query::query::read::Temporal::History {
                from,
                to,
                limit,
                order,
            } => (from.as_ref(), to.as_ref(), *limit, *order),
            // Unreachable: read() only routes History here.
            _ => unreachable!("read_history invoked for non-History temporal"),
        };

        // Collect every (id, version, ts, value) tuple across all
        // matched records, applying the from/to range filter inline.
        // `from`/`to` resolve `At::Version` directly against the
        // entry's version; `At::Timestamp(t)` filters by `ts_millis`
        // (entries with unknown ts are EXCLUDED from a ts-bounded
        // range — they can't be proven to lie inside it).
        #[inline]
        fn in_range(version: u64, ts: Option<u64>, from: Option<&At>, to: Option<&At>) -> bool {
            let ok_from = match from {
                None => true,
                Some(At::Version(v)) => version >= *v,
                Some(At::Timestamp(t)) => match ts {
                    Some(ts_val) => ts_val >= *t,
                    None => false,
                },
            };
            let ok_to = match to {
                None => true,
                Some(At::Version(v)) => version <= *v,
                Some(At::Timestamp(t)) => match ts {
                    Some(ts_val) => ts_val <= *t,
                    None => false,
                },
            };
            ok_from && ok_to
        }

        // Row shape: (record_id, version, ts, value_bytes).
        // CR-C3-adjacent (mirrors `read_as_of`'s `get_at_many` vectorization):
        // fetch every matched record's timeline via `history_of_many` instead
        // of one sequential `history_of` await per record.
        let mut rows: Vec<TimelineRow> = Vec::new();
        let timelines = history_of_many(mvcc, &matched_ids).await?;
        for (id, timeline) in matched_ids.iter().zip(timelines) {
            for entry in timeline {
                if in_range(entry.version, entry.ts_millis, from, to) {
                    rows.push((*id, entry.version, entry.ts_millis, entry.value));
                }
            }
        }

        // ── 3. Order by version (Asc default; Desc reverses).
        let mut rows = order_timeline(rows, order).await?;

        // ── 4. Limit is applied over the WHOLE flattened result
        //     (documented): `limit` rows total, not per record.
        if let Some(n) = limit {
            rows.truncate(n as usize);
        }
        // The query's own pagination then pages that timeline.
        let (rows, pagination) = exec::apply_pagination(rows, &query.pagination, query.count_total);

        // ── 5. Project each version's value bytes via the RecordView lens
        //     and attach `_version` and `_ts` (numeric rows only when the
        //     dictionary resolves the metadata spellings).
        let mut out_records: Vec<QueryRecord> = Vec::with_capacity(rows.len());
        let mut out_versions: Vec<u64> = Vec::with_capacity(rows.len());
        let numeric = contract.is_numeric();
        // Under the numeric contract the injected timeline metadata is keyed
        // by field id, so a spelling takes part only when the dictionary
        // resolves it (the read path never interns).
        let attach_version = !numeric || ctx.resolve_interner_id("_version").is_some();
        let attach_ts = !numeric || ctx.resolve_interner_id("_ts").is_some();
        for (id, version, ts, value_bytes) in rows {
            if !out_records.is_empty() && out_records.len().is_multiple_of(FULL_SCAN_BATCH) {
                tokio::task::yield_now().await;
            }
            // Project directly from the version's storage bytes via the
            // RecordView lens (no full InnerValue decode for the common
            // map-record case; bare-scalar history values fall back to a
            // transient InnerValue inside the helper). A corrupt entry
            // (engine-written bytes — should never fire) yields a Null row
            // (rather than being skipped) AND is now reported via
            // `corrupt_records` (F-30/#823).
            let mut projected = apply_select_value_bytes(
                &[(id, value_bytes)],
                &query.select,
                interner,
                ctx,
                self.name(),
                &mut corrupt,
            )
            .await?;
            // apply_select_value returns one QueryValue per input record.
            let row_qv = projected
                .pop()
                .unwrap_or(QueryValue::Map(shamir_types::types::common::new_map_wc(0)));
            // Attach the timeline metadata. If projection produced a
            // Map, insert directly; otherwise wrap so the metadata has
            // a home (numeric non-map rows stay Result rows).
            let final_qv = match row_qv {
                QueryValue::Map(mut map) => {
                    if attach_version {
                        map.insert("_version".to_string(), QueryValue::Int(version as i64));
                    }
                    if attach_ts {
                        map.insert(
                            "_ts".to_string(),
                            match ts {
                                Some(t) => QueryValue::Int(t as i64),
                                None => QueryValue::Null,
                            },
                        );
                    }
                    QueryValue::Map(map)
                }
                other => {
                    if numeric {
                        other
                    } else {
                        let mut map = shamir_types::types::common::new_map_wc(3);
                        map.insert("value".to_string(), other);
                        map.insert("_version".to_string(), QueryValue::Int(version as i64));
                        map.insert(
                            "_ts".to_string(),
                            match ts {
                                Some(t) => QueryValue::Int(t as i64),
                                None => QueryValue::Null,
                            },
                        );
                        QueryValue::Map(map)
                    }
                }
            };
            out_records.push(crate::read::numeric_row::numeric_history_row(
                final_qv,
                contract,
                &query.select,
                interner,
                ctx,
            )?);
            if query.with_version {
                out_versions.push(version);
            }
        }

        let records_returned = out_records.len() as u64;
        let result = QueryResult::with_stats(
            out_records,
            QueryStats {
                index_used: Some("temporal_history".to_string()),
                records_scanned: matched_ids.len() as u64,
                records_returned,
                execution_time_us: start.elapsed().as_micros() as u64,
            },
        )
        .with_pagination(pagination)
        .with_corrupt_records(corrupt);
        Ok(if query.with_version {
            result.with_versions(Some(out_versions))
        } else {
            result
        })
    }
}

/// One version of a row in a history read: id, version, time, stored bytes.
pub(crate) type TimelineRow = (RecordId, u64, Option<u64>, Bytes);

/// Order the rows of a history read by version, keeping the order of equal
/// ones. A long timeline is sorted on the blocking pool.
pub(crate) async fn order_timeline(
    mut rows: Vec<TimelineRow>,
    order: OrderDirection,
) -> DbResult<Vec<TimelineRow>> {
    let long = rows.len() > FULL_SCAN_BATCH;
    let sort = move || {
        match order {
            OrderDirection::Asc => rows.sort_by_key(|row| row.1),
            OrderDirection::Desc => rows.sort_by_key(|row| std::cmp::Reverse(row.1)),
        }
        rows
    };
    if !long {
        return Ok(sort());
    }
    tokio::task::spawn_blocking(sort)
        .await
        .map_err(|error| DbError::Internal(format!("history sort task failed: {error}")))
}

/// Bounded multi-key archive scans preserve input ordering and share scan errors.
async fn history_of_many(
    mvcc: &shamir_tx::MvccStore,
    ids: &[RecordId],
) -> DbResult<Vec<Vec<shamir_tx::VersionEntry>>> {
    let keys: Vec<&[u8]> = ids.iter().map(|id| id.as_bytes().as_slice()).collect();
    mvcc.history_of_many(&keys).await
}
