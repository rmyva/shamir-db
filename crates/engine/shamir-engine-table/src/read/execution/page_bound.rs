//! How many rows a page needs, and fetching no more than that.

use bytes::Bytes;
use shamir_engine_query::query::filter::eval::FilterNode;
use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_engine_query::query::read::{exec, CorruptRecordRef, ReadQuery};
use shamir_storage::error::DbResult;
use shamir_tunables::store_defaults::FULL_SCAN_BATCH;
use shamir_types::record_view::RecordView;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use crate::read::planning::read_index_scan::row_passes;
use crate::table_manager::TableManager;

/// Smallest number of rows asked from the store at once.
const MIN_CHUNK: usize = 32;

/// `skip + limit + 1` matching rows answer the query when they are taken in
/// the index's own order (the extra one tells whether there is a next page).
/// `None` when every row is needed.
pub(crate) fn page_bound(query: &ReadQuery) -> Option<usize> {
    if query.order_by.is_some()
        || query.group_by.is_some()
        || query.select.distinct
        || query.count_total
        || query.pagination.keyset().is_some()
        || exec::has_aggregates(&query.select)
    {
        return None;
    }
    let (skip, take) = query.pagination.resolve();
    let bound = skip.saturating_add(take?).saturating_add(1);
    usize::try_from(bound).ok()
}

/// Whether stored bytes decode. A row that does not takes no place on a page:
/// drop and report it before anything is counted or sliced.
pub(crate) fn readable_row(bytes: &[u8]) -> bool {
    RecordView::new(bytes).is_ok() || InnerValue::from_bytes(bytes).is_ok()
}

impl TableManager {
    /// Read the rows `ids` name, in order, and hand each to `visit`, which
    /// answers how many it has kept. Stops at `enough` kept rows. Returns the
    /// number of rows read.
    pub(crate) async fn visit_rows(
        &self,
        ids: &[RecordId],
        enough: Option<usize>,
        mut visit: impl FnMut(RecordId, Bytes) -> usize,
    ) -> DbResult<u64> {
        let mut read = 0;
        let mut kept = 0;
        let mut rest = ids;
        while !rest.is_empty() && enough.is_none_or(|enough| kept < enough) {
            let size = enough
                .map_or(rest.len(), |enough| (enough - kept).max(MIN_CHUNK))
                .min(FULL_SCAN_BATCH);
            let (chunk, tail) = rest.split_at(size.min(rest.len()));
            rest = tail;
            let rows = self.get_many_bytes(chunk).await?;
            tokio::task::yield_now().await;
            for (&id, row) in chunk.iter().zip(rows) {
                if enough.is_some_and(|enough| kept >= enough) {
                    break;
                }
                if let Some(bytes) = row {
                    read += 1;
                    kept = visit(id, bytes);
                }
            }
        }
        Ok(read)
    }

    /// Count the postings whose row still exists and passes the condition
    /// (#2616): a posting left behind by a delete between the lookups is a
    /// stale entry, not a match, and a posting whose row no longer decodes
    /// is corrupt, not a match: every counted row is validated before the
    /// condition, matching the plain index scan. Returns the number of live
    /// rows, the rows examined (rejects included) and the corrupt rows met.
    pub(crate) async fn count_live(
        &self,
        ids: &[RecordId],
        check: Option<&FilterNode>,
        ctx: &FilterContext<'_>,
    ) -> DbResult<(u64, u64, Vec<CorruptRecordRef>)> {
        let mut kept = 0usize;
        let mut corrupt: Vec<CorruptRecordRef> = Vec::new();
        let examined = self
            .visit_rows(ids, None, |id, bytes| {
                if !readable_row(&bytes) {
                    corrupt.push(CorruptRecordRef {
                        table: self.name().to_string(),
                        id,
                    });
                } else if row_passes(check, &bytes, ctx) {
                    kept += 1;
                }
                kept
            })
            .await?;
        // Every examined row counts against the read budget, rejects too.
        if let Some(meter) = ctx.row_byte_meter {
            meter.viewed(examined);
        }
        Ok((kept as u64, examined, corrupt))
    }
}
