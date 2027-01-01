//! What an index rename leaves outside the index: its entry in the status log,
//! and for a hash index the tombstone from which the next open finishes it. Both
//! are made when the rename begins. A refused one leaves neither, so the next
//! open does not carry it out, and its request id can run again.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use shamir_engine_repo::RepoWritePermit;
use shamir_index::base_index::ddl_op_log;
use shamir_index::base_index::index_manager::HashRenameTombstone;
use shamir_query_types::read::{DdlOpKind, DdlOpState, DdlOpStatus};
use shamir_storage::error::DbResult;
use shamir_types::types::record_id::RecordId;

use super::TableManager;

/// One rename, and its entry in the status log.
pub(in crate::table_manager) struct RenameOp<'a> {
    table: &'a TableManager,
    op_id: Option<RecordId>,
    begun: OnceLock<DdlOpKind>,
    clean_rollback: AtomicBool,
}

impl<'a> RenameOp<'a> {
    pub(in crate::table_manager) fn new(table: &'a TableManager, op_id: Option<RecordId>) -> Self {
        Self {
            table,
            op_id,
            begun: OnceLock::new(),
            clean_rollback: AtomicBool::new(false),
        }
    }

    /// The rename goes on from here, in this process or at the next open.
    pub(in crate::table_manager) async fn begin(&self, kind: DdlOpKind) {
        self.write(
            self.begun.get_or_init(|| kind).clone(),
            DdlOpState::InProgress,
        )
        .await;
    }

    /// An error does not stop the rename: only who asks for its state misses it.
    pub(in crate::table_manager) async fn write(&self, kind: DdlOpKind, state: DdlOpState) {
        let Some(op_id) = self.op_id else {
            return;
        };
        let status = DdlOpStatus { op_id, kind, state };
        if let Err(e) = ddl_op_log::write_op_status(&self.table.info_store, &status).await {
            log::error!("RENAME INDEX: {status:?} is not in the status log: {e}");
        }
    }

    /// Whether this rename crossed the durable begin boundary.
    pub(in crate::table_manager) fn has_begun(&self) -> bool {
        self.begun.get().is_some()
    }

    /// A regular hash rename removed its Building target and tombstone after
    /// an uncertain Phase D commit. Remove only its matching InProgress record
    /// so the caller may retry this id; other failed renames remain terminal.
    pub(in crate::table_manager) async fn clear_in_progress_after_clean_rollback(
        &self,
        kind: &DdlOpKind,
    ) -> DbResult<()> {
        let Some(op_id) = self.op_id else {
            return Ok(());
        };
        let Some(status) = ddl_op_log::read_op_status(&self.table.info_store, &op_id).await? else {
            return Ok(());
        };
        if status.op_id == op_id
            && &status.kind == kind
            && matches!(status.state, DdlOpState::InProgress)
        {
            self.table
                .info_store
                .remove(ddl_op_log::op_status_key(&op_id))
                .await?;
            self.clean_rollback.store(true, Ordering::Release);
        }
        Ok(())
    }

    /// Whether the begun regular rename rolled back cleanly and its InProgress
    /// record was removed to permit a same-id retry.
    pub(in crate::table_manager) fn was_cleanly_rolled_back(&self) -> bool {
        self.clean_rollback.load(Ordering::Acquire)
    }

    /// The rename has returned an error.
    pub(in crate::table_manager) async fn end_failed(&self, permit: &RepoWritePermit) {
        if !self.was_cleanly_rolled_back() {
            if let (Some(op_id), Some(kind)) = (self.op_id, self.begun.get()) {
                self.table
                    .end_failed_ddl_op_admitted(op_id, kind.clone(), permit)
                    .await;
            }
        }
    }
}

/// The begin of a hash rename, for the build of its new index: under the write
/// barrier, once nothing can refuse the build any more, and before its first
/// change.
pub(in crate::table_manager) struct HashRename<'a> {
    pub(in crate::table_manager) op: &'a RenameOp<'a>,
    pub(in crate::table_manager) kind: DdlOpKind,
    pub(in crate::table_manager) unique: bool,
    pub(in crate::table_manager) old_id: u64,
    pub(in crate::table_manager) old_name: &'a str,
    pub(in crate::table_manager) new_name: &'a str,
    /// Resolved: the old definition can be gone when the next open needs them.
    pub(in crate::table_manager) paths: Vec<String>,
}

impl HashRename<'_> {
    /// The tombstone first: a stop between the two is finished by the next open,
    /// which writes the final state.
    pub(in crate::table_manager) async fn begin(&self) -> DbResult<()> {
        let tombstone = HashRenameTombstone {
            old_name: self.old_name.to_string(),
            new_name: self.new_name.to_string(),
            paths: self.paths.clone(),
            op_id: self.op.op_id.map(|id| id.to_string()),
        };
        self.op
            .table
            .index_manager
            .add_to_renaming(self.unique, self.old_id, tombstone)
            .await?;
        self.op.begin(self.kind.clone()).await;
        Ok(())
    }
}
