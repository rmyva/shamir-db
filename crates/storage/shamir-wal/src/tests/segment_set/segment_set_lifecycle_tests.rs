use std::sync::Arc;

use shamir_types::types::record_id::RecordId;
use tempfile::TempDir;

use crate::segment_set::SegmentSet;
use crate::wal_entry_v2::{WalEntryV2, WalOpV2};

fn entry(txn_id: u64, commit_version: u64) -> WalEntryV2 {
    let mut rid = [0u8; 16];
    rid[15] = txn_id as u8;
    WalEntryV2::new(
        txn_id,
        7,
        vec![WalOpV2::Delete {
            table_id_interned: 7,
            rid: RecordId(rid),
        }],
    )
    .with_commit_version(commit_version)
}

async fn rolled_back_successor(dir: &TempDir) -> SegmentSet {
    let set = SegmentSet::open(dir.path().to_path_buf(), u64::MAX)
        .await
        .unwrap();
    set.append_batch(vec![entry(10, 10).encode().unwrap()], 10)
        .await
        .unwrap();
    set.active_segment_for_test()
        .inject_partial_write_failure(7);
    set.append_batch(vec![entry(11, 11).encode().unwrap()], 11)
        .await
        .unwrap();
    set
}

#[tokio::test]
async fn rolled_back_v11_does_not_keep_v10_past_its_retention_bound() {
    let live_dir = TempDir::new().unwrap();
    let live = rolled_back_successor(&live_dir).await;
    assert_eq!(live.backup_bounds(), (0, 1, Some(10)));
    assert_eq!(
        live.replay()
            .await
            .unwrap()
            .iter()
            .map(|wal_entry| wal_entry.commit_version)
            .collect::<Vec<_>>(),
        vec![10, 11]
    );
    assert!(live.has_truncatable(10));
    assert!(live.sealed_bytes_between(10, 10) > 0);
    assert_eq!(live.truncation_lag_versions(10), 0);
    assert_eq!(live.truncate_below(10).await.unwrap(), 1);
    assert!(!live_dir.path().join("00000000.wal").exists());
    assert_eq!(live.backup_bounds(), (1, 1, Some(11)));
    assert_eq!(
        live.replay()
            .await
            .unwrap()
            .iter()
            .map(|wal_entry| wal_entry.commit_version)
            .collect::<Vec<_>>(),
        vec![11]
    );

    let reopen_dir = TempDir::new().unwrap();
    drop(rolled_back_successor(&reopen_dir).await);
    let reopened = SegmentSet::open(reopen_dir.path().to_path_buf(), u64::MAX)
        .await
        .unwrap();
    assert_eq!(reopened.backup_bounds(), (0, 1, Some(10)));
    assert_eq!(
        reopened
            .replay()
            .await
            .unwrap()
            .iter()
            .map(|wal_entry| wal_entry.commit_version)
            .collect::<Vec<_>>(),
        vec![10, 11]
    );
    assert!(reopened.has_truncatable(10));
    assert!(reopened.sealed_bytes_between(10, 10) > 0);
    assert_eq!(reopened.truncation_lag_versions(10), 0);
    assert_eq!(reopened.truncate_below(10).await.unwrap(), 1);
    assert!(!reopen_dir.path().join("00000000.wal").exists());
    assert_eq!(reopened.backup_bounds(), (1, 1, Some(11)));
    assert_eq!(
        reopened
            .replay()
            .await
            .unwrap()
            .iter()
            .map(|wal_entry| wal_entry.commit_version)
            .collect::<Vec<_>>(),
        vec![11]
    );
}

#[tokio::test]
async fn rv_wal_67475c86_unlink_failure_continues_and_retries_pending_path() {
    let dir = TempDir::new().unwrap();
    let set = SegmentSet::open(dir.path().to_path_buf(), 1).await.unwrap();
    for version in 1..=3 {
        set.append_batch(vec![entry(version, version).encode().unwrap()], version)
            .await
            .unwrap();
    }
    set.inject_truncate_failure(1);
    let error = set.truncate_below(3).await.unwrap_err();
    let shamir_storage::error::DbError::Io(ref io) = error else {
        panic!("expected typed I/O error: {error}");
    };
    assert_eq!(io.kind(), std::io::ErrorKind::PermissionDenied);
    assert!(error.to_string().contains("2 deleted, 1 failed"));
    assert!(!dir.path().join("00000000.wal").exists());
    assert!(dir.path().join("00000001.wal").exists());
    assert!(dir.path().join("00000001.meta").exists());
    assert!(!dir.path().join("00000002.wal").exists());
    assert_eq!(
        set.segment_count(),
        1,
        "published prefix leaves only active live"
    );
    assert_eq!(set.backup_bounds(), (3, 3, None));
    assert!(
        set.has_truncatable(3),
        "failed physical unlink stays pending"
    );
    assert_eq!(set.truncation_lag_versions(3), 0);
    assert_eq!(set.sealed_bytes_between(1, 3), 0);
    let failed_bytes = std::fs::metadata(dir.path().join("00000001.wal"))
        .unwrap()
        .len();
    assert_eq!(set.sealed_retained_bytes().await.unwrap(), failed_bytes);
    assert!(set.replay().await.unwrap().is_empty());

    assert_eq!(set.truncate_below(3).await.unwrap(), 1);
    assert!(!dir.path().join("00000001.wal").exists());
    assert_eq!(set.segment_count(), 1);
    assert!(!set.has_truncatable(3));
    drop(set);

    let reopened = SegmentSet::open(dir.path().to_path_buf(), 1).await.unwrap();
    assert_eq!(reopened.backup_bounds(), (3, 3, None));
    assert_eq!(reopened.segment_count(), 1);
    assert_eq!(reopened.sealed_retained_bytes().await.unwrap(), 0);
    assert!(reopened.replay().await.unwrap().is_empty());
    assert_eq!(reopened.truncate_below(3).await.unwrap(), 0);
}

