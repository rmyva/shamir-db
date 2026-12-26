//! Nothing of a durable commit is taken back.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use futures::StreamExt;
use serial_test::serial;
use shamir_engine_repo::index_undo::{index_undo_op, record_vector_rows, settle_index_undo};
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryRepo;
use shamir_storage::types::{KvOp, Repo};
use shamir_tx::{CommitVisibility, IndexFamily, IndexWriteOp, IsolationLevel, Provenance};
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;
use shamir_wal::WalSink;

use super::harness::*;
use crate::tx::commit::{AsyncIndexTailHook, TEST_ASYNC_INDEX_TAIL_HOOK};
use crate::tx::commit_phases::FAIL_INDEX_UNDO_TX_ID;

async fn lose_something(
    repo: crate::repo::RepoInstance,
    dir: &std::path::Path,
) -> crate::repo::RepoInstance {
    let stalled = stall(&repo, dir).await;
    insert(&repo, "filler", &InnerValue::Str("lost".into())).await;
    power_cut(repo, dir, stalled).await
}

#[tokio::test]
#[serial]
async fn entries_of_a_commit_with_a_durable_frame_survive() {
    let Fixture { dir, repo } = unique_fixture().await;
    let table = repo.get_table("t").await.unwrap();
    let value = row(&table, &[("email", "a@x")]).await;
    drop(table);
    let rid = insert(&repo, "t", &value).await;

    // Fsynced and not drained: the record is still there at the cut.
    let stalled = stall_undrained(&repo, dir.path()).await;
    // The step of the reopen alone: a replay would hide a wrong undo.
    let entries = repo.repo_wal().await.unwrap().recover().await.unwrap();
    repo.core
        .undo_unlogged_index_writes(&entries)
        .await
        .unwrap();
    let table = repo.get_table("t").await.unwrap();
    assert_eq!(owner(&table, "a@x").await, Some(rid), "undone");
    drop(table);
    insert(&repo, "filler", &InnerValue::Str("lost".into())).await;
    let repo = power_cut(repo, dir.path(), stalled).await;

    let table = repo.get_table("t").await.unwrap();
    assert_eq!(owner(&table, "a@x").await, Some(rid));
}

/// A record that outlives its truncated frame is below the floor.
#[tokio::test]
#[serial]
async fn a_record_left_over_after_truncation_undoes_nothing() {
    let Fixture { dir, repo } = unique_fixture().await;
    let table = repo.get_table("t").await.unwrap();
    let value = row(&table, &[("email", "a@x")]).await;
    let rid = insert(&repo, "t", &value).await;
    let version = repo.tx_gate().await.unwrap().last_committed();

    let mut records = Vec::new();
    let mut stream = table
        .info_store()
        .scan_prefix_stream("__index_undo__".into(), 16);
    while let Some(batch) = stream.next().await {
        records.extend(batch.unwrap());
    }
    drop(stream);
    assert_eq!(records.len(), 1, "one record of the commit");
    drain_and_truncate(&repo).await;
    assert!(!logged_versions(&repo).await.contains(&version));
    let back = records
        .into_iter()
        .map(|(key, value)| KvOp::Set(key, value));
    table.info_store().transact(back.collect()).await.unwrap();
    drop(table);

    let repo = lose_something(repo, dir.path()).await;

    let table = repo.get_table("t").await.unwrap();
    assert_eq!(owner(&table, "a@x").await, Some(rid));
}

/// A posting the commit staged was in the store already, put there by a commit
/// that is durable.
#[tokio::test]
#[serial]
async fn a_posting_another_commit_put_first_survives() {
    let Fixture { dir, repo } = fixture().await;
    let table = repo.get_table("t").await.unwrap();
    table.create_index("by_status", &["status"]).await.unwrap();
    let new = row(&table, &[("status", "new")]).await;
    let done = row(&table, &[("status", "done")]).await;
    let rid = insert(&repo, "t", &new).await;
    let (mut late, late_guard) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    assert!(table.update_tx(rid, &done, Some(&mut late)).await.unwrap());
    update(&repo, rid, &done).await;
    let version = repo.tx_gate().await.unwrap().last_committed();
    drain_and_truncate(&repo).await;
    assert!(!logged_versions(&repo).await.contains(&version));
    drop(table);

    let stalled = stall(&repo, dir.path()).await;
    repo.commit_tx(late).await.unwrap();
    drop(late_guard);
    let repo = power_cut(repo, dir.path(), stalled).await;

    let table = repo.get_table("t").await.unwrap();
    let index = index_name(&table, "by_status").await;
    let found = table
        .index_manager()
        .lookup_by_index(index, &[InnerValue::Str("done".into())])
        .await
        .unwrap();
    assert!(found.is_some_and(|rows| rows.contains(&rid)));
}

