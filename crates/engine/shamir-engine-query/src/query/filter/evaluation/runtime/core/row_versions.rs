//! The versions of the rows a read returns (`with_version`).

use bytes::Bytes;
use shamir_collections::THasher;
use shamir_storage::error::DbResult;
use shamir_tx::repo_tx_gate::SnapshotGuard;
use shamir_tx::MvccStore;
use shamir_types::types::record_id::RecordId;

/// Tells the version of the bytes a read returned, not the newest one of the
/// row: a writer that compares with a newer one would overwrite what the reader
/// has not seen.
///
/// Most rows have not been written since the read began, so their version is
/// known at its end from the id alone. The bytes are kept of the others.
pub struct RowVersions<'a> {
    store: &'a MvccStore,
    since: u64,
    /// `None` in a transaction, whose snapshot keeps the versions.
    _pin: Option<SnapshotGuard>,
    written: scc::HashMap<RecordId, Bytes, THasher>,
}

impl<'a> RowVersions<'a> {
    /// Before the first row is read. `snapshot`: that of the transaction.
    pub fn begin(store: &'a MvccStore, snapshot: Option<u64>) -> Self {
        let pin = snapshot.is_none().then(|| store.pin_current());
        Self {
            store,
            since: snapshot.unwrap_or_else(|| pin.as_ref().map_or(0, SnapshotGuard::version)),
            _pin: pin,
            written: scc::HashMap::with_hasher(THasher::default()),
        }
    }

    /// `bytes` were read for the row, which may be returned.
    pub fn met(&self, id: RecordId, bytes: &Bytes) {
        if self.store.version_of(id.as_bytes()) > self.since {
            self.written.upsert_sync(id, bytes.clone());
        }
    }

    /// The versions of the rows returned, in the order of `ids`.
    pub async fn of(&self, ids: &[RecordId]) -> DbResult<Vec<u64>> {
        let mut versions = Vec::with_capacity(ids.len());
        for id in ids {
            let bytes = self.written.read_sync(id, |_, bytes| bytes.clone());
            let version = self
                .store
                .version_of_read(id.as_bytes(), self.since, bytes.as_ref());
            versions.push(version.await?);
        }
        Ok(versions)
    }
}
