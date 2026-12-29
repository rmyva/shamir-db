//! A disk repository keeps nothing acknowledged only in memory: what its
//! backing store does not hold, a killed process loses. That includes the
//! number of records, which `count` must report after any restart.

#![cfg(feature = "fjall")]

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures::StreamExt;
use shamir_engine_table::record_counter::encode_count;
use shamir_engine_table::test_support::schema_test_helpers::query_value_to_inner_tracked;
use shamir_storage::types::{AtomicCommitOutcome, RecordKey, Repo, Store};
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::{InnerValue, QueryValue};

use crate::meta::MetaKey;
use crate::repo::{BoxRepoFactory, RepoFactory, RepoInstance};
use crate::table::{TableConfig, TableManager};
use crate::tx::IsolationLevel;

/// The shutdown's internal flush budget; outer test timeouts bound hangs.
const FLUSH_BUDGET: Duration = Duration::from_secs(3600);

/// Far more than a write-back buffer drains while the calls below run.
const ROWS: usize = 6_000;

async fn indexed_table(dir: &Path) -> (RepoInstance, TableManager) {
    let repo = RepoInstance::from_factory(
        "main".into(),
        BoxRepoFactory::fjall(dir),
        vec![TableConfig::new("items")],
    )
    .await
    .unwrap();
    let table = repo.get_table("items").await.unwrap();
    let interner = table.interner().get().await.unwrap();
    let mut rows = Vec::with_capacity(ROWS);
    for i in 0..ROWS {
        let mut map = new_map();
        map.insert("v".to_string(), QueryValue::Int(i as i64));
        let (row, new_keys) =
            query_value_to_inner_tracked(&QueryValue::Map(map), interner).unwrap();
        if !new_keys.is_empty() {
            table.interner().save_new_keys(&new_keys).await.unwrap();
        }
        rows.push(row);
    }
    table.insert_many(&rows).await.unwrap();
    table.create_index("by_v", &["v"]).await.unwrap();
    (repo, table)
}

/// Keys the backing store of the table's info store holds right now.
async fn keys_in_backing(table: &TableManager) -> usize {
    let backing: Arc<dyn Store> = table
        .info_store()
        .raw_backend()
        .await
        .expect("a cached info store");
    let mut stream = backing.iter_stream(1_000);
    let mut count = 0;
    while let Some(page) = stream.next().await {
        count += page.unwrap().len();
    }
    count
}

#[tokio::test]
async fn an_index_is_in_the_backing_store_when_its_creation_returns() {
    let dir = tempfile::tempdir().unwrap();
    let (_repo, table) = indexed_table(dir.path()).await;

    let held = keys_in_backing(&table).await;
    assert!(held >= ROWS, "only {held} keys reached the backing store");
}

#[tokio::test]
async fn a_rename_right_after_an_index_keeps_its_postings() {
    let dir = tempfile::tempdir().unwrap();
    let (repo, _table) = indexed_table(dir.path()).await;

    assert!(repo.rename_table_stores("items", "renamed").await.unwrap());

    let renamed = repo.get_table("renamed").await.unwrap();
    let held = keys_in_backing(&renamed).await;
    assert!(held >= ROWS, "only {held} keys survived the rename");
}

#[tokio::test]
async fn an_atomic_batch_reaches_the_cached_reads() {
    let dir = tempfile::tempdir().unwrap();
    let repo = BoxRepoFactory::fjall(dir.path()).create().await.unwrap();
    let store = repo.store_get("__info__items").await.unwrap();
    let key = RecordKey::from_slice(b"probe");
    store
        .set(key.clone(), Bytes::from_static(b"old"))
        .await
        .unwrap();
    assert_eq!(
        store.get(key.clone()).await.unwrap(),
        Bytes::from_static(b"old")
    );

    repo.validate_repo_wide_atomic_batch("app/main").unwrap();
    let mut batch = repo.begin_atomic_batch().await.unwrap();
    batch
        .set("__info__items", key.clone(), Bytes::from_static(b"new"))
        .unwrap();
    assert!(matches!(
        batch.commit().await.unwrap(),
        AtomicCommitOutcome::Committed
    ));

    assert_eq!(store.get(key).await.unwrap(), Bytes::from_static(b"new"));
}

#[test]
fn a_cloned_raw_factory_stays_raw() {
    let raw = BoxRepoFactory::fjall_raw("unused");
    assert!(matches!(raw.clone(), BoxRepoFactory::Fjall(_)));
}

/// Open `dir`; a previous instance must have gone through [`abandon`].
async fn open_items(dir: &Path) -> (RepoInstance, TableManager) {
    let repo = RepoInstance::from_factory(
        "main".into(),
        BoxRepoFactory::fjall(dir),
        vec![TableConfig::new("items")],
    )
    .await
    .expect("open");
    let table = repo.get_table("items").await.unwrap();
    (repo, table)
}

/// Let go of `dir` without flushing or sealing anything.
async fn abandon(repo: RepoInstance, table: TableManager) {
    let journal = repo.changefeed().await.unwrap();
    journal.feed.shutdown_and_wait().await.unwrap();
    drop((journal, table));
    repo.close_for_reopen().await;
}

