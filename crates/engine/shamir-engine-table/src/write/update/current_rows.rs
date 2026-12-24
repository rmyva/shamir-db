//! Making sure that a row about to be changed is the newest one.
//!
//! A write stores the whole row: the fields it was given over those it read.
//! What another writer changed after the read would be undone by it.

use bytes::Bytes;
use shamir_storage::error::DbResult;
use shamir_storage::types::RecordKey;
use shamir_tx::{IsolationLevel, TxContext};
use shamir_types::types::record_id::RecordId;

use crate::table_manager::TableManager;

impl TableManager {
    /// Replace the rows found with their newest values and drop those that do
    /// not match any more. The commit of `tx` is refused if one of them
    /// changes after this.
    ///
    /// - A single operation (`tx.implicit`) is repeated by its caller then.
    /// - A pessimistic transaction locks each row first, so no other one can
    ///   change it.
    /// - The other transactions keep what they found: the last writer wins.
    pub(crate) async fn with_newest_rows(
        &self,
        rows: Vec<(RecordId, Bytes)>,
        matches: impl Fn(&Bytes) -> bool,
        tx: &TxContext,
    ) -> DbResult<Vec<(RecordId, Bytes)>> {
        let locking = tx.isolation == IsolationLevel::Pessimistic;
        if !locking && !tx.implicit {
            return Ok(rows);
        }
        tx.guard_rows();
        let table = self.table_token();
        let mut newest = Vec::with_capacity(rows.len());
        for (id, bytes) in rows {
            if locking {
                self.acquire_pessimistic_write_lock(RecordKey::from_slice(id.as_bytes()), tx)
                    .await?;
            }
            let (version, current) = self.newest_row(id).await?;
            // Not written since the snapshot, so what was found is the newest.
            if version <= tx.snapshot_version {
                newest.push((id, bytes));
                continue;
            }
            tx.record_newer_row(table, id, version);
            if let Some(current) = current {
                if matches(&current) {
                    newest.push((id, current));
                }
            }
        }
        Ok(newest)
    }

    /// Record the rows a serializable transaction is about to change as read. A
    /// row stored after its snapshot refuses the commit.
    pub(crate) fn record_row_reads(&self, rows: &[(RecordId, Bytes)], tx: &TxContext) {
        let (IsolationLevel::Serializable, Some(versions)) = (tx.isolation, self.mvcc_store_ref())
        else {
            return;
        };
        for (id, _) in rows {
            let version = versions.version_of(id.as_bytes()).min(tx.snapshot_version);
            tx.record_read_shared(self.table_token(), id.to_bytes(), version);
        }
    }

    /// The newest committed value of a row and its version; `None` when the
    /// row is deleted. The version of a row nobody wrote for long is 0.
    async fn newest_row(&self, id: RecordId) -> DbResult<(u64, Option<Bytes>)> {
        let Some(versions) = self.mvcc_store_ref() else {
            return Ok((0, None));
        };
        let key = id.as_bytes();
        loop {
            let version = versions.version_of(key);
            // By version: the newest one may be committed and not yet be seen
            // by ordinary reads.
            let bytes = versions.get_at(key, version).await?;
            if versions.version_of(key) == version {
                return Ok((version, bytes));
            }
        }
    }
}
