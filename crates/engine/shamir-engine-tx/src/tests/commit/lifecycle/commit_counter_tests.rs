//! The record counter equals the number of records after every interleaving of
//! `Snapshot` commits that touch one record, and of a commit with the first
//! count of its table.

use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

use shamir_storage::storage_in_memory::InMemoryRepo;
use shamir_tx::IsolationLevel;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;
use tokio::sync::Notify;

use crate::repo::repo_types::BoxRepo;
use crate::repo::RepoInstance;
use crate::table::TableConfig;
use crate::table::TableManager;
use crate::tx::commit::{PostWalPrePublishHook, TEST_POST_WAL_PRE_PUBLISH_HOOK};
use crate::tx::TxContext;

fn value(text: &str) -> InnerValue {
    InnerValue::Str(text.into())
}

/// A table holding two records.
async fn two_records(name: &str) -> (RepoInstance, TableManager, RecordId) {
    let store = Arc::new(InMemoryRepo::new());
    let repo = RepoInstance::new(name.into(), BoxRepo::InMemory(store), Vec::new());
    repo.add_table_for_test(TableConfig::new("t"));
    let table = repo.get_table("t").await.unwrap();
    let rid = table.insert(&value("contested")).await.unwrap();
    table.insert(&value("bystander")).await.unwrap();
    (repo, table, rid)
}

async fn begin(repo: &RepoInstance) -> (TxContext, crate::tx::SnapshotGuard) {
    repo.begin_tx(IsolationLevel::Snapshot).await.unwrap()
}

async fn delete(table: &TableManager, rid: RecordId, tx: &mut TxContext) {
    assert!(table.delete_tx(rid, Some(tx)).await.unwrap());
}

async fn update(table: &TableManager, rid: RecordId, tx: &mut TxContext) {
    table
        .update_tx(rid, &value("updated"), Some(tx))
        .await
        .unwrap();
}

#[tokio::test]
async fn two_deletes_of_one_record_subtract_once() {
    let (repo, table, rid) = two_records("delete_delete").await;
    let (mut first, _first_guard) = begin(&repo).await;
    let (mut second, _second_guard) = begin(&repo).await;
    delete(&table, rid, &mut first).await;
    delete(&table, rid, &mut second).await;

    repo.commit_tx(first).await.unwrap();
    repo.commit_tx(second).await.unwrap();

    assert_eq!(table.count().await.unwrap(), 1);
}

#[tokio::test]
async fn an_update_after_a_concurrent_delete_counts_the_record_again() {
    let (repo, table, rid) = two_records("delete_update").await;
    let (mut remover, _remover_guard) = begin(&repo).await;
    let (mut writer, _writer_guard) = begin(&repo).await;
    delete(&table, rid, &mut remover).await;
    update(&table, rid, &mut writer).await;

    repo.commit_tx(remover).await.unwrap();
    repo.commit_tx(writer).await.unwrap();

    assert!(table.get(rid).await.is_ok(), "the last writer wins");
    assert_eq!(table.count().await.unwrap(), 2);
}

#[tokio::test]
async fn a_delete_after_a_concurrent_update_subtracts_once() {
    let (repo, table, rid) = two_records("update_delete").await;
    let (mut writer, _writer_guard) = begin(&repo).await;
    let (mut remover, _remover_guard) = begin(&repo).await;
    update(&table, rid, &mut writer).await;
    delete(&table, rid, &mut remover).await;

    repo.commit_tx(writer).await.unwrap();
    repo.commit_tx(remover).await.unwrap();

    assert_eq!(table.count().await.unwrap(), 1);
}

/// Delete, update and delete again, each from the same snapshot.
#[tokio::test]
async fn a_record_removed_brought_back_and_removed_counts_once() {
    let (repo, table, rid) = two_records("delete_update_delete").await;
    let (mut first, _first_guard) = begin(&repo).await;
    let (mut second, _second_guard) = begin(&repo).await;
    let (mut third, _third_guard) = begin(&repo).await;
    delete(&table, rid, &mut first).await;
    update(&table, rid, &mut second).await;
    delete(&table, rid, &mut third).await;

    repo.commit_tx(first).await.unwrap();
    repo.commit_tx(second).await.unwrap();
    repo.commit_tx(third).await.unwrap();

    assert!(table.get(rid).await.is_err());
    assert_eq!(table.count().await.unwrap(), 1);
}

/// The commits publish in whatever order the runtime gives them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parallel_deletes_of_one_record_subtract_once() {
    let (repo, table, rid) = two_records("parallel_delete").await;
    let mut transactions = Vec::new();
    for _ in 0..16 {
        let (mut tx, guard) = begin(&repo).await;
        delete(&table, rid, &mut tx).await;
        transactions.push((tx, guard));
    }

    let commits: Vec<_> = transactions
        .into_iter()
        .map(|(tx, guard)| {
            let repo = repo.clone();
            tokio::spawn(async move {
                repo.commit_tx(tx).await.unwrap();
                drop(guard);
            })
        })
        .collect();
    for commit in commits {
        commit.await.unwrap();
    }

    assert_eq!(table.count().await.unwrap(), 1);
}

/// A commit parked with its row applied and its count not yet: the first count
/// of the table must not keep a scan that the count is then added to.
#[tokio::test]
async fn a_count_taken_inside_a_commit_does_not_count_its_row_twice() {
    let (repo, table, _rid) = two_records("count_in_commit").await;
    let hook = Arc::new(PostWalPrePublishHook {
        repo_name: "count_in_commit".into(),
        pre_wal: AtomicBool::new(false),
        after_counter: AtomicBool::new(false),
        fail_orphan_markers: AtomicBool::new(false),
        panic_after_resume: AtomicBool::new(false),
        panic_resume: Notify::new(),
        reached: Notify::new(),
        resume: Notify::new(),
        armed: AtomicBool::new(true),
    });
    TEST_POST_WAL_PRE_PUBLISH_HOOK
        .set(Arc::clone(&hook))
        .ok()
        .expect("one hook per test process");

    let (mut tx, _guard) = begin(&repo).await;
    table
        .insert_tx(&value("third"), Some(&mut tx))
        .await
        .unwrap();
    let owned = repo.clone();
    let commit = tokio::spawn(async move { owned.commit_tx(tx).await.map(drop) });
    hook.reached.notified().await;

    table.counter().invalidate().await.unwrap();
    let counting = table.clone();
    let mut count = tokio::spawn(async move { counting.count().await.unwrap() });
    // It waits for the commit; let it run as far as it can first.
    let early = tokio::time::timeout(Duration::from_millis(200), &mut count).await;

    hook.resume.notify_one();
    commit.await.unwrap().unwrap();
    if early.is_err() {
        assert_eq!(count.await.unwrap(), 3);
    }
    assert_eq!(table.count().await.unwrap(), 3);
}