#[tokio::test]
#[serial]
async fn kept_delete_then_lost_insert_of_the_value_leaves_it_free() {
    let Fixture { dir, repo } = unique_fixture().await;
    let table = repo.get_table("t").await.unwrap();
    let value = row(&table, &[("email", "a@x")]).await;
    drop(table);
    let first = insert(&repo, "t", &value).await;
    delete(&repo, first).await;

    let stalled = stall(&repo, dir.path()).await;
    insert(&repo, "t", &value).await;
    let repo = power_cut(repo, dir.path(), stalled).await;

    let table = repo.get_table("t").await.unwrap();
    assert_eq!(owner(&table, "a@x").await, None);
}

/// The drain may make an AsyncIndex commit durable and truncate its frame
/// before the tail has written the postings.
#[tokio::test]
#[serial]
async fn async_commit_truncated_before_its_tail_keeps_its_entries() {
    let Fixture { dir, repo } = unique_fixture().await;
    let table = repo.get_table("t").await.unwrap();
    let value = row(&table, &[("email", "a@x")]).await;
    let hook = Arc::new(AsyncIndexTailHook {
        repo_name: "cut".into(),
        reached: tokio::sync::Notify::new(),
        resume: tokio::sync::Notify::new(),
        armed: AtomicBool::new(true),
    });
    assert!(TEST_ASYNC_INDEX_TAIL_HOOK.set(Arc::clone(&hook)).is_ok());

    let (mut tx, guard) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    tx.set_visibility(CommitVisibility::AsyncIndex);
    let rid = table.insert_tx(&value, Some(&mut tx)).await.unwrap();
    let mut outcome = repo.commit_tx(tx).await.unwrap();
    let tail = outcome.take_background().expect("AsyncIndex tail");
    hook.reached.notified().await;
    let version = repo.tx_gate().await.unwrap().last_committed();
    drain_and_truncate(&repo).await;
    assert!(!logged_versions(&repo).await.contains(&version));
    hook.resume.notify_one();
    tail.join().await;
    drop((guard, table));

    let repo = lose_something(repo, dir.path()).await;

    let table = repo.get_table("t").await.unwrap();
    assert_eq!(owner(&table, "a@x").await, Some(rid));
}

/// An undo stopped between two records is finished by the next one.
#[tokio::test]
async fn undo_stopped_half_way_is_finished_later() {
    let store = InMemoryRepo::new().store_get("info").await.unwrap();
    let key = bytes::Bytes::from_static(b"posting");
    let provenance = Provenance {
        family: IndexFamily::Unique,
        name_interned: 1,
        instance_epoch: 0,
    };
    for (version, value) in [(1, "first"), (2, "second")] {
        let ops = [IndexWriteOp::SetPosting {
            key: key.clone(),
            value: value.into(),
            provenance,
        }];
        let record = index_undo_op(&store, version, &ops).await.unwrap();
        let posting = KvOp::Set(key.clone().into(), value.into());
        let batch = vec![record.expect("a change"), posting];
        store.transact(batch).await.unwrap();
    }

    let stopped = Arc::clone(&store);
    let half = tokio::spawn(async move {
        let dies_at_one = |version: u64| {
            assert!(version != 1, "stopped before the second record");
            true
        };
        settle_index_undo(&stopped, &dies_at_one).await.map(drop)
    });
    assert!(half.await.is_err(), "the undo was stopped");
    let after_half = store.get(key.clone().into()).await.unwrap();
    assert_eq!(after_half.as_ref(), b"first");

    for _ in 0..2 {
        settle_index_undo(&store, &|_| true).await.unwrap();
        assert!(store.get(key.clone().into()).await.is_err());
    }
}

