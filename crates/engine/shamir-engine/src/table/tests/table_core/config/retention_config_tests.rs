//! Persisted per-table settings: an acknowledged change is in the backing
//! store, and a directory without a stored policy reads as none.

use std::sync::Arc;

use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::storage_membuffer::{MemBufferConfig, MemBufferStore};
use shamir_storage::types::Store;
use shamir_tx::Retention;

use crate::table::{buffer_config, retention_config};

/// A buffered store whose background flusher is stopped, with its backing
/// store: a write reaches the latter only through an explicit flush.
async fn buffered() -> (Arc<dyn Store>, Arc<dyn Store>) {
    let inner: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let buffer = MemBufferStore::new(Arc::clone(&inner), MemBufferConfig::default());
    buffer.shutdown().await.unwrap();
    // Let the flusher task observe the shutdown before anything is written.
    tokio::task::yield_now().await;
    (Arc::new(buffer), inner)
}

#[tokio::test]
async fn saved_retention_reaches_the_backing_store() {
    let (info_store, backing) = buffered().await;
    let policy = Retention {
        max_age_secs: None,
        max_count: Some(3),
        min_count: Some(1),
    };

    retention_config::save(&info_store, &policy).await.unwrap();

    let stored = retention_config::load(&backing).await.unwrap();
    assert_eq!(stored, Some(policy));
}

#[tokio::test]
async fn saved_buffer_config_reaches_the_backing_store() {
    let (info_store, backing) = buffered().await;
    let config = MemBufferConfig {
        ttl_ms: Some(7_000),
        ..MemBufferConfig::default()
    };

    buffer_config::save(&info_store, &config).await.unwrap();

    let stored = buffer_config::load(&backing).await.unwrap();
    assert_eq!(stored.and_then(|c| c.ttl_ms), Some(7_000));
}

#[tokio::test]
async fn retention_is_absent_in_a_directory_that_never_stored_it() {
    let info_store: Arc<dyn Store> = Arc::new(InMemoryStore::new());

    assert_eq!(retention_config::load(&info_store).await.unwrap(), None);
}
