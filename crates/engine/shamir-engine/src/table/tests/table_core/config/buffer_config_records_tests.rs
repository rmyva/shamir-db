//! The buffer configuration reaches the read cache of the records, which live
//! in the version log, both at once and on the next open.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use shamir_storage::storage_in_memory::InMemoryRepo;
use shamir_storage::storage_membuffer::MemBufferConfig;
use shamir_storage::types::{RecordKey, Repo};

use crate::repo::instance::repo_instance::RepoInstance;
use crate::repo::repo_types::{BoxRepo, MemBufferRepoComposite};
use crate::table::buffer_config;
use crate::table::{TableConfig, TableManager};

fn buffered_repo(backing: Arc<InMemoryRepo>) -> RepoInstance {
    RepoInstance::new(
        "test".into(),
        BoxRepo::MemBuffer(Arc::new(MemBufferRepoComposite {
            inner: BoxRepo::InMemory(backing),
            config: MemBufferConfig::default(),
        })),
        vec![TableConfig::new("items")],
    )
}

fn cache_off() -> MemBufferConfig {
    MemBufferConfig {
        max_entries: 0,
        ..MemBufferConfig::default()
    }
}

/// Whether the records' read cache still answers, `pause` after a fill, for a
/// value its backing store has lost.
async fn records_are_cached(table: &TableManager, pause: Duration) -> bool {
    let history = table.mvcc_store_ref().expect("MVCC table").history_store();
    let backing = history.raw_backend().await.expect("buffered version log");
    let key = RecordKey::from_slice(b"buffer-config-probe");
    backing
        .set(key.clone(), Bytes::from_static(b"v"))
        .await
        .unwrap();
    history.get(key.clone()).await.unwrap();
    tokio::time::sleep(pause).await;
    backing.remove(key.clone()).await.unwrap();
    history.get(key).await.is_ok()
}

#[tokio::test]
async fn set_reaches_the_records_at_once() {
    let repo = buffered_repo(Arc::new(InMemoryRepo::new()));
    let table = repo.get_table("items").await.unwrap();
    assert!(records_are_cached(&table, Duration::ZERO).await);

    table.set_buffer_config(&cache_off()).await.unwrap();
    assert!(!records_are_cached(&table, Duration::ZERO).await);

    table
        .set_buffer_config(&MemBufferConfig {
            max_bytes: 0,
            ..MemBufferConfig::default()
        })
        .await
        .unwrap();
    assert!(!records_are_cached(&table, Duration::ZERO).await);

    table
        .set_buffer_config(&MemBufferConfig::default())
        .await
        .unwrap();
    assert!(records_are_cached(&table, Duration::ZERO).await);
}

#[tokio::test]
async fn ttl_applies_to_the_records() {
    let repo = buffered_repo(Arc::new(InMemoryRepo::new()));
    let table = repo.get_table("items").await.unwrap();
    table
        .set_buffer_config(&MemBufferConfig {
            ttl_ms: Some(1),
            ..MemBufferConfig::default()
        })
        .await
        .unwrap();

    assert!(!records_are_cached(&table, Duration::from_millis(50)).await);
}

#[tokio::test]
async fn stored_config_reaches_the_records_on_open() {
    let backing = Arc::new(InMemoryRepo::new());
    let info = backing.store_get("__info__items").await.unwrap();
    buffer_config::save(&info, &cache_off()).await.unwrap();

    let repo = buffered_repo(backing);
    let table = repo.get_table("items").await.unwrap();

    assert!(!records_are_cached(&table, Duration::ZERO).await);
}

#[tokio::test]
async fn only_a_buffered_repository_has_something_to_configure() {
    let buffered = buffered_repo(Arc::new(InMemoryRepo::new()));
    let table = buffered.get_table("items").await.unwrap();
    assert!(table.records_are_buffered());

    let raw = RepoInstance::new(
        "raw".into(),
        BoxRepo::InMemory(Arc::new(InMemoryRepo::new())),
        vec![TableConfig::new("items")],
    );
    let table = raw.get_table("items").await.unwrap();
    assert!(!table.records_are_buffered());
}
