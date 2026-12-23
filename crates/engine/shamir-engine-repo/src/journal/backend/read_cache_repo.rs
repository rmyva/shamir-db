//! A repository with a read cache over its stores and no delayed write.

use super::repo_types::BoxRepo;
use async_trait::async_trait;
use bytes::Bytes;
use shamir_collections::THasher;
use shamir_storage::error::DbResult;
use shamir_storage::storage_membuffer::{MemBufferConfig, ReadCacheStore};
use shamir_storage::types::{AtomicBatch, AtomicCommitOutcome, RecordKey, Repo};
use std::sync::Arc;

pub struct ReadCacheRepo {
    pub(super) inner: BoxRepo,
    config: MemBufferConfig,
    /// One view per store, so every read and write of a store meets one cache.
    views: scc::HashMap<String, Arc<ReadCacheStore>, THasher>,
}

impl ReadCacheRepo {
    pub(super) fn new(inner: BoxRepo, config: MemBufferConfig) -> Self {
        Self {
            inner,
            config,
            views: scc::HashMap::with_hasher(THasher::default()),
        }
    }

    pub(super) async fn view(&self, name: &str) -> DbResult<Arc<ReadCacheStore>> {
        if let Some(view) = self.views.read_sync(name, |_, view| Arc::clone(view)) {
            return Ok(view);
        }
        let backing = self.inner.store_get(name).await?;
        let entry = self
            .views
            .entry_sync(name.to_string())
            .or_insert_with(|| Arc::new(ReadCacheStore::new(backing, self.config.clone())));
        Ok(Arc::clone(entry.get()))
    }

    pub(super) async fn delete(&self, name: &str) -> DbResult<bool> {
        let deleted = self.inner.store_delete(name).await;
        self.views.remove_sync(name);
        deleted
    }

    pub(super) async fn begin_atomic_batch(self: &Arc<Self>) -> DbResult<Box<dyn AtomicBatch>> {
        Ok(Box::new(CachedAtomicBatch {
            repo: Arc::clone(self),
            batch: self.inner.begin_atomic_batch().await?,
            written: Vec::new(),
        }))
    }
}

/// The backend's batch writes past the views, so the keys it writes are held
/// out of their caches while it commits.
struct CachedAtomicBatch {
    repo: Arc<ReadCacheRepo>,
    batch: Box<dyn AtomicBatch>,
    written: Vec<(String, RecordKey)>,
}

#[async_trait]
impl AtomicBatch for CachedAtomicBatch {
    fn set(&mut self, store: &str, key: RecordKey, value: Bytes) -> DbResult<()> {
        self.batch.set(store, key.clone(), value)?;
        self.written.push((store.to_string(), key));
        Ok(())
    }

    fn delete(&mut self, store: &str, key: RecordKey) -> DbResult<()> {
        self.batch.delete(store, key.clone())?;
        self.written.push((store.to_string(), key));
        Ok(())
    }

    async fn commit(self: Box<Self>) -> DbResult<AtomicCommitOutcome> {
        let CachedAtomicBatch {
            repo,
            batch,
            written,
        } = *self;
        // Detached: a dropped caller must not end the epochs before the commit.
        let commit = tokio::spawn(commit_guarded(repo, batch, written));
        commit.await.unwrap_or_else(|error| {
            Ok(AtomicCommitOutcome::Uncertain {
                detail: format!("atomic batch task failed: {error}"),
            })
        })
    }
}

async fn commit_guarded(
    repo: Arc<ReadCacheRepo>,
    batch: Box<dyn AtomicBatch>,
    written: Vec<(String, RecordKey)>,
) -> DbResult<AtomicCommitOutcome> {
    // Views are made first, so no reader opens an unguarded one meanwhile.
    let mut touched = Vec::with_capacity(written.len());
    for (store, key) in written {
        touched.push((repo.view(&store).await?, key));
    }
    let _epochs: Vec<_> = touched
        .iter()
        .map(|(view, key)| view.write_epoch(key))
        .collect();
    batch.commit().await
}