/// The rename's copy holds what a cut may not take from the WAL: whatever
/// owns the unique value afterwards is a row that can be read.
#[tokio::test]
#[serial]
async fn cut_after_a_rename_leaves_no_value_without_its_row() {
    let Fixture { dir, repo } = unique_fixture().await;
    let table = repo.get_table("t").await.unwrap();
    let value = row(&table, &[("email", "a@x")]).await;
    drop(table);

    let stalled = stall(&repo, dir.path()).await;
    insert(&repo, "t", &value).await;
    WalSink::wait_file_sync_paused().await;
    let group = repo.wal_group().await.unwrap();
    let synced = {
        let rename = repo.rename_table_stores("t", "u");
        tokio::pin!(rename);
        tokio::select! {
            done = &mut rename => {
                assert!(done.unwrap());
                false
            }
            _ = group.wait_sync_waiters(2) => {
                WalSink::resume_file_sync();
                assert!(rename.await.unwrap());
                true
            }
        }
    };
    let tables = vec![
        repo.table_config("u").expect("renamed table"),
        repo.table_config("filler").expect("filler"),
    ];
    // What was fsynced survives the cut.
    let stalled = if synced {
        let stalled = stall(&repo, dir.path()).await;
        insert(&repo, "filler", &InnerValue::Str("lost".into())).await;
        stalled
    } else {
        stalled
    };
    drop(group);
    let repo = power_cut_to(repo, dir.path(), stalled, tables).await;

    let table = repo.get_table("u").await.unwrap();
    match owner(&table, "a@x").await {
        Some(rid) => assert!(table.get(rid).await.is_ok(), "value without a row"),
        None => {
            let again = row(&table, &[("email", "a@x")]).await;
            try_insert(&repo, "u", &again).await.expect("value is free");
        }
    }
}

/// Without its record an AsyncIndex posting is written all the same: nothing
/// else would keep another commit off its value.
#[tokio::test]
#[serial]
async fn a_failed_undo_record_keeps_the_unique_value_taken() {
    let Fixture { dir: _dir, repo } = unique_fixture().await;
    let table = repo.get_table("t").await.unwrap();
    let value = row(&table, &[("email", "a@x")]).await;

    let (mut tx, guard) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    tx.set_visibility(CommitVisibility::AsyncIndex);
    table.insert_tx(&value, Some(&mut tx)).await.unwrap();
    FAIL_INDEX_UNDO_TX_ID.store(tx.tx_id.0, Ordering::SeqCst);
    let mut outcome = repo.commit_tx(tx).await.unwrap();
    let tail = outcome.take_background().expect("AsyncIndex tail");
    tail.join().await;
    FAIL_INDEX_UNDO_TX_ID.store(0, Ordering::SeqCst);
    drop(guard);

    let refused = try_insert(&repo, "t", &value).await;
    assert!(
        matches!(refused, Err(DbError::DuplicateKey(_))),
        "{refused:?}"
    );
}

/// Every posting goes back to its own earlier value, one named twice included;
/// vector rows recorded before stay, and a retry records nothing.
#[tokio::test]
async fn a_record_holds_the_value_before_each_posting() {
    let store = InMemoryRepo::new().store_get("info").await.unwrap();
    let provenance = Provenance {
        family: IndexFamily::Unique,
        name_interned: 1,
        instance_epoch: 0,
    };
    let set = |key: &'static str, value: &'static str| IndexWriteOp::SetPosting {
        key: key.into(),
        value: value.into(),
        provenance,
    };
    for (key, value) in [("b", "b0"), ("c", "c0")] {
        store
            .transact(vec![KvOp::Set(
                bytes::Bytes::from(key).into(),
                value.into(),
            )])
            .await
            .unwrap();
    }
    let row = RecordId([7; 16]);
    record_vector_rows(&store, 1, [row]).await.unwrap();

    let ops = [
        set("a", "a1"),
        set("c", "c1"),
        set("b", "b1"),
        set("c", "c2"),
    ];
    let mut batch = vec![index_undo_op(&store, 1, &ops).await.unwrap().unwrap()];
    for (key, value) in [("a", "a1"), ("b", "b1"), ("c", "c2")] {
        batch.push(KvOp::Set(bytes::Bytes::from(key).into(), value.into()));
    }
    store.transact(batch).await.unwrap();
    assert!(index_undo_op(&store, 1, &ops).await.unwrap().is_none());

    let undone = settle_index_undo(&store, &|_| true).await.unwrap();
    assert_eq!(undone.vectors.len(), 1);
    assert_eq!(undone.vectors[0].rows, [row]);
    let stored = |key: &'static str| store.get(bytes::Bytes::from(key).into());
    assert!(stored("a").await.is_err());
    assert_eq!(stored("b").await.unwrap().as_ref(), b"b0");
    assert_eq!(stored("c").await.unwrap().as_ref(), b"c0");
}