#[tokio::test]
async fn rv_wal_67475c86_cancelled_unlink_reconciles_before_next_truncator() {
    let dir = TempDir::new().unwrap();
    let set = Arc::new(SegmentSet::open(dir.path().to_path_buf(), 1).await.unwrap());
    for version in 1..=3 {
        set.append_batch(vec![entry(version, version).encode().unwrap()], version)
            .await
            .unwrap();
    }
    set.inject_truncate_failure(1);
    let (entered, resume) = set.pause_next_truncate();
    let worker = Arc::clone(&set);
    let task = tokio::spawn(async move { worker.truncate_below(3).await });
    entered.await.unwrap();
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());

    // The detached first pass owns the gate. Preserve a real concurrent retry:
    // It waits behind the failed pass; the first pass still deletes seq 0 and
    // seq 2, then this pass removes the one failed pending unlink (seq 1).
    let worker = Arc::clone(&set);
    let retry = tokio::spawn(async move { worker.truncate_below(3).await });
    resume.send(()).unwrap();
    assert_eq!(retry.await.unwrap().unwrap(), 1);
    assert!(!set.has_truncatable(3));
    assert_eq!(set.sealed_retained_bytes().await.unwrap(), 0);
    assert!(set.replay().await.unwrap().is_empty());
}

#[tokio::test]
async fn replay_waits_for_truncation_and_reads_only_the_published_live_suffix() {
    let dir = TempDir::new().unwrap();
    let set = Arc::new(SegmentSet::open(dir.path().to_path_buf(), 1).await.unwrap());
    for version in 1..=3 {
        set.append_batch(vec![entry(version, version).encode().unwrap()], version)
            .await
            .unwrap();
    }

    let (entered, resume) = set.pause_next_truncate();
    let truncating = Arc::clone(&set);
    let truncate = tokio::spawn(async move { truncating.truncate_below(2).await });
    entered.await.unwrap();

    let (replay_waiting_tx, replay_waiting_rx) = tokio::sync::oneshot::channel();
    let replaying = Arc::clone(&set);
    let replay = tokio::spawn(async move {
        let mut replay_future = Box::pin(replaying.replay());
        let mut replay_waiting_tx = Some(replay_waiting_tx);
        std::future::poll_fn(move |context| {
            match std::future::Future::poll(replay_future.as_mut(), context) {
                std::task::Poll::Pending => {
                    if let Some(sender) = replay_waiting_tx.take() {
                        let _ = sender.send(());
                    }
                    std::task::Poll::Pending
                }
                std::task::Poll::Ready(result) => std::task::Poll::Ready(result),
            }
        })
        .await
    });
    replay_waiting_rx.await.unwrap();

    // The replay future was polled and blocked on the held truncation gate.
    resume.send(()).unwrap();
    assert_eq!(truncate.await.unwrap().unwrap(), 2);
    assert_eq!(
        replay
            .await
            .unwrap()
            .unwrap()
            .iter()
            .map(|entry| entry.commit_version)
            .collect::<Vec<_>>(),
        vec![3]
    );
}

#[tokio::test]
async fn pinned_front_segment_blocks_later_eligible_segments_and_accounting() {
    let dir = TempDir::new().unwrap();
    let set = SegmentSet::open(dir.path().to_path_buf(), 1).await.unwrap();
    for (txn_id, version) in [(1, 0), (2, 2), (3, 3)] {
        set.append_batch(vec![entry(txn_id, version).encode().unwrap()], version)
            .await
            .unwrap();
    }

    assert!(!set.has_truncatable(u64::MAX));
    assert_eq!(set.truncation_lag_versions(u64::MAX), 0);
    assert_eq!(set.sealed_bytes_between(1, u64::MAX), 0);
    assert_eq!(set.truncate_below(u64::MAX).await.unwrap(), 0);
    assert!(set.sealed_retained_bytes().await.unwrap() > 0);
    drop(set);

    let reopened = SegmentSet::open(dir.path().to_path_buf(), 1).await.unwrap();
    assert!(!reopened.has_truncatable(u64::MAX));
    assert_eq!(reopened.truncation_lag_versions(u64::MAX), 0);
    assert_eq!(reopened.sealed_bytes_between(1, u64::MAX), 0);
    assert_eq!(reopened.truncate_below(u64::MAX).await.unwrap(), 0);
    assert!(reopened.sealed_retained_bytes().await.unwrap() > 0);
    assert_eq!(
        reopened
            .replay()
            .await
            .unwrap()
            .iter()
            .map(|entry| entry.commit_version)
            .collect::<Vec<_>>(),
        vec![0, 2, 3]
    );
}

