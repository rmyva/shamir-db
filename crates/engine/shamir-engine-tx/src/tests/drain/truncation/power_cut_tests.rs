//! The store must not hold durably a row whose WAL frame a power cut can
//! still take: such a row is absent after the reopen and returns once later
//! commits raise the visible version over it.

use std::sync::Arc;

use serial_test::serial;
use shamir_tx::IsolationLevel;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;
use shamir_wal::{WalGroupCommit, WalSink};

use super::truncation_tests::reopen_disk_repo;
use crate::meta::recovery_marker::save_last_committed;
use crate::repo::{BoxRepoFactory, RepoInstance};
use crate::table::TableConfig;

async fn commit_one(repo: &RepoInstance, value: &str) -> RecordId {
    let table = repo.get_table("t").await.unwrap();
    let (mut tx, _guard) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    let rid = table
        .insert_tx(&InnerValue::Str(value.into()), Some(&mut tx))
        .await
        .unwrap();
    repo.commit_tx(tx).await.unwrap();
    rid
}

/// A repository with one durable commit; from here on no WAL fsync completes
/// until `WalSink::resume_file_sync`.
async fn repo_with_stuck_wal(path: &std::path::Path) -> (RepoInstance, Arc<WalGroupCommit>) {
    let repo = RepoInstance::from_factory(
        "cut".into(),
        BoxRepoFactory::fjall_raw(path.to_path_buf()),
        vec![TableConfig::new("t")],
    )
    .await
    .unwrap();
    repo.disable_background_drainer_for_test();
    commit_one(&repo, "a").await;
    repo.drainer().drain_all(&repo.core).await.unwrap();
    let group = repo.wal_group().await.unwrap();
    WalSink::arm_pause_next_file_sync();
    (repo, group)
}

#[tokio::test]
#[serial]
async fn lost_write_stays_lost_after_later_commits() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("cut");
    let segment = dir.path().join("cut.shamirwal").join("00000000.wal");

    let (repo, group) = repo_with_stuck_wal(&path).await;
    let gate = repo.tx_gate().await.unwrap();
    let kept = gate.last_committed();
    let synced_len = std::fs::metadata(&segment).unwrap().len();

    let lost = commit_one(&repo, "b").await;
    // The WAL's own timer is now parked in its fsync.
    WalSink::wait_file_sync_paused().await;
    {
        // Either the drain stores the row without the WAL, or it joins the
        // parked fsync as its second waiter.
        let drainer = repo.drainer();
        let drain = drainer.drain_all(&repo.core);
        tokio::pin!(drain);
        tokio::select! {
            done = &mut drain => { done.unwrap(); }
            _ = group.wait_sync_waiters(2) => {}
        }
    }
    // The cut: the store keeps what it has, the recovery marker is the older
    // one, the unsynced WAL tail is gone.
    let info = repo.tx_info_store().await.unwrap();
    save_last_committed(&info, kept).await.unwrap();
    drop((info, gate, group, repo));
    std::fs::OpenOptions::new()
        .write(true)
        .open(&segment)
        .unwrap()
        .set_len(synced_len)
        .unwrap();

    let repo = reopen_disk_repo("cut", path, vec![TableConfig::new("t")]).await;
    let table = repo.get_table("t").await.unwrap();
    assert!(
        table.get(lost).await.is_err(),
        "the unsynced commit is lost"
    );
    commit_one(&repo, "c").await;
    commit_one(&repo, "d").await;
    assert!(
        table.get(lost).await.is_err(),
        "a write found lost came back"
    );
}

