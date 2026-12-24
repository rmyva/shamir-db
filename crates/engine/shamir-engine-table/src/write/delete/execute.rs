use std::time::Instant;

use bytes::Bytes;

use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_engine_query::query::write::{DeleteOp, InsertedRecord, WriteResult};
use shamir_storage::error::DbResult;
use shamir_types::codecs::interned::record_view_to_query_value;
use shamir_types::record_view::RecordView;
use shamir_types::types::record_id::RecordId;

use crate::validator_bound::ValidatorFkCtx;
use shamir_engine_validator::validator::WriteOp;
use shamir_types::access::Actor;

use crate::table_manager::TableManager;
use crate::write::set::execute::project_query_value_by_ids;
use crate::write::write_helpers::validator_failure_to_db_error;
use crate::TableResolver;
impl TableManager {
    /// tx-aware variant of DELETE.
    ///
    /// Filters records by `where_clause`, stages each removal via
    /// [`delete_tx`](Self::delete_tx). WAL is NOT opened here —
    /// `commit_tx` Phase 4 emits one V2 entry covering the whole tx.
    pub async fn execute_delete_tx(
        &self,
        op: &DeleteOp,
        ctx: &FilterContext<'_>,
        tx: &mut shamir_tx::TxContext,
        resolver: Option<&dyn TableResolver>,
        actor: &Actor,
        repo: u64,
    ) -> DbResult<WriteResult> {
        let rows = self
            .select_rows_for_write(Some(&op.where_clause), ctx, tx)
            .await?;
        self.delete_rows_tx(op, rows, tx, resolver, actor, repo)
            .await
    }

    /// [`Self::execute_delete_tx`] over rows picked earlier by
    /// [`Self::select_rows_for_write`].
    pub async fn delete_rows_tx(
        &self,
        op: &DeleteOp,
        to_delete: Vec<(RecordId, Bytes)>,
        tx: &mut shamir_tx::TxContext,
        resolver: Option<&dyn TableResolver>,
        actor: &Actor,
        repo: u64,
    ) -> DbResult<WriteResult> {
        let start = Instant::now();
        let interner = self.interner().get().await?;

        let has_delete_validators = {
            let bindings = self.validator_bindings();
            bindings.iter().any(|b| b.ops.contains(&WriteOp::Delete))
        };
        let wants_records = op.select.is_some();

        // FG-2: optimistic-concurrency (CAS) gate — see execute_update_tx for
        // the full rationale. Same hybrid: immediate version_of check +
        // record_read_shared for SSI revalidation. Zero matches = no-op.
        if let Some(expected) = op.expected_version {
            let id_refs: Vec<RecordId> = to_delete.iter().map(|(id, _)| *id).collect();
            self.check_expected_version(&id_refs, expected, tx)?;
        }

        // S3: run validators on each record before deleting (tx).
        // Feeds a `RecordView` lens over the bytes collected above — no
        // second store read, no `InnerValue` tree decode.
        if has_delete_validators && !to_delete.is_empty() {
            for (_, bytes) in &to_delete {
                let view = RecordView::new(bytes).map_err(|e| {
                    shamir_storage::error::DbError::Codec(format!(
                        "execute_delete_tx: malformed record bytes for validator: {}",
                        e
                    ))
                })?;
                // S3: run validators before staging (the W3c keystone pattern).
                // The caller's `actor` is threaded so cross-table validator reads
                // run with the caller's privileges (RI-7).
                self.run_validators_views(
                    WriteOp::Delete,
                    None,
                    Some(&view),
                    actor,
                    tx,
                    ValidatorFkCtx {
                        repo,
                        repo_name: Some(op.delete_from.repo.as_str()),
                        resolver,
                        // Deletes never gain FK parents; no batch cache.
                        fk_cache: None,
                    },
                )
                .await
                .map_err(validator_failure_to_db_error)?;
            }
        }

        // Stage the deletions and collect ids of actually-removed rows for
        // RETURNING. Only rows that `delete_tx` reports as removed (the id
        // existed in this tx's view) contribute to `affected` and to the
        // returned records.
        let mut affected: u64 = 0;
        let mut removed_with_bytes: Vec<Bytes> = Vec::new();
        for (id, bytes) in to_delete {
            if self.delete_tx(id, Some(&mut *tx)).await? {
                affected += 1;
                if wants_records {
                    removed_with_bytes.push(bytes);
                }
            }
        }

        // Build RETURNING rows. Each removed record's bytes are de-interned
        // via the base interner (always safe — these are committed rows) and
        // wrapped as `InsertedRecord { id: None, fields }` so the wire shape
        // matches UPDATE-RETURNING. When `op.select.fields` is set, each row
        // is restricted to the requested one-segment `FieldTarget::Source`
        // ids; the projection matches the de-interned display map by the
        // dictionary spelling (local adapter — ids are never invented).
        // `RecordIdentity` targets map to the separate `_id` channel and
        // select nothing here, preserving the old missing-field semantics.
        let mut result_records: Vec<InsertedRecord> = Vec::new();
        if wants_records {
            let projection_ids: Vec<u64> = op
                .select
                .as_ref()
                .and_then(|s| s.fields.as_ref())
                .map(|fields| {
                    fields
                        .iter()
                        .filter_map(|t| match t {
                            shamir_query_types::read::FieldTarget::Source(p)
                                if p.segments().len() == 1 =>
                            {
                                p.segments().first().map(|id| id.get())
                            }
                            _ => None,
                        })
                        .collect()
                })
                .unwrap_or_default();
            let has_projection = op.select.as_ref().and_then(|s| s.fields.as_ref()).is_some();
            result_records.reserve(removed_with_bytes.len());
            for bytes in &removed_with_bytes {
                let view = RecordView::new(bytes).map_err(|e| {
                    shamir_storage::error::DbError::Codec(format!(
                        "execute_delete_tx: RecordView for returning: {e}"
                    ))
                })?;
                let qv = record_view_to_query_value(&view, interner)?;
                let projected = if has_projection {
                    project_query_value_by_ids(qv, interner, &projection_ids)
                } else {
                    qv
                };
                result_records.push(InsertedRecord {
                    id: None,
                    fields: projected,
                });
            }
        }

        Ok(WriteResult {
            affected,
            records: result_records,
            execution_time_us: start.elapsed().as_micros() as u64,
        })
    }
}