#[tokio::test]
async fn above_ceiling_blocks_until_the_joint_prefix_is_eligible() {
    let dir = TempDir::new().unwrap();
    let set = SegmentSet::open(dir.path().to_path_buf(), 1).await.unwrap();
    for (txn_id, version) in [(1, 10), (2, 2), (3, 11)] {
        set.append_batch(vec![entry(txn_id, version).encode().unwrap()], version)
            .await
            .unwrap();
    }

    assert!(!set.has_truncatable(5));
    assert_eq!(set.truncation_lag_versions(5), 0);
    assert_eq!(set.sealed_bytes_between(1, 5), 0);
    assert_eq!(set.truncate_below(5).await.unwrap(), 0);
    assert!(set.has_truncatable(10));
    assert_eq!(set.truncate_below(10).await.unwrap(), 2);
    assert!(!set.has_truncatable(10));
    assert_eq!(set.segment_count(), 2);
    assert_eq!(
        set.replay().await.unwrap()[0].commit_version,
        11,
        "the over-ceiling segment remains live after the eligible prefix is removed"
    );
}

#[tokio::test]
async fn crossing_segment_ranges_require_joint_prefix_safety() {
    let wmt4_dir = TempDir::new().unwrap();
    let wmt4 = SegmentSet::open(wmt4_dir.path().to_path_buf(), 1)
        .await
        .unwrap();
    for batch in [[103, 105], [104, 106]] {
        wmt4.append_batch(
            batch
                .into_iter()
                .map(|version| entry(version, version).encode().unwrap())
                .collect(),
            batch[1],
        )
        .await
        .unwrap();
    }
    assert_eq!(wmt4.backup_bounds(), (0, 2, Some(103)));
    drop(wmt4);

    // Reopen reads WMT4's persisted range. The first crossing ceiling is not
    // safe; at 106 the jointly eligible prefix includes both sealed segments.
    let wmt4 = SegmentSet::open(wmt4_dir.path().to_path_buf(), 1)
        .await
        .unwrap();
    assert_eq!(wmt4.backup_bounds(), (0, 2, Some(103)));
    assert!(!wmt4.has_truncatable(105));
    assert_eq!(wmt4.sealed_bytes_between(1, 105), 0);
    assert_eq!(wmt4.truncate_below(105).await.unwrap(), 0);
    assert!(wmt4.has_truncatable(106));
    assert!(wmt4.sealed_bytes_between(1, 106) > 0);
    assert_eq!(
        wmt4.sealed_bytes_between(106, 106),
        wmt4.sealed_retained_bytes().await.unwrap()
    );
    assert_eq!(wmt4.truncate_below(106).await.unwrap(), 2);
    assert_eq!(wmt4.segment_count(), 1);
    assert!(wmt4.replay().await.unwrap().is_empty());
    drop(wmt4);
    let wmt4_reopened = SegmentSet::open(wmt4_dir.path().to_path_buf(), 1)
        .await
        .unwrap();
    assert_eq!(wmt4_reopened.truncate_below(u64::MAX).await.unwrap(), 0);

    let wmt3_dir = TempDir::new().unwrap();
    let wmt3 = SegmentSet::open(wmt3_dir.path().to_path_buf(), 1)
        .await
        .unwrap();
    for batch in [[103, 105], [104, 106]] {
        wmt3.append_batch(
            batch
                .into_iter()
                .map(|version| entry(version, version).encode().unwrap())
                .collect(),
            batch[1],
        )
        .await
        .unwrap();
    }
    drop(wmt3);

    // Replace only the sidecars with real WMT3 seals. Reopen has to recover
    // minima from WAL frames, then apply the same group crossing rule at MAX.
    for seq in 0..2 {
        crate::segment_meta::write_wmt3_blocking(
            &wmt3_dir.path().join(format!("{seq:08}.wal")),
            if seq == 0 { 105 } else { 106 },
            false,
        )
        .unwrap();
    }
    let wmt3 = SegmentSet::open(wmt3_dir.path().to_path_buf(), 1)
        .await
        .unwrap();
    assert_eq!(wmt3.backup_bounds(), (0, 2, Some(103)));
    assert!(!wmt3.has_truncatable(105));
    assert_eq!(wmt3.truncate_below(105).await.unwrap(), 0);
    assert!(wmt3.has_truncatable(u64::MAX));
    assert!(wmt3.sealed_bytes_between(1, u64::MAX) > 0);
    assert_eq!(wmt3.truncate_below(u64::MAX).await.unwrap(), 2);
    assert_eq!(wmt3.segment_count(), 1);
    assert!(wmt3.replay().await.unwrap().is_empty());
}

