//! Commits that broke off after their WAL frame, seen from work that keeps
//! something of all rows of a table: an index build, a rebuild, a count.
//!
//! Such a commit has given its guards back, so the write barrier does not hold
//! it off: the drain applies its rows during that work or after it. An index
//! entry it plans is for the indexes of its own time.

use shamir_collections::TFxMap;
use shamir_engine_repo::RepoWritePermit;
use shamir_storage::error::{DbError, DbResult};
use shamir_tx::repo_tx_gate::VisibleOutcome;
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
        self.changefeed
            .as_ref()
            .is_some_and(|feed| feed.gate.unreplayed_commit().is_some())
    }

    /// Repository admission for an index build or a rebuild, once the drain has
    /// applied these commits. Waits before the admission and not under it: the
    /// drain needs it, and the barrier, for the index entries it writes.
    ///
    /// cancel-safe: yes, as `admit`.
    pub(in crate::table_manager) async fn admit_for_build(&self) -> DbResult<RepoWritePermit> {
        if let Some(feed) = &self.changefeed {
            if feed.gate.await_replayed_commits().await == VisibleOutcome::ReopenRequired {
                return Err(DbError::RepoRequiresReopen(self.name.clone()));
            }
        }
        self.admit().await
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