#[tokio::test]
#[serial]
async fn background_drain_waits_for_the_wal_fsync() {
    let dir = tempfile::tempdir().unwrap();
    let (repo, group) = repo_with_stuck_wal(&dir.path().join("cut")).await;
    let gate = repo.tx_gate().await.unwrap();
    let durable = gate.durable_watermark();

    commit_one(&repo, "b").await;
    WalSink::wait_file_sync_paused().await;
    let demands = group.instance_sync_calls();
    let drainer = repo.drainer();
    assert_eq!(drainer.drain_passive_for_test(&repo.core).await.unwrap(), 0);
    assert_eq!(gate.durable_watermark(), durable);
    assert_eq!(
        group.instance_sync_calls(),
        demands,
        "a background pass asks for no fsync"
    );

    WalSink::resume_file_sync();
    group.sync_now().await.unwrap();
    assert_eq!(drainer.drain_passive_for_test(&repo.core).await.unwrap(), 1);
    assert_eq!(gate.durable_watermark(), gate.last_committed());
}

/// The commit timestamp of a row is stable across a drain + reopen: the
/// store pins it from its own clock at commit (`set_test_now`), the drain
/// materializes it durably in `history` (with the ack-path stamp, not the
/// drain time), and the reopened store still reads the row exactly at that
/// timestamp and not one millisecond before.
#[tokio::test]
#[serial]
async fn commit_timestamp_survives_drain_and_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("clock");

    let repo = RepoInstance::from_factory(
        "clock".into(),
        BoxRepoFactory::fjall_raw(path.clone()),
        vec![TableConfig::new("t")],
    )
    .await
    .unwrap();
    repo.disable_background_drainer_for_test();
    let table = repo.get_table("t").await.unwrap();
    let mvcc = table.mvcc_store_ref().unwrap().clone();

    mvcc.set_test_now(5000);
    let rid = commit_one(&repo, "clocked").await;

    assert_eq!(
        mvcc.version_at_or_before_ts(4_999).await.unwrap(),
        None,
        "no version at ts 4999"
    );
    let version = mvcc
        .version_at_or_before_ts(5_000)
        .await
        .unwrap()
        .expect("the commit is visible at ts 5000");
    let at_5000 = mvcc.get_at(rid.as_bytes(), version).await.unwrap();
    let latest = table.get(rid).await.unwrap();
    assert!(
        matches!(&latest, InnerValue::Str(s) if s == "clocked"),
        "the committed row reads back: {latest:?}"
    );
    assert!(at_5000.is_some(), "the row must exist at its commit stamp");

    repo.drainer().drain_all(&repo.core).await.unwrap();
    drop((mvcc, table, repo));
    let repo = reopen_disk_repo("clock", path, vec![TableConfig::new("t")]).await;
    let table = repo.get_table("t").await.unwrap();
    let mvcc = table.mvcc_store_ref().unwrap().clone();
    assert_eq!(
        mvcc.version_at_or_before_ts(4_999).await.unwrap(),
        None,
        "after reopen: still absent one millis before the stamp"
    );
    let version = mvcc
        .version_at_or_before_ts(5_000)
        .await
        .unwrap()
        .expect("after reopen: the commit is visible at ts 5000");
    let reopened = mvcc.get_at(rid.as_bytes(), version).await.unwrap();
    assert_eq!(
        reopened, at_5000,
        "after reopen the row is visible exactly at its commit stamp"
    );
}

#[tokio::test]
#[serial]
async fn a_rename_waits_for_the_wal_fsync() {
    let dir = tempfile::tempdir().unwrap();
    let (repo, group) = repo_with_stuck_wal(&dir.path().join("cut")).await;
    let rid = commit_one(&repo, "b").await;
    WalSink::wait_file_sync_paused().await;
    {
        let rename = repo.rename_table_stores("t", "u");
        tokio::pin!(rename);
        tokio::select! {
            done = &mut rename => panic!("the rename stored rows ahead of the WAL: {done:?}"),
            _ = group.wait_sync_waiters(2) => {}
        }
        WalSink::resume_file_sync();
        assert!(rename.await.unwrap());
    }
    let renamed = repo.get_table("u").await.unwrap();
    assert!(renamed.get(rid).await.is_ok());
}