async fn publish_dead_prefix(dir: &TempDir) {
    let set = SegmentSet::open(dir.path().to_path_buf(), 1).await.unwrap();
    for version in 1..=3 {
        set.append_batch(vec![entry(version, version).encode().unwrap()], version)
            .await
            .unwrap();
    }
    assert_eq!(set.truncate_below(2).await.unwrap(), 2);
    assert!(dir.path().join("WAL_START").is_file());
}

#[tokio::test]
async fn marker_makes_recreated_obsolete_wals_ignorable_and_open_cleans_them() {
    let dir = TempDir::new().unwrap();
    let set = SegmentSet::open(dir.path().to_path_buf(), 1).await.unwrap();
    for version in 1..=3 {
        set.append_batch(vec![entry(version, version).encode().unwrap()], version)
            .await
            .unwrap();
    }
    let temp = dir.path().join("WAL_START.tmp");
    std::fs::write(&temp, b"stale temp before marker rename").unwrap();
    assert_eq!(set.truncate_below(2).await.unwrap(), 2);
    assert!(
        !temp.exists(),
        "publication removed the stale temp before rename"
    );
    drop(set);

    // Model a crash after the production marker was published but before its
    // first unlink: obsolete WALs return with corrupt bytes and must stay dead.
    let old_zero = dir.path().join("00000000.wal");
    let old_one = dir.path().join("00000001.wal");
    std::fs::write(&old_zero, b"corrupt obsolete WAL zero").unwrap();
    std::fs::write(&old_one, b"corrupt obsolete WAL one").unwrap();
    std::fs::write(&temp, b"crash-left temp is not the marker").unwrap();
    let strict = SegmentSet::read_entries_strict(dir.path()).await.unwrap();
    assert_eq!(
        strict
            .iter()
            .map(|entry| entry.commit_version)
            .collect::<Vec<_>>(),
        vec![3]
    );
    assert!(
        old_zero.exists() && old_one.exists(),
        "strict read is read-only"
    );

    let reopened = SegmentSet::open(dir.path().to_path_buf(), 1).await.unwrap();
    assert!(!old_zero.exists());
    assert!(!old_one.exists());
    assert!(
        temp.exists(),
        "the temporary filename is not cleaned as a marker"
    );
    assert_eq!(
        reopened
            .replay()
            .await
            .unwrap()
            .iter()
            .map(|entry| entry.commit_version)
            .collect::<Vec<_>>(),
        vec![3]
    );
}

#[tokio::test]
async fn marker_cleanup_after_partial_unlink_crash_ignores_recreated_wal() {
    let dir = TempDir::new().unwrap();
    publish_dead_prefix(&dir).await;
    // Sequence zero is already gone; sequence one is recreated to model a
    // crash between the first and second physical unlinks. WAL_START remains
    // the commit point even when the leftover bytes are corrupt.
    let old_one = dir.path().join("00000001.wal");
    std::fs::write(&old_one, b"corrupt obsolete WAL after partial unlink").unwrap();
    assert_eq!(
        SegmentSet::read_entries_strict(dir.path())
            .await
            .unwrap()
            .iter()
            .map(|entry| entry.commit_version)
            .collect::<Vec<_>>(),
        vec![3]
    );
    let reopened = SegmentSet::open(dir.path().to_path_buf(), 1).await.unwrap();
    assert!(!old_one.exists());
    assert_eq!(reopened.replay().await.unwrap()[0].commit_version, 3);

    let reverse_dir = TempDir::new().unwrap();
    publish_dead_prefix(&reverse_dir).await;
    // The other unlink order: sequence one is gone and sequence zero is the
    // one left behind at the crash point.
    let old_zero = reverse_dir.path().join("00000000.wal");
    std::fs::write(&old_zero, b"corrupt obsolete WAL in reverse order").unwrap();
    assert_eq!(
        SegmentSet::read_entries_strict(reverse_dir.path())
            .await
            .unwrap()
            .iter()
            .map(|entry| entry.commit_version)
            .collect::<Vec<_>>(),
        vec![3]
    );
    let reopened = SegmentSet::open(reverse_dir.path().to_path_buf(), 1)
        .await
        .unwrap();
    assert!(!old_zero.exists());
    assert_eq!(reopened.replay().await.unwrap()[0].commit_version, 3);
}

