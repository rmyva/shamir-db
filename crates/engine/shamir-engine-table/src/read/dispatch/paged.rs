use std::sync::Arc;
use std::time::Instant;

use bytes::Bytes;
use futures::StreamExt;

use crate::support::storage::record_cow::RecordCow;
use crate::table_manager::TableManager;
use shamir_engine_query::query::filter::eval::FilterNode;
use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_engine_query::query::read::{
    exec, CorruptRecordRef, PaginationInfo, QueryRecord, QueryResult, QueryStats, ReadQuery,
};

use shamir_query_types::read::SelectItem;
use shamir_query_types::wire::codec::wire_decode;
use shamir_query_types::write::DVal;
use shamir_storage::error::{DbError, DbResult};
use shamir_types::core::interner::Interner;
use shamir_types::record_view::RecordView;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use crate::read::execution::dispatch::{
    collect_versions, is_select_all, is_select_simple, note_row_version, DynBatchStream,
};
use crate::read::numeric_row::{field_projection_row, typed_row, RowContract};

/// Build one numeric read row from stored bytes (§14): `Full` (tag 22) for
/// SELECT * on a map row, `Result` (tag 24) for a non-map row, slot-keyed
/// `Projection` (tag 23) for plain field items. A selected field absent on
/// the row leaves its slot absent — the row is never demoted to a name-keyed
/// fallback.
///
/// Projection items outside the plain-field subset (functions, expressions,
/// aggregates) are refused fail-closed: their resolved labels are not
/// registered field names and cannot be id-keyed, and the slot-keyed
/// projection API is not reachable from this crate yet.
#[allow(clippy::too_many_arguments)]
fn numeric_row_from_bytes(
    bytes: &[u8],
    id: RecordId,
    all: bool,
    items: &[SelectItem],
) -> DbResult<QueryRecord> {
    let value: DVal = wire_decode(bytes).map_err(|e| DbError::Codec(e.to_string()))?;
    if all {
        return typed_row(value, Some(id));
    }
    if !matches!(value, DVal::Map(_)) {
        return typed_row(value, Some(id));
    }
    field_projection_row(items, &value, id)?.ok_or_else(|| {
        DbError::Validation(
            "numeric row producer does not support function/expression/aggregate select \
             items yet"
                .to_owned(),
        )
    })
}

/// The page of a simple select over rows an index or a snapshot pass found,
/// built as a scan builds its rows. `matched` holds every match the page and
/// `count_total` need, in row order.
pub(in crate::read) fn numeric_page(
    query: &ReadQuery,
    matched: &[(RecordId, Bytes)],
    table: &str,
    corrupt: &mut Vec<CorruptRecordRef>,
) -> DbResult<(Vec<QueryRecord>, Option<PaginationInfo>)> {
    let total = matched.len();
    let (skip, take) = query.pagination.resolve();
    let start = usize::try_from(skip).map_or(total, |skip| skip.min(total));
    let end = take
        .and_then(|take| usize::try_from(take).ok())
        .map_or(total, |take| start.saturating_add(take).min(total));
    let all = is_select_all(&query.select);
    let mut records = Vec::with_capacity(end - start);
    for (id, bytes) in &matched[start..end] {
        if RecordView::new(bytes).is_err() && InnerValue::from_bytes(bytes.as_ref()).is_err() {
            corrupt.push(CorruptRecordRef {
                table: table.to_string(),
                id: *id,
            });
            continue;
        }
        records.push(numeric_row_from_bytes(
            bytes,
            *id,
            all,
            &query.select.items,
        )?);
    }
    // The metadata of `apply_pagination`, over positions instead of rows.
    let (_, pagination) =
        exec::apply_pagination(vec![(); total], &query.pagination, query.count_total);
    let pagination = match take {
        Some(_) if !query.pagination.is_none() => {
            pagination.map(|info| info.with_has_next(end < total))
        }
        _ => pagination,
    };
    Ok((records, pagination))
}

