//! Commits that broke off after their WAL frame, seen from work that keeps
//! something of all rows of a table: an index build, a rebuild, a count.
//!
//! Such a commit has given its guards back, so the write barrier does not hold
//! it off: the drain applies its rows during that work or after it. An index
//! entry it plans is for the indexes of its own time.

use shamir_collections::TFxMap;
use shamir_engine_repo::RepoWritePermit;
use shamir_query_types::admin::CreateIndexOp;
use shamir_storage::error::{DbError, DbResult};
use shamir_tx::repo_tx_gate::VisibleOutcome;
use shamir_types::core::own_frame::on_heap;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;
use tokio::sync::OwnedMutexGuard;

use super::guard::WriteBarrierGuard;
use crate::table_manager::TableManager;

/// What the newest of these commits makes of a row.
pub(in crate::table_manager) struct UnreplayedRow {
    pub(in crate::table_manager) version: u64,
    /// `None` when it removes the row.
    pub(in crate::table_manager) value: Option<InnerValue>,
}

impl TableManager {
    /// Whether the drain has still such a commit to apply, of any table.
    pub(in crate::table_manager) fn has_unreplayed_commit(&self) -> bool {
        self.unreplayed_commit().is_some()
    }

    fn unreplayed_commit(&self) -> Option<u64> {
        self.changefeed.as_ref()?.gate.unreplayed_commit()
    }

    /// Repository admission for an index build or a rebuild, once the drain has
    /// applied these commits. Waits before the admission and not under it: the
    /// drain needs it, and the barrier, for the index entries it writes.
    ///
    /// The wait has no limit of its own; `work` names it in the log. A caller
    /// that can be given up races this against its cancellation.
    ///
    /// cancel-safe: yes, as `admit`; nothing is changed yet.
    pub async fn admit_for_build(&self, work: &str) -> DbResult<RepoWritePermit> {
        on_heap(|| self.await_replayed(work, || self.unreplayed_commit())).await?;
        self.admit().await
    }

    /// What a CREATE INDEX waits for before it changes anything; its admitted
    /// body goes under the admission returned. `create_index_v2` says why the
    /// refusal comes first.
    ///
    /// cancel-safe: yes, as [`admit_for_build`](Self::admit_for_build).
    pub async fn admit_index_create(&self, op: &CreateIndexOp) -> DbResult<RepoWritePermit> {
        if op.index_type.as_deref().is_some_and(|t| t != "btree") {
            self.reject_create_while_drop_in_flight(&op.create_index)
                .await?;
        }
        self.admit_for_build("an index build").await
    }

    /// The newest of these commits that writes `row`. For whoever holds the row.
    pub(in crate::table_manager) fn unreplayed_commit_of(&self, row: &RecordId) -> Option<u64> {
        let gate = &self.changefeed.as_ref()?.gate;
        gate.unreplayed_commit_of(|table, id| table == self.token && id == row)
    }

    /// Wait until `pending` names none. Hold neither the admission nor any
    /// guard of a writer: the drain needs them.
    pub(in crate::table_manager) async fn await_replayed(
        &self,
        work: &str,
        mut pending: impl FnMut() -> Option<u64>,
    ) -> DbResult<()> {
        let Some(feed) = &self.changefeed else {
            return Ok(());
        };
        let who = format!("{work} of table '{}'", self.name);
        match feed.gate.await_replayed(who, |_| pending()).await {
            VisibleOutcome::Visible => Ok(()),
            VisibleOutcome::ReopenRequired => Err(DbError::RepoRequiresReopen(self.name.clone())),
        }
    }

    /// The write barrier of an index build or a rebuild, refused when a commit
    /// broke off since [`admit_for_build`](Self::admit_for_build). Nothing has
    /// been changed then, and a repetition waits for it.
    pub(in crate::table_manager) async fn begin_build_barrier_admitted(
        &self,
        bit: u8,
        permit: &RepoWritePermit,
    ) -> DbResult<(WriteBarrierGuard, OwnedMutexGuard<()>)> {
        let barrier = self.begin_write_barrier_admitted(bit, permit).await;
        if self.has_unreplayed_commit() {
            return Err(DbError::ServerBusy(format!(
                "table '{}': a commit that broke off is not applied yet; nothing was changed, \
                 try again",
                self.name
            )));
        }
        Ok(barrier)
    }

    /// The rows these commits write in this table. For a caller that holds the
    /// barrier and has seen none of them below its snapshot: it cannot wait for
    /// the drain, so it takes their values from the journal.
    pub(in crate::table_manager) fn unreplayed_rows(
        &self,
    ) -> DbResult<TFxMap<RecordId, UnreplayedRow>> {
        let mut newest: TFxMap<RecordId, UnreplayedRow> = TFxMap::default();
        let Some(feed) = &self.changefeed else {
            return Ok(newest);
        };
        let Some(rows) = feed.gate.unreplayed_rows(self.token) else {
            return Err(DbError::ServerBusy(format!(
                "table '{}': it is not known yet whether a commit that broke off will be applied",
                self.name
            )));
        };
        for (version, id, bytes) in rows {
            if newest.get(&id).is_some_and(|row| row.version >= version) {
                continue;
            }
            let value = bytes
                .map(InnerValue::from_bytes)
                .transpose()
                .map_err(|e| DbError::Codec(format!("Failed to deserialize InnerValue: {e}")))?;
            newest.insert(id, UnreplayedRow { version, value });
        }
        Ok(newest)
    }
}
