//! Engine-owned ADMITTED operations on `TableManager`.
//!
//! S5c-X boundary: cross-crate callers (`shamir-db` facade) must not reach
//! the raw `pub(crate)` component handles to perform mutations. Every method
//! here takes `&RepoWritePermit`, verifies it against THIS table's
//! repository write domain (`debug_check_permit`), and then drives the same
//! raw primitives the engine itself uses. No admission is acquired twice:
//! the caller holds the permit for the whole surrounding critical section
//! and only borrows it here.
//!
//! The read-only counterpart of this file is `read_only_views.rs`.

use shamir_index::base_index::ddl_op_log;
use shamir_query_types::read::{DdlOpKind, DdlOpState, DdlOpStatus};
use shamir_query_types::wire::{WireFault, WireFaultCode};
use shamir_storage::error::{DbError, DbResult};
use shamir_types::codecs::interned::query_value_to_inner;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::{InnerValue, QueryValue};

use super::TableManager;
use shamir_engine_repo::RepoWritePermit;

impl TableManager {
    /// Admitted twin of `ddl_op_log::write_op_status`: write the InProgress
    /// crash-safety record for a DDL op into this table's info store. The
    /// caller (shamir-db DROP INDEX facade) holds repo admission for the op; the
    /// subsequent mutation itself re-admits through the public `drop_index`
    /// entry points as before. A rename writes its own, see `RenameOp`.
    pub async fn write_ddl_op_status_admitted(
        &self,
        status: &DdlOpStatus,
        permit: &RepoWritePermit,
    ) -> DbResult<()> {
        self.write_domain.debug_check_permit(permit);
        self.ensure_attached()?;
        ddl_op_log::write_op_status(&self.info_store, status).await
    }

    /// `Failed` for an index operation that has ended without a final state:
    /// nothing of it goes on in this process. At open, unfinished DROP/RENAME
    /// statuses are reconciled against the recovered catalogue: completed work
    /// becomes `SucceededViaCrashRecovery`; incomplete work remains Failed.
    /// Sorted DROP/RENAME `Failed` statuses are promoted only when the catalogue
    /// proves completion; otherwise they stay `Failed`. Existing terminal states
    /// and unknown operation kinds are not rewritten. The state has no text,
    /// only a safe code; the text is in the error of the operation.
    pub async fn end_failed_ddl_op_admitted(
        &self,
        op_id: RecordId,
        kind: DdlOpKind,
        permit: &RepoWritePermit,
    ) {
        let ended = match ddl_op_log::read_op_status(&self.info_store, &op_id).await {
            Ok(status) => status.is_some_and(|s| !matches!(s.state, DdlOpState::InProgress)),
            Err(e) => {
                log::error!("the state of the index operation {op_id:?} is not known: {e}");
                return;
            }
        };
        if ended {
            return;
        }
        let fault = WireFault::code(WireFaultCode::Internal);
        let status = DdlOpStatus {
            op_id,
            kind,
            state: DdlOpState::Failed { fault },
        };
        if let Err(e) = self.write_ddl_op_status_admitted(&status, permit).await {
            log::error!("{status:?} is not in the status log: {e}");
        }
    }

    /// Admitted "drop every index of every family" sweep used by the DROP
    /// TABLE degraded-cleanup path (shamir-db `handle_drop_table`). Acquires
    /// THIS table's write barrier (bit `REGULAR_INDEX_CREATE` — the same
    /// single `ddl_admission` mutex backs every bit) exactly like the
    /// previous facade code, then drops the raw primitives' contents.
    /// Individual drop failures are logged and otherwise tolerated
    /// (degraded-cleanup semantics unchanged): the table is about to be
    /// removed entirely.
    pub async fn drop_all_indexes_for_table_removal_admitted(
        &self,
        permit: &RepoWritePermit,
    ) -> DbResult<()> {
        self.write_domain.debug_check_permit(permit);
        self.ensure_attached()?;
        let (_barrier, _uwl_guard) = self
            .begin_write_barrier_admitted(
                shamir_index::base_index::write_barrier_flags::REGULAR_INDEX_CREATE,
                permit,
            )
            .await;
        self.write_domain.sync_wal().await?;
        // base_index regular indexes.
        let regular_ids: Vec<u64> = self
            .index_manager_ref()
            .iter_indexes()
            .map(|d| d.name_interned)
            .collect();
        for id in regular_ids {
            if let Err(e) = self.index_manager_ref().drop_index(id, None, None).await {
                log::warn!(
                    "drop_all_indexes_for_table_removal: failed to drop regular index {id}: {e}"
                );
            }
        }
        // base_index unique indexes.
        let unique_ids: Vec<u64> = self
            .index_manager_ref()
            .iter_unique_indexes()
            .map(|d| d.name_interned)
            .collect();
        for id in unique_ids {
            if let Err(e) = self
                .index_manager_ref()
                .drop_unique_index(id, None, None)
                .await
            {
                log::warn!(
                    "drop_all_indexes_for_table_removal: failed to drop unique index {id}: {e}"
                );
            }
        }
        // Sorted indexes.
        let sorted_ids: Vec<u64> = self
            .sorted_indexes()
            .iter_indexes()
            .iter()
            .map(|d| d.name_interned)
            .collect();
        for id in sorted_ids {
            if let Err(e) = self.sorted_indexes().drop_index(id, None, None).await {
                log::warn!(
                    "drop_all_indexes_for_table_removal: failed to drop sorted index {id}: {e}"
                );
            }
        }
        // index2 registry — remove all backends.
        let backends = self.index2_registry().all_backends().await;
        for b in &backends {
            if self
                .index2_registry()
                .remove_by_id(b.descriptor().id)
                .await
                .is_none()
            {
                log::warn!(
                    "drop_all_indexes_for_table_removal: failed to drop index2 backend {} (not found)",
                    b.descriptor().id
                );
            }
        }
        Ok(())
    }

    /// Admitted interner-dictionary durability flush (S5c-X F1): the WRITE
    /// tail of a catalogue/DDL op, replacing the old read-view
    /// `interner_persist` escape hatch. The caller (shamir-db
    /// system-store / replication-catalogue paths) holds repo admission for
    /// this rare write.
    pub async fn persist_interner_admitted(&self, permit: &RepoWritePermit) -> DbResult<()> {
        self.write_domain.debug_check_permit(permit);
        self.interner.persist().await
    }

    /// Admitted WRITE-prep interning of a `QueryValue` (S5c-X Round 7):
    /// replaces the read-view `TableInfoStoreReadView::to_inner`, whose only
    /// real effect was interning the record's map keys through the
    /// interior-mutable interner — a mutation that must sit behind
    /// admission. Interns `value`'s field names into THIS table's
    /// dictionary and returns the encoded `InnerValue` (callers that don't
    /// need it discard it). The caller holds repo admission; the usual
    /// companion is [`Self::persist_interner_admitted`] with the SAME
    /// permit (see `SystemStore::persist_table_interner` with
    /// `Some(record)`, which
    /// chains both under a single admission).
    pub async fn intern_query_value_admitted(
        &self,
        permit: &RepoWritePermit,
        value: &QueryValue,
    ) -> DbResult<InnerValue> {
        self.write_domain.debug_check_permit(permit);
        let interner = self.interner.get().await?;
        query_value_to_inner(value, interner).map_err(|e| DbError::Codec(e.to_string()))
    }
}
