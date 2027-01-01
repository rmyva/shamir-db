//! #2836 — the version of the bytes a read has returned, which is not the newest
//! one of the row when it was written meanwhile.

use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use futures::{Stream, StreamExt};
use shamir_storage::error::DbResult;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{KvOp, RecordKey, Store};

use crate::mvcc_store::{MvccStore, ReadSince};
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

/// The version told for the row alone.
async fn told(mvcc: &MvccStore, read: ReadSince, bytes: Option<&'static [u8]>) -> u64 {
    let rows = [(ROW, bytes.map(Bytes::from_static))];
    mvcc.versions_of_read(read, &rows).await.unwrap()[0]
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
    for when in [ReadSince::After(since), ReadSince::AsOf(since)] {
        assert_eq!(told(&mvcc, when, None).await, read);
    }

    // The read took the row before, between or after the writes that follow.
    let between = write(&mvcc, b"between").await;
    let last = write(&mvcc, b"last").await;
    assert_eq!(mvcc.version_of(ROW), last);
    for when in [ReadSince::After(since), ReadSince::AsOf(since)] {
        for (bytes, version) in [
            (&b"read"[..], read),
            (b"between", between),
            (b"last", last),
            // Not stored: a change of the reading transaction itself.
            (b"staged", read),
        ] {
            assert_eq!(told(&mvcc, when, Some(bytes)).await, version, "{when:?}");
        }
        // Known to be from before the writes, without its bytes.
        assert_eq!(told(&mvcc, when, None).await, read, "{when:?}");
    }

    // The old value again: a transaction has read the version of its snapshot,
    // and another reader may write over the newest one with these bytes.
    let again = write(&mvcc, b"read").await;
    let read_again = told(&mvcc, ReadSince::AsOf(since), Some(b"read")).await;
    assert_eq!(read_again, read);
    let read_again = told(&mvcc, ReadSince::After(since), Some(b"read")).await;
    assert_eq!(read_again, again);
}

type Rows = Pin<Box<dyn Stream<Item = DbResult<Vec<(RecordKey, Bytes)>>> + Send>>;

/// A log that counts the entries it gives to scans.
#[derive(Default)]
struct CountedLog {
    inner: InMemoryStore,
    given: Arc<AtomicUsize>,
}

impl CountedLog {
    fn counted(&self, rows: Rows) -> Rows {
        let given = Arc::clone(&self.given);
        Box::pin(rows.inspect(move |batch| {
            let len = batch.as_ref().map_or(0, Vec::len);
            given.fetch_add(len, Ordering::Relaxed);
        }))
    }
}

#[async_trait]
impl Store for CountedLog {
    async fn insert(&self, value: Bytes) -> DbResult<RecordKey> {
        self.inner.insert(value).await
    }
    async fn set(&self, key: RecordKey, value: Bytes) -> DbResult<bool> {
        self.inner.set(key, value).await
    }
    async fn get(&self, key: RecordKey) -> DbResult<Bytes> {
        self.inner.get(key).await
    }
    async fn remove(&self, key: RecordKey) -> DbResult<bool> {
        self.inner.remove(key).await
    }
    async fn transact(&self, ops: Vec<KvOp>) -> DbResult<()> {
        self.inner.transact(ops).await
    }
    fn iter_stream(&self, batch_size: usize) -> Rows {
        self.counted(self.inner.iter_stream(batch_size))
    }
    fn scan_prefix_stream(&self, prefix: Bytes, batch_size: usize) -> Rows {
        self.counted(self.inner.scan_prefix_stream(prefix, batch_size))
    }
    fn iter_range_stream(&self, lo: Option<Bytes>, hi: Option<Bytes>, batch: usize) -> Rows {
        self.counted(self.inner.iter_range_stream(lo, hi, batch))
    }
    fn iter_range_stream_reverse(
        &self,
        lo: Option<Bytes>,
        hi: Option<Bytes>,
        batch: usize,
    ) -> Rows {
        self.counted(self.inner.iter_range_stream_reverse(lo, hi, batch))
    }
}

/// Red while the timeline of a row was read up to the end of the table: each
/// row written during a read cost a scan of all rows behind it.
#[tokio::test]
async fn the_version_of_a_row_is_found_without_the_rows_behind_it() {
    const BEHIND: usize = 500;
    let log = Arc::new(CountedLog::default());
    let given = Arc::clone(&log.given);
    let history: Arc<dyn Store> = log;
    let mvcc = open(&history, 0);
    let read = write(&mvcc, b"read").await;
    let behind = (0..BEHIND).map(|n| {
        let key = RecordKey::from(Bytes::from(format!("s-{n:04}")));
        (key, Bytes::from_static(b"behind"))
    });
    mvcc.set_versioned_many(behind.collect()).await.unwrap();
    let _pin = mvcc.pin_current();
    let since = mvcc.current_committed_version();
    let written = write(&mvcc, b"written").await;

    for (when, bytes, version) in [
        (ReadSince::After(since), &b"written"[..], written),
        (ReadSince::After(since), b"read", read),
        (ReadSince::AsOf(since), b"read", read),
        (ReadSince::AsOf(since), b"written", written),
    ] {
        given.store(0, Ordering::Relaxed);
        assert_eq!(told(&mvcc, when, Some(bytes)).await, version, "{when:?}");
        let given = given.load(Ordering::Relaxed);
        assert!(given <= 8, "{when:?} {bytes:?}: {given} entries");
    }

    given.store(0, Ordering::Relaxed);
    assert_eq!(mvcc.history_of(ROW).await.unwrap().len(), 2);
    assert_eq!(given.load(Ordering::Relaxed), 2, "the timeline alone");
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
    let rows = [(ROW, None), (&b"none"[..], None)];
    let read = ReadSince::After(stored);
    let told = after.versions_of_read(read, &rows).await.unwrap();
    assert_eq!(told, [stored, 0]);
    assert_eq!(after.version_of(ROW), stored);
    assert_eq!(after.live_version(b"none"), None);
}
