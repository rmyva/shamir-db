use std::cmp::Ordering;
use std::sync::Arc;
use std::time::Instant;

use bytes::Bytes;

use futures::StreamExt;

use crate::table_manager::TableManager;
use shamir_engine_query::query::filter::eval::FilterNode;
use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_engine_query::query::read::{
    exec, CorruptRecordRef, PaginationInfo, QueryRecord, QueryResult, QueryStats, ReadQuery,
};

use shamir_storage::error::{DbError, DbResult};
use shamir_types::core::interner::Interner;
use shamir_types::core::sort_codec::{compare_keys, is_null};
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::{InnerValue, QueryValue};

use crate::read::dispatch::explain::apply_select_value_bytes;
use crate::read::execution::dispatch::{collect_versions, is_select_simple, DynBatchStream};
use crate::read::numeric_row::RowContract;
use crate::support::storage::record_cow::RecordCow;
use shamir_query_types::read::{FieldTarget, OrderByItem, OrderDirection};
use shamir_query_types::write::DVal;

use crate::read::planning::read_planner::{
    encode_dval_for_sort, encode_query_value_for_sort, nulls_come_first,
};

/// A keyset scan sorts above this many rows on the blocking pool.
const SORT_OFFLOAD_ROWS: usize = 4096;

fn descending(item: &OrderByItem) -> bool {
    item.direction == OrderDirection::Desc
}

/// ORDER BY comparison of two rows' encoded keys.
fn compare_keyset(left: &[Vec<u8>], right: &[Vec<u8>], items: &[OrderByItem]) -> Ordering {
    let directed = |cmp: Ordering, item: &OrderByItem| {
        if descending(item) {
            cmp.reverse()
        } else {
            cmp
        }
    };
    for ((a, b), item) in left.iter().zip(right).zip(items) {
        let cmp = if matches!(item.field, FieldTarget::RecordIdentity) {
            directed(a.cmp(b), item)
        } else {
            let nulls_end = if nulls_come_first(item) {
                Ordering::Less
            } else {
                Ordering::Greater
            };
            match (is_null(a), is_null(b)) {
                (true, true) => Ordering::Equal,
                (true, false) => nulls_end,
                (false, true) => nulls_end.reverse(),
                (false, false) => directed(compare_keys(a, b), item),
            }
        };
        if !cmp.is_eq() {
            return cmp;
        }
    }
    Ordering::Equal
}

