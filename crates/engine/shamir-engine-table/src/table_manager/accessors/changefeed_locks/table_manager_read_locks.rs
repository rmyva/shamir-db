//! The rows a pessimistic read locks before it reads them.

use bytes::Bytes;
use futures::StreamExt;
use shamir_engine_query::query::filter::eval::FilterNode;
use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_engine_query::query::read::{ReadQuery, Temporal};
use shamir_storage::error::DbResult;
use shamir_storage::types::RecordKey;
use shamir_tx::TxContext;
use shamir_types::record_view::RecordView;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use crate::read::execution::page_bound::page_bound;
use crate::read::vector::filtered_vector::snapshot_vector_query;
use crate::record_cow::RecordCow;
#[cfg(test)]
use crate::support::test_seams::read_lock_pause::pause_before_lock;
use crate::table_manager::TableManager;

const LOCK_BATCH: usize = 1000;

fn row_matches(filter: Option<&FilterNode>, bytes: &Bytes, ctx: &FilterContext<'_>) -> bool {
    let Some(filter) = filter else { return true };
    match RecordView::new(bytes) {
        Ok(view) => filter.matches(&view, ctx),
        Err(_) => {
            InnerValue::from_bytes(bytes.as_ref()).is_ok_and(|value| filter.matches(&value, ctx))
        }
    }
}

/// The locks taken so far against the rows the page needs.
struct PageLocks<'a, 'c> {
    filter: Option<FilterNode>,
    ctx: &'a FilterContext<'c>,
    /// `skip + limit + 1` of the query; `None` when it takes every match.
    enough: Option<usize>,
    matched: usize,
}

impl PageLocks<'_, '_> {
    fn full(&self) -> bool {
        self.enough.is_some_and(|enough| self.matched >= enough)
    }
}

impl TableManager {
    /// Level-3: acquire a `Shared` lock on the rows `query` is about to read —
    /// the matches of its WHERE, found through an index where one answers, and
    /// no further than its page. Pessimistic only.
    pub(in crate::table_manager) async fn lock_selected_reads(
        &self,
        query: &ReadQuery,
        ctx: &FilterContext<'_>,
        tx: &TxContext,
    ) -> DbResult<()> {
        let filter = query.r#where.as_ref();
        if filter.is_some_and(|filter| snapshot_vector_query(filter).is_some()) {
            return Ok(()); // locked by the read
        }
        // The page is the first matches in the order rows are locked here only
        // when no other index family answers the condition, no staged row of
        // this transaction moves the page, and the read is of the latest rows.
        let pageable = matches!(query.temporal, Temporal::Latest)
            && (filter.is_none() || self.index2_registry().is_empty())
            && !tx.write_set.contains_key(&self.table_token());
        let mut locks = PageLocks {
            filter: self.compile_row_filter_opt(filter).await?,
            ctx,
            enough: page_bound(query).filter(|_| pageable),
            matched: 0,
        };

        let candidates = match filter {
            Some(filter) => {
                let interner = self.interner().get().await?;
                self.index_candidates(filter, interner).await?
            }
            None => None,
        };
        if let Some(ids) = candidates {
            for chunk in ids.chunks(LOCK_BATCH) {
                if locks.full() {
                    break;
                }
                // Only rows that match are locked; each is checked again.
                let rows = self.get_many_bytes(chunk).await?;
                for (&id, row) in chunk.iter().zip(rows) {
                    if locks.full() {
                        break;
                    }
                    if row.is_some_and(|bytes| row_matches(locks.filter.as_ref(), &bytes, ctx)) {
                        self.lock_read_row(id, &mut locks, tx).await?;
                    }
                }
            }
            return Ok(());
        }

        let stream = self.list_stream(LOCK_BATCH);
        futures::pin_mut!(stream);
        while !locks.full() {
            let Some(batch) = stream.next().await else {
                break;
            };
            for (id, row) in batch? {
                if locks.full() {
                    break;
                }
                let matches = match row {
                    RecordCow::Borrowed(bytes) => {
                        row_matches(locks.filter.as_ref(), &bytes, locks.ctx)
                    }
                    RecordCow::Owned(value) => locks
                        .filter
                        .as_ref()
                        .is_none_or(|filter| filter.matches(&value, locks.ctx)),
                };
                if matches {
                    self.lock_read_row(id, &mut locks, tx).await?;
                }
            }
        }
        Ok(())
    }

    /// Lock one row. A page counts it only if it still matches now that no
    /// writer can change it.
    async fn lock_read_row(
        &self,
        id: RecordId,
        locks: &mut PageLocks<'_, '_>,
        tx: &TxContext,
    ) -> DbResult<()> {
        #[cfg(test)]
        pause_before_lock(id).await;
        self.acquire_pessimistic_read_lock(RecordKey::from_slice(id.as_bytes()), tx)
            .await?;
        if locks.enough.is_none() {
            return Ok(());
        }
        let row = self.get_many_bytes(std::slice::from_ref(&id)).await?;
        let still = row
            .into_iter()
            .flatten()
            .any(|bytes| row_matches(locks.filter.as_ref(), &bytes, locks.ctx));
        locks.matched += usize::from(still);
        Ok(())
    }
}