#[tokio::test]
async fn chained_crossing_segments_are_reclaimed_only_as_a_safe_prefix() {
    let dir = TempDir::new().unwrap();
    let set = SegmentSet::open(dir.path().to_path_buf(), 1).await.unwrap();
    for batch in [[103, 105], [104, 107], [106, 108]] {
        set.append_batch(
            batch
                .into_iter()
                .map(|version| entry(version, version).encode().unwrap())
                .collect(),
            batch[1],
        )
        .await
        .unwrap();
    }

    assert!(!set.has_truncatable(105));
    assert_eq!(set.truncate_below(105).await.unwrap(), 0);
    assert!(!set.has_truncatable(107));
    assert_eq!(set.truncate_below(107).await.unwrap(), 0);
    assert!(set.has_truncatable(108));
    assert_eq!(set.truncate_below(108).await.unwrap(), 3);
    assert_eq!(set.segment_count(), 1);
    assert!(set.replay().await.unwrap().is_empty());
}

#[tokio::test]
async fn invalid_marker_checksum_refuses_without_deleting_obsolete_wals() {
    let dir = TempDir::new().unwrap();
    publish_dead_prefix(&dir).await;
    let old_zero = dir.path().join("00000000.wal");
    let old_one = dir.path().join("00000001.wal");
    std::fs::write(&old_zero, b"old zero").unwrap();
    std::fs::write(&old_one, b"old one").unwrap();
    let marker = dir.path().join("WAL_START");
    let mut marker_bytes = std::fs::read(&marker).unwrap();
    *marker_bytes.last_mut().unwrap() ^= 1;
    std::fs::write(&marker, marker_bytes).unwrap();

    assert!(SegmentSet::read_entries_strict(dir.path()).await.is_err());
    assert!(SegmentSet::open(dir.path().to_path_buf(), 1).await.is_err());
    assert_eq!(std::fs::read(&old_zero).unwrap(), b"old zero");
    assert_eq!(std::fs::read(&old_one).unwrap(), b"old one");
}

#[tokio::test]
async fn missing_marker_named_wal_refuses_without_deleting_obsolete_wals() {
    let dir = TempDir::new().unwrap();
    publish_dead_prefix(&dir).await;
    let old_zero = dir.path().join("00000000.wal");
    let old_one = dir.path().join("00000001.wal");
    std::fs::write(&old_zero, b"old zero").unwrap();
    std::fs::write(&old_one, b"old one").unwrap();
    std::fs::remove_file(dir.path().join("00000002.wal")).unwrap();

    assert!(SegmentSet::read_entries_strict(dir.path()).await.is_err());
    assert!(SegmentSet::open(dir.path().to_path_buf(), 1).await.is_err());
    assert_eq!(std::fs::read(&old_zero).unwrap(), b"old zero");
    assert_eq!(std::fs::read(&old_one).unwrap(), b"old one");
}

