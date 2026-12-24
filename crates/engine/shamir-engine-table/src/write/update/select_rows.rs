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

        let via_index = match filter {
            Some(filter) => self.lookup_records_via_index(filter, ctx).await?,
            None => None,
        };
        let mut rows: Vec<(RecordId, Bytes)> = Vec::new();
        if let Some(found) = via_index {
            for (id, tree) in found {
                rows.push((id, encoded(tree)?));
            }
        } else {
            let stream = self.list_stream(SCAN_BATCH);
            futures::pin_mut!(stream);
            while let Some(batch) = stream.next().await {
                for (id, row) in batch? {
                    let bytes = match row {
                        RecordCow::Borrowed(bytes) => bytes,
                        RecordCow::Owned(tree) => encoded(tree)?,
                    };
                    if matches(&bytes) {
                        rows.push((id, bytes));
                    }
                }
            }
        }

        // Both ways above read stored rows only.
        let token = self.table_token();
        if let Some(staging) = tx.write_set.get(&token) {
            rows.retain(|(id, _)| staging.staged_op(id.as_bytes()).is_none());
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
