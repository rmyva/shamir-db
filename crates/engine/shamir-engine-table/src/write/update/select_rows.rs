//! Which rows an UPDATE or a DELETE works on.

use bytes::Bytes;
use futures::StreamExt;
use shamir_collections::TSet;
use shamir_engine_query::query::filter::check_row_filter;
use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_engine_query::query::filter::Filter;
use shamir_storage::error::{DbError, DbResult};
use shamir_types::record_view::RecordView;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use crate::record_cow::RecordCow;
use crate::table_manager::TableManager;
use crate::write::update::RowBudget;

const SCAN_BATCH: usize = 1000;

impl TableManager {
    /// The rows that satisfy `filter` (every row without one) as this
    /// transaction sees them, with their bytes. A row the transaction has
    /// already changed is judged by its staged value, not by the stored one.
    ///
    /// A command with foreign key actions selects BEFORE it applies them: they
    /// stage rows too, in a self-referencing table rows of this very command,
    /// and must not change what the condition picked.
    pub async fn select_rows_for_write(
        &self,
        filter: Option<&Filter>,
        ctx: &FilterContext<'_>,
        tx: &shamir_tx::TxContext,
    ) -> DbResult<Vec<(RecordId, Bytes)>> {
        // Refused before any row is read.
        if let Some(filter) = filter {
            check_row_filter(filter).map_err(DbError::Validation)?;
        }
        let callback = self.compile_row_filter_opt(filter).await?;
        let matches = |bytes: &Bytes| match &callback {
            None => true,
            Some(callback) => match RecordView::new(bytes) {
                Ok(view) => callback.matches(&view, ctx),
                // Not a map: judged as a decoded value; unreadable never matches.
                Err(_) => InnerValue::from_bytes(bytes.clone())
                    .is_ok_and(|tree| callback.matches(&tree, ctx)),
            },
        };
        let encoded = |tree: InnerValue| {
            tree.to_bytes()
                .map_err(|e| DbError::Codec(format!("select_rows_for_write: serialize: {e}")))
        };

        let candidates = match filter {
            Some(filter) => {
                let interner = self.interner().get().await?;
                self.index_candidates(filter, interner).await?
            }
            None => None,
        };
        let token = self.table_token();
        let staging = tx.write_set.get(&token);
        // A staged row is judged by its staged value, below.
        let is_staged = |id: &RecordId| {
            staging.is_some_and(|staging| staging.staged_op(id.as_bytes()).is_some())
        };
        // Refused before anything is staged, and before the rest is read.
        let mut budget = RowBudget::of(tx);
        let mut rows: Vec<(RecordId, Bytes)> = Vec::new();
        // #2596 statement seam (test-util only): the scan parks ONCE, at the
        // top of the first chunk and BEFORE that chunk's existing
        // `check_running` — a test holding the rendezvous there expires the tx
        // budget while the statement is parked, and the already-present
        // deadline check then refuses before a single row is staged. No
        // extra check is added; the seam is a no-op when unarmed.
        #[cfg(any(test, feature = "test-util"))]
        let mut statement_seam_armed = true;
        let viewed = |count: usize| {
            if let Some(meter) = ctx.row_byte_meter {
                meter.viewed(count as u64);
            }
        };
        if let Some(mut ids) = candidates {
            // Rows are written in id order, as a scan meets them.
            ids.sort_unstable();
            // The whole filter, not only what the index leaves open. An index
            // entry without a row is skipped.
            for chunk in ids.chunks(SCAN_BATCH) {
                #[cfg(any(test, feature = "test-util"))]
                {
                    if statement_seam_armed {
                        crate::support::test_seams::statement_pause::pause_here().await;
                        statement_seam_armed = false;
                    }
                }
                ctx.check_running()?;
                let records = self.get_many(chunk).await?;
                viewed(chunk.len());
                for (id, record) in chunk.iter().zip(records) {
                    let Some(record) = record else { continue };
                    if is_staged(id) {
                        continue;
                    }
                    if let Some(callback) = &callback {
                        if !callback.matches(&record, ctx) {
                            continue;
                        }
                    }
                    let bytes = encoded(record)?;
                    budget.charge(bytes.len())?;
                    rows.push((*id, bytes));
                }
            }
        } else {
            let stream = self.list_stream(SCAN_BATCH);
            futures::pin_mut!(stream);
            while let Some(batch) = stream.next().await {
                #[cfg(any(test, feature = "test-util"))]
                {
                    if statement_seam_armed {
                        crate::support::test_seams::statement_pause::pause_here().await;
                        statement_seam_armed = false;
                    }
                }
                ctx.check_running()?;
                let batch = batch?;
                viewed(batch.len());
                for (id, row) in batch {
                    if is_staged(&id) {
                        continue;
                    }
                    let bytes = match row {
                        RecordCow::Borrowed(bytes) => bytes,
                        RecordCow::Owned(tree) => encoded(tree)?,
                    };
                    if matches(&bytes) {
                        budget.charge(bytes.len())?;
                        rows.push((id, bytes));
                    }
                }
            }
        }

        // Both ways above took stored rows only; the staged ones are counted
        // by the budget from the start.
        if staging.is_some() {
            rows.extend(crate::tx_scan_overlay::staged_only_matches(
                Some(tx),
                token,
                &TSet::default(),
                |_id, bytes| matches(bytes),
            ));
        }
        // The command of a serializable transaction reads as a query does. A
        // single operation has the check of its rows instead.
        if !tx.implicit {
            self.record_filter_reads(filter, ctx, tx);
            self.record_row_reads(&rows, tx);
        }
        self.with_newest_rows(rows, matches, tx).await
    }
}
