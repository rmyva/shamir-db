//! The count of a table that a stopped process wrote last: the open takes in
//! every version of the log.

use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use futures::Stream;
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{KvOp, RecordKey, Store};

use shamir_tx::mvcc_store::newest_versions_above;

use super::support::ScoreTable;

type Rows = Pin<Box<dyn Stream<Item = Result<Vec<(RecordKey, Bytes)>, DbError>> + Send>>;

/// A history log that counts its scans.
#[derive(Default)]
struct CountedScans {
    inner: InMemoryStore,
    scans: AtomicUsize,
}

#[async_trait]
impl Store for CountedScans {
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
    /// Range scans come here, too: the default range is a filtered scan.
    fn iter_stream(&self, batch_size: usize) -> Rows {
        self.scans.fetch_add(1, Ordering::Relaxed);
        self.inner.iter_stream(batch_size)
    }
    fn scan_prefix_stream(&self, prefix: Bytes, batch_size: usize) -> Rows {
        self.inner.scan_prefix_stream(prefix, batch_size)
    }
}

/// Red while the open knew only the versions of its marker: the third row was
/// hidden, and each new version made the table be counted again.
#[tokio::test]
async fn a_table_is_counted_once_after_a_stop() {
    let history = Arc::new(CountedScans::default());
    let before = ScoreTable::new(Arc::clone(&history) as Arc<dyn Store>).await;
    for score in [1, 2, 3] {
        before.insert(score).await;
    }
    drop(before);

    // The marker was stored after two of them.
    let last = newest_versions_above(history.as_ref(), 2, |_| false)
        .await
        .unwrap()
        .unwrap()
        .highest;
    let after = ScoreTable::open(Arc::clone(&history) as Arc<dyn Store>, last).await;
    let table = &after.table;
    table.counter().invalidate().await.unwrap();
    assert_eq!(table.count().await.unwrap(), 3);
    assert!(table.counter().is_exact().await.unwrap());

    let scans = history.scans.load(Ordering::Relaxed);
    after.insert(4).await;
    for _ in 0..3 {
        assert_eq!(table.count().await.unwrap(), 4);
    }
    assert_eq!(history.scans.load(Ordering::Relaxed), scans);
}