async fn commit_rows(repo: &RepoInstance, table: &TableManager, rows: usize) -> Vec<RecordId> {
    let (mut tx, _snapshot) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    let mut ids = Vec::with_capacity(rows);
    for i in 0..rows {
        let row = InnerValue::Str(format!("row {i}"));
        ids.push(table.insert_tx(&row, Some(&mut tx)).await.unwrap());
    }
    repo.commit_tx(tx).await.unwrap();
    ids
}

#[tokio::test]
async fn a_clean_shutdown_stores_the_count() {
    let dir = tempfile::tempdir().unwrap();
    let (repo, table) = open_items(dir.path()).await;
    commit_rows(&repo, &table, 3).await;
    tokio::time::timeout(Duration::from_secs(120), repo.shutdown_clean(FLUSH_BUDGET))
        .await
        .expect("shutdown stage: count persistence")
        .unwrap();
    abandon(repo, table).await;

    let (_repo, table) = open_items(dir.path()).await;
    // Stored, not counted again.
    assert!(table.counter().is_exact().await.unwrap());
    assert_eq!(table.counter().get().await.unwrap(), 3);
    assert_eq!(table.count().await.unwrap(), 3);
}

#[tokio::test]
async fn a_killed_process_leaves_an_exact_count() {
    let dir = tempfile::tempdir().unwrap();
    let (repo, table) = open_items(dir.path()).await;
    let ids = commit_rows(&repo, &table, 3).await;
    abandon(repo, table).await;

    let (repo, table) = open_items(dir.path()).await;
    assert!(!table.counter().is_exact().await.unwrap());
    assert!(!table.is_proven_empty().await.unwrap());
    let report = table.verify().await.unwrap();
    assert!(!report.counter_exact);
    assert!(report.is_healthy());

    // A delete before the first count: the raw counter cannot hold it.
    let (mut tx, _snapshot) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    assert!(table.delete_tx(ids[0], Some(&mut tx)).await.unwrap());
    repo.commit_tx(tx).await.unwrap();
    assert_eq!(table.count().await.unwrap(), 2);
    assert!(table.counter().is_exact().await.unwrap());

    commit_rows(&repo, &table, 1).await;
    assert_eq!(table.count().await.unwrap(), 3);
}

#[tokio::test]
async fn a_rolled_back_transaction_is_not_counted() {
    let dir = tempfile::tempdir().unwrap();
    let (repo, table) = open_items(dir.path()).await;
    commit_rows(&repo, &table, 2).await;
    {
        let (mut tx, _snapshot) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
        let row = InnerValue::Str("abandoned".into());
        table.insert_tx(&row, Some(&mut tx)).await.unwrap();
    }
    assert_eq!(table.count().await.unwrap(), 2);
    abandon(repo, table).await;

    let (_repo, table) = open_items(dir.path()).await;
    assert_eq!(table.count().await.unwrap(), 2);
}

/// A directory written by an earlier release: a count with no stamp.
#[tokio::test]
async fn a_stored_count_without_a_stamp_is_not_believed() {
    let dir = tempfile::tempdir().unwrap();
    let (repo, table) = open_items(dir.path()).await;
    commit_rows(&repo, &table, 3).await;
    tokio::time::timeout(Duration::from_secs(120), repo.shutdown_clean(FLUSH_BUDGET))
        .await
        .expect("shutdown stage: unstamped count recovery")
        .unwrap();
    let info = table.info_store();
    let key = |k: MetaKey| RecordKey::from_slice(k.as_record_id().as_bytes());
    info.set(key(MetaKey::Count), encode_count(999).unwrap())
        .await
        .unwrap();
    info.remove(key(MetaKey::CountEpoch)).await.unwrap();
    abandon(repo, table).await;

    let (_repo, table) = open_items(dir.path()).await;
    assert_eq!(table.count().await.unwrap(), 3);
}

/// A flush in the middle of a life certifies the counts of that moment only.
#[tokio::test]
async fn writes_after_a_flush_void_its_counts() {
    let dir = tempfile::tempdir().unwrap();
    let (repo, table) = open_items(dir.path()).await;
    commit_rows(&repo, &table, 2).await;
    tokio::time::timeout(Duration::from_secs(120), repo.shutdown_clean(FLUSH_BUDGET))
        .await
        .expect("shutdown stage: invalidate flushed counts")
        .unwrap();
    commit_rows(&repo, &table, 2).await;
    abandon(repo, table).await;

    let (_repo, table) = open_items(dir.path()).await;
    assert_eq!(table.count().await.unwrap(), 4);
}

/// Storing the counts is optional; it must not spend the shutdown budget
/// waiting for whoever holds the write domain.
#[tokio::test]
async fn a_held_write_domain_does_not_hold_up_a_shutdown() {
    let dir = tempfile::tempdir().unwrap();
    let (repo, table) = open_items(dir.path()).await;
    commit_rows(&repo, &table, 3).await;
    let permit = repo.write_domain().admit().await.unwrap();
    // Only a wait for `permit` can take this long.
    tokio::time::timeout(Duration::from_secs(120), repo.shutdown_clean(FLUSH_BUDGET))
        .await
        .expect("the shutdown waits for the write domain")
        .unwrap();
    drop(permit);
    abandon(repo, table).await;

    let (_repo, table) = open_items(dir.path()).await;
    assert_eq!(table.count().await.unwrap(), 3);
}
