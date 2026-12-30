//! #2836 — the version of the bytes a read has returned, which is not the newest
//! one of the row when it was written meanwhile.

use std::sync::Arc;

use bytes::Bytes;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{RecordKey, Store};

use crate::mvcc_store::MvccStore;
use crate::repo_tx_gate::RepoTxGate;

const ROW: &[u8] = b"row";

fn open(history: &Arc<dyn Store>, last: u64) -> MvccStore {
    MvccStore::new(Arc::clone(history), Arc::new(RepoTxGate::new(last, 1)))
}

async fn write(mvcc: &MvccStore, value: &'static [u8]) -> u64 {
    mvcc.set_versioned(RecordKey::from_slice(ROW), Bytes::from_static(value))
        .await
        .unwrap()
}

#[tokio::test]
async fn a_row_written_after_the_read_keeps_the_version_that_was_read() {
    let history: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let mvcc = open(&history, 0);
    write(&mvcc, b"first").await;
    let read = write(&mvcc, b"read").await;
    let pin = mvcc.pin_current();
    let since = pin.version();
    assert_eq!(since, read);
    assert_eq!(mvcc.version_of_read(ROW, since, None).await.unwrap(), read);

    // The read took the row before, between or after the writes that follow.
    let between = write(&mvcc, b"between").await;
    let last = write(&mvcc, b"last").await;
    assert_eq!(mvcc.version_of(ROW), last);
    for (bytes, version) in [
        (&b"read"[..], read),
        (b"between", between),
        (b"last", last),
        // Not stored: a change of the reading transaction itself.
        (b"staged", read),
    ] {
        let bytes = Bytes::from_static(bytes);
        let told = mvcc.version_of_read(ROW, since, Some(&bytes));
        assert_eq!(told.await.unwrap(), version, "{bytes:?}");
    }
    // Known to be from before the writes, without its bytes.
    assert_eq!(mvcc.version_of_read(ROW, since, None).await.unwrap(), read);
}

/// Red while such a row was reported under version 0. A write compares with
/// what the process knows of the row, so it is told as well.
#[tokio::test]
async fn a_row_nobody_has_written_since_the_open_has_its_stored_version() {
    let history: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let before = open(&history, 0);
    write(&before, b"first").await;
    let stored = write(&before, b"stored").await;
    drop(before);

    let after = open(&history, stored);
    assert_eq!(after.version_of(ROW), 0);
    let told = after.version_of_read(ROW, stored, None).await.unwrap();
    assert_eq!(told, stored);
    assert_eq!(after.version_of(ROW), stored);
    assert_eq!(
        after.version_of_read(b"none", stored, None).await.unwrap(),
        0
    );
    assert_eq!(after.live_version(b"none"), None);
}