#[tokio::test]
async fn temp_marker_before_rename_is_not_a_published_start() {
    // Obtain the temp's contents from a real truncate publication, then model
    // the crash point before that production rename in another directory.
    let marker_dir = TempDir::new().unwrap();
    let marker_set = SegmentSet::open(marker_dir.path().to_path_buf(), 1)
        .await
        .unwrap();
    for version in 1..=3 {
        marker_set
            .append_batch(vec![entry(version, version).encode().unwrap()], version)
            .await
            .unwrap();
    }
    assert_eq!(marker_set.truncate_below(2).await.unwrap(), 2);
    let unpublished_marker = std::fs::read(marker_dir.path().join("WAL_START")).unwrap();

    let dir = TempDir::new().unwrap();
    let set = SegmentSet::open(dir.path().to_path_buf(), 1).await.unwrap();
    for version in 1..=3 {
        set.append_batch(vec![entry(version, version).encode().unwrap()], version)
            .await
            .unwrap();
    }
    drop(set);

    // A crash after syncing the actual marker bytes to the temp but before
    // rename has no committed start marker. The temporary filename is ignored.
    let temp = dir.path().join("WAL_START.tmp");
    std::fs::write(&temp, unpublished_marker).unwrap();
    assert!(!dir.path().join("WAL_START").exists());
    assert_eq!(
        SegmentSet::read_entries_strict(dir.path())
            .await
            .unwrap()
            .iter()
            .map(|entry| entry.commit_version)
            .collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
    let reopened = SegmentSet::open(dir.path().to_path_buf(), 1).await.unwrap();
    assert_eq!(
        reopened
            .replay()
            .await
            .unwrap()
            .iter()
            .map(|entry| entry.commit_version)
            .collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
    assert!(temp.exists());
}

#[tokio::test]
async fn failed_marker_publication_does_not_remove_the_live_prefix() {
    let dir = TempDir::new().unwrap();
    let set = SegmentSet::open(dir.path().to_path_buf(), 1).await.unwrap();
    for version in 1..=3 {
        set.append_batch(vec![entry(version, version).encode().unwrap()], version)
            .await
            .unwrap();
    }
    std::fs::create_dir(dir.path().join("WAL_START.tmp")).unwrap();

    assert!(set.truncate_below(2).await.is_err());
    assert_eq!(set.segment_count(), 4);
    assert_eq!(set.backup_bounds(), (0, 3, Some(1)));
    assert!(set.has_truncatable(2));
    assert!(!dir.path().join("WAL_START").exists());
    for seq in 0..3 {
        assert!(dir.path().join(format!("{seq:08}.wal")).exists());
    }
    assert_eq!(set.replay().await.unwrap().len(), 3);
}

#[tokio::test]
async fn marker_sync_failure_publishes_live_prefix_and_retries_pending_cleanup() {
    let root = TempDir::new().unwrap();
    let wal_dir = root.path().join("wal");
    let set = SegmentSet::open(wal_dir.clone(), 1).await.unwrap();
    for version in 1..=3 {
        set.append_batch(vec![entry(version, version).encode().unwrap()], version)
            .await
            .unwrap();
    }

    let old_zero = wal_dir.join("00000000.wal");
    let old_one = wal_dir.join("00000001.wal");
    let old_prefix_bytes =
        std::fs::metadata(&old_zero).unwrap().len() + std::fs::metadata(&old_one).unwrap().len();
    let live_sealed_bytes = std::fs::metadata(wal_dir.join("00000002.wal"))
        .unwrap()
        .len();
    shamir_storage::durable_dir::fail_next_sync_of(&wal_dir);

    assert!(set.truncate_below(2).await.is_err());
    assert!(wal_dir.join("WAL_START").is_file());
    assert_eq!(
        SegmentSet::read_entries_strict(&wal_dir)
            .await
            .unwrap()
            .iter()
            .map(|entry| entry.commit_version)
            .collect::<Vec<_>>(),
        vec![3],
        "the renamed marker makes the old prefix dead even when its directory sync fails"
    );
    assert_eq!(
        set.replay()
            .await
            .unwrap()
            .iter()
            .map(|entry| entry.commit_version)
            .collect::<Vec<_>>(),
        vec![3]
    );
    assert_eq!(set.backup_bounds(), (2, 3, Some(3)));
    assert_eq!(set.segment_count(), 2);
    assert!(old_zero.exists() && old_one.exists());
    assert_eq!(
        set.sealed_retained_bytes().await.unwrap(),
        old_prefix_bytes + live_sealed_bytes
    );

    // The first retry has only pending unlinks left. Its directory sync fails
    // too, so neither old file can be removed until the next retry.
    shamir_storage::durable_dir::fail_next_sync_of(&wal_dir);
    assert!(set.truncate_below(2).await.is_err());
    assert!(wal_dir.join("WAL_START").is_file());
    assert!(old_zero.exists() && old_one.exists());
    assert_eq!(
        set.sealed_retained_bytes().await.unwrap(),
        old_prefix_bytes + live_sealed_bytes
    );
    assert_eq!(set.backup_bounds(), (2, 3, Some(3)));
    assert_eq!(set.segment_count(), 2);
    assert_eq!(
        set.replay()
            .await
            .unwrap()
            .iter()
            .map(|entry| entry.commit_version)
            .collect::<Vec<_>>(),
        vec![3]
    );

    assert_eq!(set.truncate_below(2).await.unwrap(), 2);
    assert!(!old_zero.exists() && !old_one.exists());
    assert_eq!(
        set.sealed_retained_bytes().await.unwrap(),
        live_sealed_bytes
    );
    assert!(!set.has_truncatable(2));
    assert_eq!(set.backup_bounds(), (2, 3, Some(3)));
    assert_eq!(set.segment_count(), 2);
    assert_eq!(
        set.replay()
            .await
            .unwrap()
            .iter()
            .map(|entry| entry.commit_version)
            .collect::<Vec<_>>(),
        vec![3]
    );
}

#[tokio::test]
async fn open_sync_failure_leaves_visible_marker_files_for_next_open_cleanup() {
    let root = TempDir::new().unwrap();
    let wal_dir = root.path().join("wal");
    let set = SegmentSet::open(wal_dir.clone(), 1).await.unwrap();
    for version in 1..=3 {
        set.append_batch(vec![entry(version, version).encode().unwrap()], version)
            .await
            .unwrap();
    }
    assert_eq!(set.truncate_below(2).await.unwrap(), 2);
    drop(set);

    // Recreate obsolete bytes after the valid marker was committed, modeling
    // leftovers from a crash before cleanup. The marker still names seq 2.
    let old_zero = wal_dir.join("00000000.wal");
    let old_one = wal_dir.join("00000001.wal");
    std::fs::write(&old_zero, b"obsolete WAL zero").unwrap();
    std::fs::write(&old_one, b"obsolete WAL one").unwrap();
    let marker = wal_dir.join("WAL_START");
    assert!(marker.is_file());

    // Marker validation succeeds, then open must sync the WAL directory before
    // deleting marker-obsolete files. Fail that directory sync to leave the
    // visible marker and obsolete bytes intact for the next open.
    shamir_storage::durable_dir::fail_next_sync_of(&wal_dir);
    assert!(SegmentSet::open(wal_dir.clone(), 1).await.is_err());
    assert!(marker.is_file());
    assert_eq!(std::fs::read(&old_zero).unwrap(), b"obsolete WAL zero");
    assert_eq!(std::fs::read(&old_one).unwrap(), b"obsolete WAL one");

    let reopened = SegmentSet::open(wal_dir.clone(), 1).await.unwrap();
    assert!(!old_zero.exists());
    assert!(!old_one.exists());
    assert_eq!(reopened.backup_bounds(), (2, 3, Some(3)));
    assert_eq!(reopened.segment_count(), 2);
    assert_eq!(
        reopened
            .replay()
            .await
            .unwrap()
            .iter()
            .map(|entry| entry.commit_version)
            .collect::<Vec<_>>(),
        vec![3]
    );
}

#[tokio::test]
async fn active_minimum_blocks_a_crossing_sealed_segment() {
    let dir = TempDir::new().unwrap();
    let set = SegmentSet::open(dir.path().to_path_buf(), u64::MAX)
        .await
        .unwrap();
    set.append_batch(
        [103, 105]
            .into_iter()
            .map(|version| entry(version, version).encode().unwrap())
            .collect(),
        105,
    )
    .await
    .unwrap();
    set.active_segment_for_test().mark_poisoned();
    set.append_batch(vec![entry(104, 104).encode().unwrap()], 104)
        .await
        .unwrap();

    assert_eq!(set.backup_bounds().2, Some(103));
    assert!(!set.has_truncatable(u64::MAX));
    assert_eq!(set.truncate_below(u64::MAX).await.unwrap(), 0);
    assert_eq!(set.replay().await.unwrap().len(), 3);
}

#[tokio::test]
async fn reopened_proven_empty_poison_segment_does_not_pin_prefix() {
    let dir = TempDir::new().unwrap();
    let set = SegmentSet::open(dir.path().to_path_buf(), 1).await.unwrap();
    set.active_segment_for_test()
        .inject_partial_write_failure(1);
    set.append_batch(vec![entry(9, 9).encode().unwrap()], 9)
        .await
        .unwrap();
    drop(set);

    let reopened = SegmentSet::open(dir.path().to_path_buf(), 1).await.unwrap();
    assert_eq!(reopened.backup_bounds().0, 0);
    assert_eq!(reopened.backup_bounds().2, Some(9));
    assert!(reopened.has_truncatable(9));

    // The successful retry is sealed in seq 1 while seq 0 stays the
    // proven-empty failed append. Force rotation of v9, then retry v10 into
    // the new active segment; cleanup can reclaim seq 0 and seq 1 while
    // preserving active v10.
    reopened.active_segment_for_test().mark_poisoned();
    reopened
        .append_batch(vec![entry(10, 10).encode().unwrap()], 10)
        .await
        .unwrap();
    assert_eq!(reopened.backup_bounds().2, Some(9));
    assert_eq!(reopened.truncate_below(9).await.unwrap(), 2);
    assert!(!dir.path().join("00000000.wal").exists());
    assert!(!dir.path().join("00000001.wal").exists());
    assert!(dir.path().join("00000002.wal").exists());
    assert_eq!(
        reopened.replay().await.unwrap()[0].commit_version,
        10,
        "the v9 retry is reclaimed while the new active v10 remains"
    );
}

#[tokio::test]
async fn retained_bytes_waits_for_cancelled_truncation() {
    let dir = TempDir::new().unwrap();
    let set = Arc::new(SegmentSet::open(dir.path().to_path_buf(), 1).await.unwrap());
    set.append_batch(vec![entry(1, 1).encode().unwrap()], 1)
        .await
        .unwrap();
    let (entered, resume) = set.pause_next_truncate();
    let worker = Arc::clone(&set);
    let task = tokio::spawn(async move { worker.truncate_below(1).await });
    entered.await.unwrap();
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    let worker = Arc::clone(&set);
    let measurement = tokio::spawn(async move { worker.sealed_retained_bytes().await });
    tokio::task::yield_now().await;
    assert!(!measurement.is_finished());
    resume.send(()).unwrap();
    assert_eq!(measurement.await.unwrap().unwrap(), 0);
}

#[tokio::test]
async fn retained_bytes_reports_unexpected_missing_segment() {
    let dir = TempDir::new().unwrap();
    let set = SegmentSet::open(dir.path().to_path_buf(), 1).await.unwrap();
    set.append_batch(vec![entry(1, 1).encode().unwrap()], 1)
        .await
        .unwrap();
    std::fs::remove_file(dir.path().join("00000000.wal")).unwrap();
    assert!(set.sealed_retained_bytes().await.is_err());
}

#[tokio::test]
async fn rv_wal_ae1ca19c_rejects_noncanonical_names_and_sequence_aliases() {
    // A bare non-canonical numeric `.wal` name is rejected outright.
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("5.wal"), []).unwrap();
    let result = SegmentSet::open(dir.path().to_path_buf(), 1 << 20).await;
    assert!(
        result.is_err(),
        "non-canonical numeric segment names must be rejected: {:?}",
        result.map(|_| ()).map_err(|e| e.to_string())
    );

    // Genuinely non-segment filenames are ignored.
    let other_dir = TempDir::new().unwrap();
    std::fs::write(other_dir.path().join("not-a-segment.txt"), []).unwrap();
    assert!(
        SegmentSet::open(other_dir.path().to_path_buf(), 1 << 20)
            .await
            .is_ok(),
        "non-segment filenames are ignored"
    );

    let alias_dir = TempDir::new().unwrap();
    std::fs::write(alias_dir.path().join("00000005.wal"), []).unwrap();
    std::fs::write(alias_dir.path().join("5.wal"), []).unwrap();
    let result = SegmentSet::open(alias_dir.path().to_path_buf(), 1 << 20).await;
    assert!(
        result.is_err(),
        "sequence aliases must not shadow WAL files"
    );
}

#[tokio::test]
async fn rv_wal_48749f97_restores_active_commit_watermark_on_reopen() {
    let dir = TempDir::new().unwrap();
    let set = SegmentSet::open(dir.path().to_path_buf(), 1 << 20)
        .await
        .unwrap();
    for version in [12, 37, 24] {
        set.append_batch(vec![entry(version, version).encode().unwrap()], version)
            .await
            .unwrap();
    }
    drop(set);

    let reopened = SegmentSet::open(dir.path().to_path_buf(), 1 << 20)
        .await
        .unwrap();
    assert_eq!(reopened.max_committed(), 37);
}

#[tokio::test]
async fn rv_wal_case_alias_first_live_segment_refuses_open_and_strict() {
    let dir = TempDir::new().unwrap();
    let set = SegmentSet::open(dir.path().to_path_buf(), 1).await.unwrap();
    for version in 1..=3 {
        set.append_batch(vec![entry(version, version).encode().unwrap()], version)
            .await
            .unwrap();
    }
    assert_eq!(set.truncate_below(2).await.unwrap(), 2);
    drop(set);
    assert!(dir.path().join("WAL_START").is_file());
    assert!(dir.path().join("00000002.wal").is_file());
    assert!(dir.path().join("00000003.wal").is_file());

    // Case-alias the first live segment. On a case-insensitive disk (Windows)
    // reading `00000002.wal` still succeeds, so marker validation alone would
    // pass; rename through a distinct intermediate name so the rename to
    // `00000002.WAL` really changes the stored case on such filesystems.
    let sealed = dir.path().join("00000002.wal");
    let staged = dir.path().join("00000002.case-alias-stage");
    std::fs::rename(&sealed, &staged).unwrap();
    std::fs::rename(&staged, dir.path().join("00000002.WAL")).unwrap();
    assert!(dir.path().join("00000002.WAL").is_file());

    // A leftover obsolete WAL (sequence 1) carries sentinel bytes a refused
    // reader must not delete.
    let obsolete = dir.path().join("00000001.wal");
    std::fs::write(&obsolete, b"sentinel obsolete WAL one").unwrap();

    // Both readers must refuse — the published start's canonical sequence is
    // invisible to the canonical-name scan — and must not delete or initialize
    // anything.
    assert!(SegmentSet::read_entries_strict(dir.path()).await.is_err());
    assert!(SegmentSet::open(dir.path().to_path_buf(), 1).await.is_err());
    assert!(dir.path().join("WAL_START").is_file());
    assert!(dir.path().join("00000002.WAL").is_file());
    assert!(dir.path().join("00000003.wal").is_file());
    assert_eq!(
        std::fs::read(&obsolete).unwrap(),
        b"sentinel obsolete WAL one",
        "refusals must preserve obsolete leftovers byte-for-byte"
    );
    assert!(
        !dir.path().join("00000000.wal").exists(),
        "a refused open must not fall back to fresh initialization"
    );
}

#[tokio::test]
async fn rv_wal_8077da84_poison_rotation_failure_recovers_on_retry() {
    let dir = TempDir::new().unwrap();
    let set = SegmentSet::open(dir.path().to_path_buf(), 1 << 20)
        .await
        .unwrap();
    set.append_batch(vec![entry(1, 10).encode().unwrap()], 10)
        .await
        .unwrap();
    set.active_segment_for_test().mark_poisoned();
    let next_path = dir.path().join("00000001.wal");
    std::fs::create_dir(&next_path).unwrap();

    let failed = set
        .append_batch(vec![entry(2, 20).encode().unwrap()], 20)
        .await;
    assert!(
        failed.is_err(),
        "opening a directory as the next WAL must fail"
    );
    assert_eq!(set.max_committed(), 10);
    assert!(set.active_segment_for_test().is_poisoned());

    std::fs::remove_dir(next_path).unwrap();
    set.append_batch(vec![entry(3, 30).encode().unwrap()], 30)
        .await
        .unwrap();
    assert_eq!(
        set.replay()
            .await
            .unwrap()
            .iter()
            .map(|entry| entry.txn_id)
            .collect::<Vec<_>>(),
        vec![1, 3]
    );
}
