//! The versions of the rows a read returns (`with_version`).

use bytes::Bytes;
use shamir_collections::THasher;
use shamir_storage::error::DbResult;
use shamir_tx::mvcc_store::ReadSince;
use shamir_tx::repo_tx_gate::SnapshotGuard;
use shamir_tx::MvccStore;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

/// Tells the version of the bytes a read returned, not the newest one of the
/// row: a writer that compares with a newer one would overwrite what the reader
/// has not seen.
///
/// Most rows have not been written since the read began, so their version is
/// known at its end from the id alone. The bytes are kept of the others.
pub struct RowVersions<'a> {
    store: &'a MvccStore,
    since: u64,
    after_snapshot: bool,
    /// `None` in a transaction, whose snapshot keeps the versions.
    pin: Option<SnapshotGuard>,
    written: scc::HashMap<RecordId, Bytes, THasher>,
}

impl<'a> RowVersions<'a> {
    /// Before the first row is read. `snapshot`: that of the transaction.
    pub fn begin(store: &'a MvccStore, snapshot: Option<u64>) -> Self {
        Self::begin_with_policy(store, snapshot, false)
    }

    /// Before a transaction's first row is read, preserving its isolation policy.
    pub fn begin_for_tx(store: &'a MvccStore, tx: Option<&shamir_tx::TxContext>) -> Self {
        let snapshot = tx.map(|tx| tx.snapshot_version);
        let after_snapshot =
            tx.is_some_and(|tx| tx.isolation == shamir_tx::IsolationLevel::Pessimistic);
        Self::begin_with_policy(store, snapshot, after_snapshot)
    }

    fn begin_with_policy(
        store: &'a MvccStore,
        snapshot: Option<u64>,
        after_snapshot: bool,
    ) -> Self {
        let pin = snapshot.is_none().then(|| store.pin_current());
        Self {
            store,
            since: snapshot.unwrap_or_else(|| pin.as_ref().map_or(0, SnapshotGuard::version)),
            after_snapshot,
            pin,
            written: scc::HashMap::with_hasher(THasher::default()),
        }
    }

    fn is_written(&self, id: &RecordId) -> bool {
        self.store.version_of(id.as_bytes()) > self.since
    }

    /// `bytes` were read for the row. Only for a row that matches: its bytes are
    /// kept until the answer.
    pub fn met(&self, id: RecordId, bytes: &Bytes) {
        if self.is_written(&id) {
            self.written.upsert_sync(id, bytes.clone());
        }
    }

    /// [`met`](Self::met) for a decoded row, in the form it is stored in.
    pub fn met_decoded(&self, id: RecordId, row: &InnerValue) {
        if self.is_written(&id) {
            if let Ok(bytes) = row.to_bytes() {
                self.written.upsert_sync(id, bytes);
            }
        }
    }

    /// The versions of the rows returned, in the order of `ids`.
    pub async fn of(&self, ids: &[RecordId]) -> DbResult<Vec<u64>> {
        let read = match self.pin {
            Some(_) => ReadSince::After(self.since),
            None if self.after_snapshot => ReadSince::After(self.since),
            None => ReadSince::AsOf(self.since),
        };
        let rows: Vec<(&[u8], Option<Bytes>)> = ids
            .iter()
            .map(|id| {
                let bytes = self.written.read_sync(id, |_, bytes| bytes.clone());
                (id.as_bytes().as_slice(), bytes)
            })
            .collect();
        self.store.versions_of_read(read, &rows).await
    }
}