/// Where a keyset scan reads its rows.
pub(in crate::read) enum KeysetSource<'a> {
    /// A transaction's own view.
    Tx(Option<&'a shamir_tx::TxContext>),
    /// Latest rows, answering for an index seek that cannot.
    Fallback(Option<&'a shamir_tx::TxContext>),
    /// The pinned snapshot, answering for an as-of index seek that cannot.
    AsOf(u64),
}

impl TableManager {
    #[allow(clippy::too_many_arguments)]
    pub(in crate::read) async fn read_scan(
        &self,
        query: &ReadQuery,
        ctx: &FilterContext<'_>,
        interner: &Interner,
        tx: Option<&shamir_tx::TxContext>,
        contract: RowContract,
        batch_size: usize,
        start: Instant,
    ) -> DbResult<QueryResult> {
        // Fall back to full scan
        let has_group_by = query.group_by.is_some();
        let has_agg = exec::has_aggregates(&query.select);
        let has_order = query.order_by.is_some();
        let has_distinct = query.select.distinct;

        let filter_cb: Option<Arc<FilterNode>> = self
            .compile_row_filter_opt(query.r#where.as_ref())
            .await?
            .map(Arc::new);

        let needs_full_collect = has_group_by || has_agg || has_order || has_distinct;

        if needs_full_collect {
            // S-read fallback: ORDER BY / GROUP BY / DISTINCT / aggregates
            // require in-memory collection and QueryValue-based post-processing.
            self.read_collecting(
                query,
                ctx,
                interner,
                filter_cb.as_deref(),
                filter_cb.as_ref().map(Arc::clone),
                batch_size,
                start,
                tx,
                contract,
            )
            .await
        } else if contract.is_numeric() && !is_select_simple(&query.select, query.group_by.as_ref())
        {
            // Numeric wire contract with Function/Expression select items:
            // `read_streaming`'s bytes-level numeric row builder refuses such
            // items and would silently demote the reply to name-keyed local
            // `Direct` rows. `read_collecting` projects through the
            // `SelectProjection` (funcs evaluated per record) and converts
            // via `records_from_qvs`, which emits the slot-keyed `Projection`
            // rows the numeric contract requires.
            self.read_collecting(
                query,
                ctx,
                interner,
                filter_cb.as_deref(),
                filter_cb.as_ref().map(Arc::clone),
                batch_size,
                start,
                tx,
                contract,
            )
            .await
        } else if query.count_total {
            self.read_counting(
                query,
                interner,
                filter_cb.as_deref(),
                filter_cb.as_ref().map(Arc::clone),
                ctx,
                batch_size,
                start,
                tx,
                contract,
            )
            .await
        } else {
            self.read_streaming(
                query,
                interner,
                filter_cb.as_deref(),
                filter_cb.as_ref().map(Arc::clone),
                ctx,
                batch_size,
                start,
                tx,
                contract,
            )
            .await
        }
    }

    /// Compare snapshot rows before projection: skip/take alone loses the cursor.
    /// Like collecting ORDER BY, results use Name encoding, rows without a
    /// value are nulls, and NULLS FIRST/LAST places them.
    pub(in crate::read) async fn read_keyset_scan(
        &self,
        query: &ReadQuery,
        ctx: &FilterContext<'_>,
        interner: &Interner,
        source: KeysetSource<'_>,
        contract: RowContract,
        start: Instant,
    ) -> DbResult<QueryResult> {
        let order = query.order_by.as_ref().ok_or_else(|| {
            DbError::Validation("keyset pagination requires ORDER BY".to_string())
        })?;
        let keyset = query.pagination.keyset();
        let key = keyset.map(|(key, _)| key);
        if key.is_some_and(|key| key.len() != order.items.len() || key.is_empty())
            || order.items.is_empty()
            || query.group_by.is_some()
            || exec::has_aggregates(&query.select)
            || query.select.distinct
        {
            return Err(DbError::Validation(
                "snapshot keyset requires matching ORDER BY keys and non-collapsing SELECT"
                    .to_string(),
            ));
        }
        if order
            .items
            .iter()
            .any(|item| matches!(item.field, FieldTarget::Output(_)))
        {
            return Err(DbError::Validation(
                "snapshot keyset cannot ORDER BY a selected output".to_string(),
            ));
        }
        let seek: Vec<Vec<u8>> = key
            .into_iter()
            .flatten()
            .zip(&order.items)
            .map(|(value, item)| {
                if matches!(
                    item.field,
                    shamir_query_types::read::FieldTarget::RecordIdentity
                ) {
                    let id = match value {
                        DVal::String(value) => value.parse::<RecordId>().ok(),
                        DVal::Binary(value) => RecordId::try_from_bytes(value),
                        _ => None,
                    }
                    .ok_or_else(|| {
                        DbError::Validation("_id keyset cursor must be a valid RecordId".into())
                    })?;
                    return Ok(id.as_bytes().to_vec());
                }
                encode_dval_for_sort(value).ok_or_else(|| {
                    DbError::Validation("keyset values must be indexable scalars".to_string())
                })
            })
            .collect::<DbResult<_>>()?;
        // Record-source paths only: output-slot targets have no record path
        // (row skipped), preserving prior behaviour for unresolvable ORDER BY
        // fields.
        let paths: Vec<Option<Vec<u64>>> = order
            .items
            .iter()
            .map(|item| match &item.field {
                shamir_query_types::read::FieldTarget::Source(p) => {
                    Some(p.segments().iter().map(|id| id.get()).collect())
                }
                _ => None,
            })
            .collect();
        let compare =
            |left: &[Vec<u8>], right: &[Vec<u8>]| compare_keyset(left, right, &order.items);
        let (tx, as_of, seek_rows) = match source {
            KeysetSource::Tx(tx) => (tx, None, false),
            KeysetSource::Fallback(tx) => (tx, None, true),
            KeysetSource::AsOf(version) => (None, Some(version), true),
        };
        // Ties go by record id in the last ORDER BY item's direction.
        let ids_descend = order.items.last().is_some_and(descending);
        let compare_ids = move |a: &RecordId, b: &RecordId| {
            if ids_descend {
                b.cmp(a)
            } else {
                a.cmp(b)
            }
        };
        let filter = self.compile_row_filter_opt(query.r#where.as_ref()).await?;
        let mut rows: Vec<(Vec<Vec<u8>>, RecordId, Bytes)> = Vec::new();
        let meter = ctx
            .row_byte_meter
            .filter(|meter| meter.byte_policy_enabled());
        let mut scanned = 0;
        // Rows `count_total` counts: every match, on either side of the key.
        let mut total: u64 = 0;
        let mut corrupt = Vec::new();
        let batch_size = shamir_tunables::store_defaults::FULL_SCAN_BATCH;
        let mut stream: DynBatchStream<'_> = match as_of {
            // Keys deleted after the pin are still rows of the snapshot.
            Some(_) => Box::pin(self.list_stream_with_tombstones(batch_size)),
            None => Box::pin(self.list_stream_tx_after_predicate(tx, batch_size)),
        };
        while let Some(batch) = stream.next().await {
            let mut batch = batch?;
            if let Some(version) = as_of {
                let mvcc = self.mvcc_store_ref().ok_or_else(|| {
                    DbError::Validation("an as-of read needs an MVCC table".to_string())
                })?;
                let ids: Vec<Bytes> = batch.iter().map(|(id, _)| id.to_bytes()).collect();
                let values = mvcc.get_at_many(&ids, version).await?;
                batch = batch
                    .into_iter()
                    .zip(values)
                    .filter_map(|((id, _), value)| Some((id, RecordCow::Borrowed(value?))))
                    .collect();
            }
            scanned += batch.len() as u64;
            if let Some(meter) = ctx.row_byte_meter {
                meter.viewed(batch.len() as u64);
            }
            tokio::task::yield_now().await;
            'rows: for (id, cow) in batch {
                // Keep the stored bytes as-is: re-encoding InnerValue would
                // serialize an unsigned Big value back as a decimal string.
                let (record, raw) = match cow {
                    RecordCow::Borrowed(bytes) => match InnerValue::from_bytes(bytes.as_ref()) {
                        Ok(record) => (record, bytes),
                        Err(_) => {
                            corrupt.push(CorruptRecordRef {
                                table: self.name().to_string(),
                                id,
                            });
                            continue;
                        }
                    },
                    RecordCow::Owned(record) => {
                        let bytes = record
                            .to_bytes()
                            .map_err(|e| DbError::Codec(format!("Failed to encode record: {e}")))?;
                        (record, bytes)
                    }
                };
                if filter.as_ref().is_some_and(|f| !f.matches(&record, ctx)) {
                    continue;
                }
                let mut values = Vec::with_capacity(paths.len());
                for (path, item) in paths.iter().zip(&order.items) {
                    if matches!(
                        item.field,
                        shamir_query_types::read::FieldTarget::RecordIdentity
                    ) {
                        // RecordId's total order is its raw 16-byte order, not
                        // the lexicographic order of its Base58 display string.
                        values.push(id.as_bytes().to_vec());
                        continue;
                    }
                    let Some(path) = path.as_ref() else {
                        continue 'rows;
                    };
                    let value =
                        shamir_engine_query::query::filter::eval::resolve_field(&record, path)
                            .unwrap_or(InnerValue::Null);
                    // Match sorted-index extract_and_encode exactly: only
                    // these stored scalar types have postings. In particular,
                    // do not convert maps/sets through the interner first.
                    let value = match value {
                        InnerValue::Null => QueryValue::Null,
                        InnerValue::Bool(value) => QueryValue::Bool(value),
                        InnerValue::Int(value) => QueryValue::Int(value),
                        InnerValue::F64(value) => QueryValue::F64(value),
                        InnerValue::Big(value) => QueryValue::Big(value.clone()),
                        InnerValue::Str(value) => QueryValue::Str(value),
                        InnerValue::Bin(value) => QueryValue::Bin(value),
                        _ => continue 'rows,
                    };
                    let Some(encoded) = encode_query_value_for_sort(&value) else {
                        // Non-indexable values also have no sorted-index posting.
                        continue 'rows;
                    };
                    values.push(encoded);
                }
                total += 1;
                let cmp = compare(&values, &seek);
                if keyset.is_none()
                    || cmp.is_gt()
                    || (cmp.is_eq()
                        && query
                            .pagination
                            .after_id()
                            .is_some_and(|after| compare_ids(&id, after).is_gt()))
                {
                    if let Some(meter) = meter {
                        meter.charge(held_bytes(&values, &raw))?;
                    }
                    if let Some(versions) = ctx.row_versions {
                        versions.met(id, &raw);
                    }
                    rows.push((values, id, raw));
                }
            }
        }
        let items = order.items.clone();
        let many = rows.len() > SORT_OFFLOAD_ROWS;
        let sort = move || {
            rows.sort_unstable_by(|(a, aid, _), (b, bid, _)| {
                compare_keyset(a, b, &items).then_with(|| compare_ids(aid, bid))
            });
            rows
        };
        // A large sort must not hold a runtime worker.
        let rows = if many {
            tokio::task::spawn_blocking(sort)
                .await
                .map_err(|error| DbError::Internal(format!("sort task failed: {error}")))?
        } else {
            sort()
        };
        let remaining = rows.len() as u64;
        // The page's rows are accounted with the result; give their charge back.
        let page_charge: u64 = meter.map_or(0, |_| {
            let (skip, take) = query.pagination.resolve();
            rows.iter()
                .skip(usize::try_from(skip).unwrap_or(usize::MAX))
                .take(take.map_or(usize::MAX, |t| usize::try_from(t).unwrap_or(usize::MAX)))
                .map(|(values, _, raw)| held_bytes(values, raw))
                .sum()
        });
        let matched: Vec<_> = rows.into_iter().map(|(_, id, bytes)| (id, bytes)).collect();
        let (page, pagination) =
            exec::apply_pagination(matched, &query.pagination, query.count_total);
        let values = apply_select_value_bytes(
            &page,
            &query.select,
            interner,
            ctx,
            self.name(),
            &mut corrupt,
        )
        .await?;
        let ids: Vec<_> = page.iter().map(|(id, _)| *id).collect();
        // SELECT identity is a read row, not a write-result row: carry the
        // projected fields as an id-keyed `DVal` map with the record id kept
        // in the row carrier (never `Inserted`).
        let records: Vec<QueryRecord> = match contract {
            // The index seek's local rows: fields with the record id.
            RowContract::LocalDirect if seek_rows => ids
                .iter()
                .zip(values)
                .map(|(id, fields)| {
                    QueryRecord::Inserted(shamir_query_types::write::InsertedRecord {
                        id: Some(*id),
                        fields,
                    })
                })
                .collect(),
            _ => crate::read::numeric_row::records_from_qvs(
                values,
                contract,
                &query.select,
                None,
                &ids,
                interner,
                ctx,
            )?,
        };
        let pagination = if query.count_total && keyset.is_some() {
            let take = query.pagination.resolve().1;
            let info = PaginationInfo::compute(&query.pagination, Some(total));
            Some(info.with_has_next(take.is_some_and(|take| take < remaining)))
        } else if seek_rows {
            exec::fast_path_pagination(&query.pagination)
        } else {
            pagination
        };
        if let Some(meter) = meter {
            meter.release(page_charge);
        }
        let returned = records.len() as u64;
        Ok(QueryResult::with_stats(
            records,
            QueryStats {
                index_used: None,
                records_scanned: scanned,
                records_returned: returned,
                execution_time_us: start.elapsed().as_micros() as u64,
            },
        )
        .with_pagination(pagination)
        // An as-of read reports none.
        .with_versions(collect_versions(ctx, &ids).await?)
        .with_corrupt_records(corrupt))
    }
}

/// Bytes a keyset scan holds for one row: its sort keys and stored value.
fn held_bytes(keys: &[Vec<u8>], raw: &Bytes) -> u64 {
    keys.iter().map(|key| key.len() as u64).sum::<u64>() + raw.len() as u64
}
