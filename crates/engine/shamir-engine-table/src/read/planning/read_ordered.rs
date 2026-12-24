//! Pages read from a sorted index in ORDER BY order: the LIMIT fast path and
//! the keyset seek. Each answers `None` where the index cannot give the rows a
//! scan would.

use std::time::Instant;

use bytes::Bytes;

use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_engine_query::query::read::order::PREALLOC_CAP;
use shamir_engine_query::query::read::{exec, QueryRecord, QueryResult, QueryStats, ReadQuery};
use shamir_query_types::read::OrderDirection;
use shamir_storage::error::{DbError, DbResult};
use shamir_types::core::interner::Interner;
use shamir_types::core::sort_codec;
use shamir_types::types::record_id::RecordId;

use super::read_planner::nulls_come_first;
use crate::read::dispatch::explain::apply_select_value_bytes;
use crate::read::execution::dispatch::collect_versions;
use crate::read::numeric_row::RowContract;
use crate::table_manager::TableManager;

impl TableManager {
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
        direction: OrderDirection,
        contract: RowContract,
        start: Instant,
    ) -> DbResult<Option<QueryResult>> {
        let want = skip.checked_add(take).ok_or_else(|| {
            shamir_storage::error::DbError::Validation("LIMIT + OFFSET overflow".to_string())
        })?;
        if want > 1_000_000 {
            return Err(DbError::Validation(
                "pagination window exceeds 1000000".into(),
            ));
        }

        let forward = matches!(direction, OrderDirection::Asc);
        let label = if forward {
            format!("sorted_idx_{index_name}_first_k")
        } else {
            format!("sorted_idx_{index_name}_last_k")
        };
        // A scan keeps bytes in insertion order, not the index's byte order.
        if self.sorted_indexes().holds_bytes(index_name).await? {
            return Ok(None);
        }
        // The index has no nulls to give: rows without a value come first
        // under NULLS FIRST, and after the last value otherwise.
        let nulls_first = query
            .order_by
            .as_ref()
            .and_then(|order| order.items.first())
            .is_some_and(nulls_come_first);
        if nulls_first && !self.prove_sorted_index_rows(index_name).await? {
            return Ok(None);
        }
        let walk = || {
            self.sorted_indexes()
                .lookup_page_in_scan_order(index_name, None, None, None, want, forward)
        };
        let (mut ids, _cursor) = walk().await?;
        if !nulls_first && ids.len() < want && !self.sorted_indexes().holds_every_row(index_name) {
            if !self.prove_sorted_index_rows(index_name).await? {
                return Ok(None);
            }
            // The first walk may predate what the count saw.
            ids = walk().await?.0;
        }
        if (nulls_first || ids.len() < want) && !self.sorted_indexes().holds_every_row(index_name) {
            return Ok(None);
        }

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
        )
        .await?;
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

        Ok(Some(QueryResult {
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
        }))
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
        direction: OrderDirection,
        contract: RowContract,
        start: Instant,
    ) -> DbResult<Option<QueryResult>> {
        // A null key has its place by NULLS FIRST/LAST, not by the index.
        if sort_codec::is_null(encoded_key) || self.sorted_indexes().holds_bytes(index_name).await?
        {
            return Ok(None);
        }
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
        let nulls_first = query
            .order_by
            .as_ref()
            .and_then(|order| order.items.first())
            .is_some_and(nulls_come_first);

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
                // Under NULLS FIRST the nulls are behind any value; otherwise a
                // short page may be followed by rows the index does not give.
                _ if matched.len() < limit
                    && !nulls_first
                    && !self.sorted_indexes().holds_every_row(index_name) =>
                {
                    if !self.prove_sorted_index_rows(index_name).await? {
                        return Ok(None);
                    }
                    // Walk again: the first walk may predate what the count saw.
                    matched.clear();
                    after_key = None;
                }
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
        )
        .await?;

        let records_scanned = matched.len() as u64;
        // Row accounting is single-point at the get_many_bytes fetch above;
        // do not also count matched here (same rows, would double-count).
        let records_returned = result_qv.len() as u64;
        let ids: Vec<RecordId> = matched.iter().map(|(id, _)| *id).collect();

        let result: Vec<QueryRecord> = match contract {
            // Local keyset rows keep the historical `InsertedRecord` shape
            // (name-keyed fields + the record id in the carrier): the `_id`
            // tie-breaker channel (#537) is what keyset pagination relies on.
            RowContract::LocalDirect => matched
                .iter()
                .map(|(id, _)| *id)
                .zip(result_qv)
                .map(|(id, fields)| {
                    QueryRecord::Inserted(shamir_query_types::write::InsertedRecord {
                        id: Some(id),
                        fields,
                    })
                })
                .collect(),
            // Numeric rows are the typed field-id / slot-keyed read rows with
            // the record id in the carrier.
            RowContract::Numeric(_) => crate::read::numeric_row::records_from_qvs(
                result_qv,
                contract,
                &query.select,
                query.group_by.as_ref(),
                &ids,
                interner,
                ctx,
            )?,
        };

        Ok(Some(
            QueryResult::with_stats(
                result,
                QueryStats {
                    index_used: Some(format!("sorted_idx_{index_name}_keyset")),
                    records_scanned,
                    records_returned,
                    execution_time_us: start.elapsed().as_micros() as u64,
                },
            )
            .with_pagination(exec::fast_path_pagination(&query.pagination))
            .with_versions(collect_versions(
                query.with_version,
                self.mvcc_store_ref(),
                &ids,
            ))
            .with_corrupt_records(corrupt),
        ))
    }
}
