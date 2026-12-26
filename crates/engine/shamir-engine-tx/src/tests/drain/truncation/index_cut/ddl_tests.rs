//! Index changes made from rows, or removing an index, wait for the WAL: no
//! undo record covers them.

use serial_test::serial;
use shamir_wal::WalSink;

use super::harness::*;

/// CREATE INDEX reads rows whose frames may be unsynced.
#[tokio::test]
#[serial]
async fn index_build_waits_for_the_wal_fsync() {
    let Fixture { dir, repo } = fixture().await;
    let table = repo.get_table("t").await.unwrap();
    let value = row(&table, &[("email", "a@x")]).await;

    let _stalled = stall(&repo, dir.path()).await;
    insert(&repo, "t", &value).await;
    WalSink::wait_file_sync_paused().await;
    let group = repo.wal_group().await.unwrap();
    let build = table.create_unique_index("by_email", &["email"]);
    tokio::pin!(build);
    tokio::select! {
        done = &mut build => panic!("postings before the WAL fsync: {done:?}"),
        _ = group.wait_sync_waiters(2) => {}
    }
    WalSink::resume_file_sync();
    build.await.unwrap();
}

/// A record of an earlier commit must never be undone into a dropped index or
/// into a later one of the same name.
#[tokio::test]
#[serial]
async fn index_drop_waits_for_the_wal_fsync() {
    let Fixture { dir, repo } = unique_fixture().await;
    let table = repo.get_table("t").await.unwrap();
    let value = row(&table, &[("email", "a@x")]).await;
    let rid = insert(&repo, "t", &value).await;

    let _stalled = stall(&repo, dir.path()).await;
    delete(&repo, rid).await;
    WalSink::wait_file_sync_paused().await;
    let group = repo.wal_group().await.unwrap();
    let dropping = table.drop_unique_index("by_email", None);
    tokio::pin!(dropping);
    tokio::select! {
        done = &mut dropping => panic!("dropped before the WAL fsync: {done:?}"),
        _ = group.wait_sync_waiters(2) => {}
    }
    WalSink::resume_file_sync();
    assert!(dropping.await.unwrap());
}

/// RENAME drains rows to the history and copies the index entries.
#[tokio::test]
#[serial]
async fn table_rename_waits_for_the_wal_fsync() {
    let Fixture { dir, repo } = unique_fixture().await;
    let table = repo.get_table("t").await.unwrap();
    let value = row(&table, &[("email", "a@x")]).await;
    drop(table);

    let _stalled = stall(&repo, dir.path()).await;
    insert(&repo, "t", &value).await;
    WalSink::wait_file_sync_paused().await;
    let group = repo.wal_group().await.unwrap();
    let rename = repo.rename_table_stores("t", "u");
    tokio::pin!(rename);
    tokio::select! {
        done = &mut rename => panic!("renamed before the WAL fsync: {done:?}"),
        _ = group.wait_sync_waiters(2) => {}
    }
    WalSink::resume_file_sync();
    assert!(rename.await.unwrap());
}
