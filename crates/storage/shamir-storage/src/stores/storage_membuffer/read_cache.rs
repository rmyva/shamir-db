//! A read cache over a `Store` that never delays a write.

use super::detach::FinishIfDropped;
use super::{MemBufferConfig, MemBufferStore, ReadCacheBudget};
use crate::error::DbResult;
use crate::types::{KvOp, RecordKey, RecordStream, Store};
use async_trait::async_trait;
use bytes::Bytes;
use std::future::Future;
use std::sync::Arc;

/// Reads go through the [`MemBufferStore`] cache; every write is in the backing
/// store when it returns, so nothing acknowledged lives only in this process.
pub struct ReadCacheStore {
    /// Never holds a pending write: its flusher is not started.
    cache: Arc<MemBufferStore>,
}

impl ReadCacheStore {
    /// A view under the process-wide [`ReadCacheBudget`]; `config` bounds it
    /// alone.
    pub fn new(backing: Arc<dyn Store>, config: MemBufferConfig) -> Self {
        Self::with_budget(backing, config, ReadCacheBudget::process())
    }

    pub fn with_budget(
        backing: Arc<dyn Store>,
        config: MemBufferConfig,
        budget: &Arc<ReadCacheBudget>,
    ) -> Self {
        Self {
            cache: Arc::new(MemBufferStore::without_flusher(backing, config, budget)),
        }
    }

    /// While the guard lives, `key` is not answered from the cache: for a write
    /// that reaches the backing store past this view.
    pub fn write_epoch(&self, key: &RecordKey) -> impl Send + '_ {
        self.cache.state.revisions.begin(key)
    }

    fn backing(&self) -> &Arc<dyn Store> {
        self.cache.inner()
    }

    /// Run `write` with the epochs of `keys` held. A dropped caller must not
    /// end them before the write lands: the write then finishes on its own.
    async fn write<T, F, Fut>(&self, keys: Vec<RecordKey>, write: F) -> DbResult<T>
    where
        T: Send + 'static,
        F: FnOnce(Arc<dyn Store>) -> Fut + Send + 'static,
        Fut: Future<Output = DbResult<T>> + Send + 'static,
    {
        let cache = Arc::clone(&self.cache);
        FinishIfDropped::new(async move {
            let _epochs: Vec<_> = keys
                .iter()
                .map(|key| cache.state.revisions.begin(key))
                .collect();
            write(Arc::clone(cache.inner())).await
        })
        .await
    }
}

#[async_trait]
impl Store for ReadCacheStore {
    // A fresh key has no cache entry to invalidate.
    async fn insert(&self, value: Bytes) -> DbResult<RecordKey> {
        self.backing().insert(value).await
    }

    async fn insert_many(&self, values: Vec<Bytes>) -> DbResult<Vec<RecordKey>> {
        self.backing().insert_many(values).await
    }

    async fn set(&self, key: RecordKey, value: Bytes) -> DbResult<bool> {
        self.write(vec![key.clone()], move |backing| async move {
            backing.set(key, value).await
        })
        .await
    }

    async fn set_no_flag(&self, key: RecordKey, value: Bytes) -> DbResult<()> {
        self.write(vec![key.clone()], move |backing| async move {
            backing.set_no_flag(key, value).await
        })
        .await
    }

    async fn set_many(&self, items: Vec<(RecordKey, Bytes)>) -> DbResult<Vec<bool>> {
        let keys = items.iter().map(|(key, _)| key.clone()).collect();
        self.write(
            keys,
            move |backing| async move { backing.set_many(items).await },
        )
        .await
    }

    async fn remove(&self, key: RecordKey) -> DbResult<bool> {
        self.write(vec![key.clone()], move |backing| async move {
            backing.remove(key).await
        })
        .await
    }

    async fn remove_no_flag(&self, key: RecordKey) -> DbResult<()> {
        self.write(vec![key.clone()], move |backing| async move {
            backing.remove_no_flag(key).await
        })
        .await
    }

    async fn remove_many(&self, keys: Vec<RecordKey>) -> DbResult<Vec<bool>> {
        self.write(keys.clone(), move |backing| async move {
            backing.remove_many(keys).await
        })
        .await
    }

    async fn transact(&self, ops: Vec<KvOp>) -> DbResult<()> {
        if ops.is_empty() {
            return Ok(());
        }
        let keys = ops
            .iter()
            .map(|op| match op {
                KvOp::Set(key, _) | KvOp::Remove(key) => key.clone(),
            })
            .collect();
        self.write(
            keys,
            move |backing| async move { backing.transact(ops).await },
        )
        .await
    }

    async fn get(&self, key: RecordKey) -> DbResult<Bytes> {
        self.cache.get(key).await
    }

    async fn get_many(&self, keys: Vec<RecordKey>) -> DbResult<Vec<Option<Bytes>>> {
        self.cache.get_many(keys).await
    }

    async fn get_many_existence(&self, keys: Vec<RecordKey>) -> Vec<DbResult<bool>> {
        self.cache.get_many_existence(keys).await
    }

    fn iter_stream(&self, batch_size: usize) -> RecordStream {
        self.backing().iter_stream(batch_size)
    }

    fn scan_prefix_stream(&self, prefix: Bytes, batch_size: usize) -> RecordStream {
        self.backing().scan_prefix_stream(prefix, batch_size)
    }

    fn iter_range_stream(
        &self,
        start_inclusive: Option<Bytes>,
        end_inclusive: Option<Bytes>,
        batch_size: usize,
    ) -> RecordStream {
        self.backing()
            .iter_range_stream(start_inclusive, end_inclusive, batch_size)
    }

    fn iter_range_stream_reverse(
        &self,
        start_inclusive: Option<Bytes>,
        end_inclusive: Option<Bytes>,
        batch_size: usize,
    ) -> RecordStream {
        self.backing()
            .iter_range_stream_reverse(start_inclusive, end_inclusive, batch_size)
    }

    fn supports_atomic_transact(&self) -> bool {
        self.backing().supports_atomic_transact()
    }

    fn supports_native_range_scan(&self) -> bool {
        self.backing().supports_native_range_scan()
    }

    fn supports_native_reverse_range_scan(&self) -> bool {
        self.backing().supports_native_reverse_range_scan()
    }

    async fn flush(&self) -> DbResult<()> {
        self.backing().flush().await
    }

    async fn flush_drain(&self) -> DbResult<()> {
        self.backing().flush_drain().await
    }

    async fn apply_buffer_config(&self, config: &MemBufferConfig) -> DbResult<()> {
        self.cache.apply_config(config).await?;
        self.backing().apply_buffer_config(config).await
    }

    fn accepts_buffer_config(&self) -> bool {
        true
    }

    async fn raw_backend(&self) -> Option<Arc<dyn Store>> {
        Some(Arc::clone(self.backing()))
    }
}
