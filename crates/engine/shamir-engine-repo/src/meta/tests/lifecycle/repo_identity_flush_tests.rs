//! Regression (#2635, flush-counting): `RepoIdentity::load_or_create` must
//! flush the store exactly ONCE on the fresh-create path (the `set` inside
//! `save_record` carries the flush) and exactly ONCE on the reopen path (the
//! recovery flush for an existing record). A second flush on the fresh path
//! (or none on the reopen path) would either cost a redundant fsync per
//! start or acknowledge an unflushed record as durable.

use crate::meta::repo_identity::RepoIdentity;
use async_trait::async_trait;
use bytes::Bytes;
use futures::Stream;
use shamir_storage::error::DbResult;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{KvOp, RecordKey, Store};
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

/// Stand-in for the crate-private `shamir_storage::types::RecordStream`.
type RecordStream = Pin<Box<dyn Stream<Item = DbResult<Vec<(RecordKey, Bytes)>> + Send>>>;

/// `InMemoryStore` wrapper that counts every `flush()` call.
struct FlushCountingStore {
    inner: InMemoryStore,
    flushes: AtomicUsize,
}

impl FlushCountingStore {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: InMemoryStore::new(),
            flushes: AtomicUsize::new(0),
        })
    }
    fn count(&self) -> usize {
        self.flushes.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl Store for FlushCountingStore {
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
    async fn flush(&self) -> DbResult<()> {
        self.flushes.fetch_add(1, Ordering::SeqCst);
        self.inner.flush().await
    }
    fn iter_stream(&self, batch_size: usize) -> RecordStream {
        self.inner.iter_stream(batch_size)
    }
    fn scan_prefix_stream(&self, prefix: Bytes, batch_size: usize) -> RecordStream {
        self.inner.scan_prefix_stream(prefix, batch_size)
    }
}

/// Fresh data directory: exactly one flush (inside `save_record`), not two.
#[tokio::test]
async fn fresh_load_or_create_flushes_exactly_once() {
    let store = FlushCountingStore::new();
    let identity = RepoIdentity::load_or_create(&(store.clone() as Arc<dyn Store>))
        .await
        .unwrap();
    assert_eq!(identity.history_epoch, 0);
    assert_eq!(store.count(), 1);
}

/// Reopen of an existing record: exactly one additional flush (the recovery
/// flush for the already-present record), not zero and not two.
#[tokio::test]
async fn reopen_existing_flushes_exactly_once() {
    let store = FlushCountingStore::new();
    RepoIdentity::load_or_create(&(store.clone() as Arc<dyn Store>))
        .await
        .unwrap();
    let before = store.count();
    let reopened = RepoIdentity::load_or_create(&(store.clone() as Arc<dyn Store>))
        .await
        .unwrap();
    assert_eq!(store.count() - before, 1);
    let stored = RepoIdentity::load_stored(&(store as Arc<dyn Store>))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reopened, stored);
}