impl TableManager {
    /// Counting path: streams all records, counts total matched, but only
    /// keeps the requested page in memory. Memory ~ page_size (not total).
    ///
    /// Used when `count_total = true` but no ORDER BY / GROUP BY / DISTINCT /
    /// aggregates — i.e. the order is natural (insertion order) so we can
    /// paginate on-the-fly while still counting everything.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn read_counting(
        &self,
        query: &ReadQuery,
        interner: &Interner,
        filter_cb: Option<&FilterNode>,
        pre_filter: Option<Arc<FilterNode>>,
        ctx: &FilterContext<'_>,
        batch_size: usize,
        start: Instant,
        tx: Option<&shamir_tx::TxContext>,
        contract: RowContract,
    ) -> DbResult<QueryResult> {
        if query.pagination.keyset().is_some() {
            return Err(DbError::Validation(
                "Pagination::After (keyset pagination) is not supported on the counting read path"
                    .to_string(),
            ));
        }
        let (skip, take) = query.pagination.resolve();
        let skip = skip as usize;
        let limit = take.map(|t| t as usize);

        let proj = exec::SelectProjection::new_with_context(
            &query.select,
            interner,
            ctx.scalars.clone(),
            Some(ctx),
        )?;
        let count_is_all = is_select_all(&query.select);

        // When a tx context is present, use tx-aware list_stream_tx so SSI
        // read-set recording is fused into this single scan (see read_collecting).
        let mut stream: DynBatchStream<'_> = if tx.is_some() {
            Box::pin(self.list_stream_tx_after_predicate(tx, batch_size))
        } else if let Some(pf) = pre_filter {
            Box::pin(self.list_stream_filtered(batch_size, pf))
        } else {
            Box::pin(self.list_stream(batch_size))
        };

        let mut records_scanned: u64 = 0;
        let mut matched_total: u64 = 0;
        let mut result: Vec<shamir_engine_query::query::read::QueryRecord> = Vec::new();
        // FG-2: track which RecordId survived filter+pagination so we can
        // emit a parallel `versions` array when `with_version == true`.
        // Only populated when an MvccStore backs this table.
        let tracking_versions = ctx.row_versions.is_some();
        let mut version_ids: Vec<RecordId> = if tracking_versions {
            Vec::with_capacity(16)
        } else {
            Vec::new()
        };
        // F-10 (#800): rows that fail to decode are still skipped from the
        // result set (unchanged behaviour) but reported here instead of
        // silently vanishing.
        let mut corrupt: Vec<CorruptRecordRef> = Vec::new();

        while let Some(batch_result) = stream.next().await {
            let batch = batch_result?;
            records_scanned += batch.len() as u64;
            if let Some(meter) = ctx.row_byte_meter {
                meter.viewed(batch.len() as u64);
            }
            tokio::task::yield_now().await;

            for (id, cow) in &batch {
                // Inline helper: filter + project via the correct RecordRef impl.
                // The RecordView is built once and reused for both matches+project.
                // `$bytes` carries the raw stored bytes for the numeric row
                // contract (None under the local Direct contract).
                macro_rules! count_row {
                    ($rec:expr, $bytes:expr) => {{
                        let passes = match filter_cb {
                            Some(cb) => cb.matches($rec, ctx),
                            None => true,
                        };
                        if !passes {
                            continue;
                        }
                        let idx = matched_total as usize;
                        matched_total += 1;
                        if idx >= skip {
                            if let Some(lim) = limit {
                                if idx < skip + lim {
                                    let row = make_count_row!($rec, $bytes);
                                    if let Some(meter) = ctx
                                        .row_byte_meter
                                        .filter(|meter| meter.byte_policy_enabled())
                                    {
                                        meter.charge_record(&row)?;
                                    }
                                    if tracking_versions {
                                        note_row_version(ctx, *id, cow);
                                        version_ids.push(*id);
                                    }
                                    result.push(row);
                                }
                            } else {
                                let row = make_count_row!($rec, $bytes);
                                if let Some(meter) = ctx
                                    .row_byte_meter
                                    .filter(|meter| meter.byte_policy_enabled())
                                {
                                    meter.charge_record(&row)?;
                                }
                                if tracking_versions {
                                    note_row_version(ctx, *id, cow);
                                    version_ids.push(*id);
                                }
                                result.push(row);
                            }
                        }
                    }};
                }
                // Numeric contract: decode the stored bytes into the typed
                // field-id row. Local Direct contract: name-keyed projection.
                macro_rules! make_count_row {
                    ($rec:expr, $bytes:expr) => {{
                        if contract.is_numeric() {
                            numeric_row_from_bytes(
                                $bytes.expect("numeric contract supplies stored bytes"),
                                *id,
                                count_is_all,
                                &query.select.items,
                            )?
                        } else {
                            QueryRecord::Direct(proj.project_value_with_producer(
                                $rec,
                                interner,
                                ctx.producer_interner,
                            )?)
                        }
                    }};
                }

                match cow {
                    RecordCow::Borrowed(b) => {
                        let view = match shamir_types::record_view::RecordView::new(b) {
                            Ok(v) => v,
                            Err(_) => {
                                // malformed row → skip, but report it.
                                corrupt.push(CorruptRecordRef {
                                    table: self.name().to_string(),
                                    id: *id,
                                });
                                continue;
                            }
                        };
                        count_row!(
                            &view,
                            if contract.is_numeric() {
                                Some(b.as_ref())
                            } else {
                                None
                            }
                        );
                    }
                    RecordCow::Owned(record) => {
                        let owned_bytes;
                        let bytes_opt = if contract.is_numeric() {
                            owned_bytes = record
                                .to_bytes()
                                .map_err(|e| DbError::Codec(e.to_string()))?;
                            Some(owned_bytes.as_ref())
                        } else {
                            None
                        };
                        count_row!(record, bytes_opt);
                    }
                }
            }
        }

        let elapsed = start.elapsed();
        let records_returned = result.len() as u64;

        let pagination = Some(PaginationInfo::compute(
            &query.pagination,
            Some(matched_total),
        ));

        Ok(QueryResult::with_stats(
            result,
            QueryStats {
                index_used: None,
                records_scanned,
                records_returned,
                execution_time_us: elapsed.as_micros() as u64,
            },
        )
        .with_pagination(pagination)
        .with_versions(collect_versions(ctx, &version_ids).await?)
        .with_corrupt_records(corrupt))
    }

    /// Streaming path: SELECT + PAGINATION only (no ORDER BY, GROUP BY, DISTINCT,
    /// aggregates, count_total). Projects on-the-fly, fetches up to `limit + 1`
    /// to determine `has_next` accurately, then stops. Memory ~ page_size.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn read_streaming(
        &self,
        query: &ReadQuery,
        interner: &Interner,
        filter_cb: Option<&FilterNode>,
        pre_filter: Option<Arc<FilterNode>>,
        ctx: &FilterContext<'_>,
        batch_size: usize,
        start: Instant,
        tx: Option<&shamir_tx::TxContext>,
        contract: RowContract,
    ) -> DbResult<QueryResult> {
        if query.pagination.keyset().is_some() {
            return Err(DbError::Validation(
                "Pagination::After (keyset pagination) is not supported on the streaming read path"
                    .to_string(),
            ));
        }
        let (skip, take) = query.pagination.resolve();
        let skip = skip as usize;
        let limit = take.map(|t| t as usize);

        // S-read: determine whether to emit typed numeric rows.
        //
        // Conditions for the numeric path:
        //   1. The caller requested the wire producer contract.
        //   2. The query is "simple": no GROUP BY, no aggregates, no
        //      computed/Function items. ORDER BY / DISTINCT / count_total
        //      go through read_collecting/read_counting and are not eligible.
        //   3. Projection is SELECT * (tag 22 Full/Result row) or a plain
        //      field projection (slot-keyed tag 23 row; nested paths are
        //      navigated in the decoded document).
        //
        // Otherwise the local Direct row contract applies.
        let use_numeric =
            contract.is_numeric() && is_select_simple(&query.select, query.group_by.as_ref());

        // Whether the simple select is SELECT * or a projection.
        let id_is_all = use_numeric && is_select_all(&query.select);

        let proj = exec::SelectProjection::new_with_context(
            &query.select,
            interner,
            ctx.scalars.clone(),
            Some(ctx),
        )?;

        // When a tx context is present, use tx-aware list_stream_tx so SSI
        // read-set recording is fused into this single scan (see read_collecting).
        let mut stream: DynBatchStream<'_> = if tx.is_some() {
            Box::pin(self.list_stream_tx_after_predicate(tx, batch_size))
        } else if let Some(pf) = pre_filter {
            Box::pin(self.list_stream_filtered(batch_size, pf))
        } else {
            Box::pin(self.list_stream(batch_size))
        };

        let mut records_scanned: u64 = 0;
        let mut skipped: usize = 0;
        let mut result: Vec<QueryRecord> = Vec::new();
        let mut has_next = false;
        let mut done = false;
        // FG-2: track per-result RecordId for `with_version` reporting.
        let tracking_versions = ctx.row_versions.is_some();
        let mut version_ids: Vec<RecordId> = if tracking_versions {
            Vec::with_capacity(16)
        } else {
            Vec::new()
        };
        // F-10 (#800): rows that fail to decode are still skipped from the
        // result set (unchanged behaviour) but reported here instead of
        // silently vanishing.
        let mut corrupt: Vec<CorruptRecordRef> = Vec::new();

        while let Some(batch_result) = stream.next().await {
            if done {
                break;
            }
            let batch = batch_result?;
            records_scanned += batch.len() as u64;
            if let Some(meter) = ctx.row_byte_meter {
                meter.viewed(batch.len() as u64);
            }
            tokio::task::yield_now().await;

            for (id, cow) in &batch {
                // ── Numeric (field-id / slot-keyed) path (S-read) ─────────
                if use_numeric {
                    match cow {
                        RecordCow::Borrowed(b) => {
                            let view = match shamir_types::record_view::RecordView::new(b) {
                                Ok(v) => v,
                                Err(_) => {
                                    // malformed row → skip, but report it.
                                    corrupt.push(CorruptRecordRef {
                                        table: self.name().to_string(),
                                        id: *id,
                                    });
                                    continue;
                                }
                            };
                            let passes = match filter_cb {
                                Some(cb) => cb.matches(&view, ctx),
                                None => true,
                            };
                            if !passes {
                                continue;
                            }
                            if skipped < skip {
                                skipped += 1;
                                continue;
                            }
                            if let Some(lim) = limit {
                                if result.len() >= lim {
                                    has_next = true;
                                    done = true;
                                    break;
                                }
                            }
                            let record = numeric_row_from_bytes(
                                b.as_ref(),
                                *id,
                                id_is_all,
                                &query.select.items,
                            )?;
                            if let Some(meter) = ctx
                                .row_byte_meter
                                .filter(|meter| meter.byte_policy_enabled())
                            {
                                meter.charge_record(&record)?;
                            }
                            if tracking_versions {
                                note_row_version(ctx, *id, cow);
                                version_ids.push(*id);
                            }
                            result.push(record);
                        }
                        RecordCow::Owned(iv) => {
                            let passes = match filter_cb {
                                Some(cb) => cb.matches(iv, ctx),
                                None => true,
                            };
                            if !passes {
                                continue;
                            }
                            if skipped < skip {
                                skipped += 1;
                                continue;
                            }
                            if let Some(lim) = limit {
                                if result.len() >= lim {
                                    has_next = true;
                                    done = true;
                                    break;
                                }
                            }
                            // Owned: encode to bytes, then decode as stored.
                            let bytes = iv.to_bytes().map_err(|e| DbError::Codec(e.to_string()))?;
                            let record = numeric_row_from_bytes(
                                bytes.as_ref(),
                                *id,
                                id_is_all,
                                &query.select.items,
                            )?;
                            if let Some(meter) = ctx
                                .row_byte_meter
                                .filter(|meter| meter.byte_policy_enabled())
                            {
                                meter.charge_record(&record)?;
                            }
                            if tracking_versions {
                                note_row_version(ctx, *id, cow);
                                version_ids.push(*id);
                            }
                            result.push(record);
                        }
                    }
                    continue; // next record in this batch
                }

                // ── Local Direct row contract ──────────────────────────
                macro_rules! stream_row {
                    ($rec:expr) => {{
                        let passes = match filter_cb {
                            Some(cb) => cb.matches($rec, ctx),
                            None => true,
                        };
                        if !passes {
                            continue;
                        }
                        if skipped < skip {
                            skipped += 1;
                            continue;
                        }
                        if let Some(lim) = limit {
                            if result.len() >= lim {
                                has_next = true;
                                done = true;
                                break;
                            }
                        }
                        let row = QueryRecord::Direct(proj.project_value_with_producer(
                            $rec,
                            interner,
                            ctx.producer_interner,
                        )?);
                        if let Some(meter) = ctx
                            .row_byte_meter
                            .filter(|meter| meter.byte_policy_enabled())
                        {
                            meter.charge_record(&row)?;
                        }
                        if tracking_versions {
                            note_row_version(ctx, *id, cow);
                            version_ids.push(*id);
                        }
                        result.push(row);
                    }};
                }

                match cow {
                    RecordCow::Borrowed(b) => {
                        let view = match shamir_types::record_view::RecordView::new(b) {
                            Ok(v) => v,
                            Err(_) => {
                                // malformed row → skip, but report it.
                                corrupt.push(CorruptRecordRef {
                                    table: self.name().to_string(),
                                    id: *id,
                                });
                                continue;
                            }
                        };
                        stream_row!(&view);
                    }
                    RecordCow::Owned(record) => {
                        stream_row!(record);
                    }
                }
            }
        }

        let elapsed = start.elapsed();
        let records_returned = result.len() as u64;

        let pagination = if query.pagination.is_none() {
            None
        } else {
            Some(PaginationInfo::compute(&query.pagination, None).with_has_next(has_next))
        };

        Ok(QueryResult::with_stats(
            result,
            QueryStats {
                index_used: None,
                records_scanned,
                records_returned,
                execution_time_us: elapsed.as_micros() as u64,
            },
        )
        .with_pagination(pagination)
        .with_versions(collect_versions(ctx, &version_ids).await?)
        .with_corrupt_records(corrupt))
    }
}
