//! Making sure that a row about to be changed is the newest one.
//!
//! A write stores the whole row: the fields it was given over those it read.
//! What another writer changed after the read would be undone by it.

use bytes::Bytes;
use shamir_storage::error::DbResult;
use shamir_storage::types::RecordKey;
use shamir_tx::{IsolationLevel, TxContext};
use shamir_types::types::record_id::RecordId;
use std::future::Future;

use crate::table_manager::TableManager;

/// The shared `newest_row` loop: read the row's version, skip the storage
/// read while it is not newer than `snapshot_version`, and load by version
/// otherwise — retrying while the version keeps moving. `version_of` reads
/// the current version, `load` fetches the bytes at it with the version they
/// have. That one is returned: a direct write raises the version of its row
/// before the bytes are there, and a row read below it must be refused.
pub(crate) async fn newest_row_via<V, F, Fut>(
    snapshot_version: u64,
    version_of: V,
    load: F,
) -> DbResult<(u64, Option<Bytes>)>
where
    V: Fn() -> u64,
    F: Fn(u64) -> Fut,
    Fut: Future<Output = DbResult<(u64, Option<Bytes>)>>,
{
    loop {
        let version = version_of();
        // Not written since the snapshot: the bytes already found are the
        // newest, so the storage read is skipped. The caller keeps them.
        if version <= snapshot_version {
            return Ok((version, None));
        }
        // By version: the newest one may be committed and not yet be seen
        // by ordinary reads.
        let (read, bytes) = load(version).await?;
        if version_of() == version {
            return Ok((read, bytes));
        }
    }
}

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
            let (version, current) = self.newest_row(id, tx.snapshot_version).await?;
            // Not written since the snapshot, so what was found is the newest;
            // or a write is on its way, and the commit waits for it.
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
    async fn newest_row(
        &self,
        id: RecordId,
        snapshot_version: u64,
    ) -> DbResult<(u64, Option<Bytes>)> {
        let Some(versions) = self.mvcc_store_ref() else {
            return Ok((0, None));
        };
        let key = id.as_bytes();
        newest_row_via(
            snapshot_version,
            || versions.version_of(key),
            |version| versions.get_at_versioned(key, version),
        )
        .await
    }
}
