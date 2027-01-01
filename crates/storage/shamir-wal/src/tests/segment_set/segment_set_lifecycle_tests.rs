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
async fn rv_wal_67475c86_middle_failure_stops_before_later_unlinks_and_retries() {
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
    assert!(error.to_string().contains("1 deleted, 1 failed"));
    assert!(!dir.path().join("00000000.wal").exists());
    assert!(dir.path().join("00000001.wal").exists());
    assert!(dir.path().join("00000001.meta").exists());
    assert!(dir.path().join("00000002.wal").exists());
    assert!(set.has_truncatable(3));
    assert_eq!(set.truncation_lag_versions(3), 1);
    assert!(set.sealed_bytes_between(1, 3) > 0);
    assert_eq!(
        set.replay()
            .await
            .unwrap()
            .iter()
            .map(|entry| entry.commit_version)
            .collect::<Vec<_>>(),
        vec![2, 3]
    );
    drop(set);

    let reopened = SegmentSet::open(dir.path().to_path_buf(), 1).await.unwrap();
    assert_eq!(reopened.truncation_lag_versions(3), 1);
    assert!(reopened.sealed_bytes_between(1, 3) > 0);
    assert_eq!(
        reopened
            .replay()
            .await
            .unwrap()
            .iter()
            .map(|entry| entry.commit_version)
            .collect::<Vec<_>>(),
        vec![2, 3]
    );
    assert_eq!(reopened.truncate_below(3).await.unwrap(), 2);
    assert!(!reopened.has_truncatable(3));
    drop(reopened);

    let retried = SegmentSet::open(dir.path().to_path_buf(), 1).await.unwrap();
    assert!(retried.replay().await.unwrap().is_empty());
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
    // it waits behind the failed pass and removes the two still-sealed files.
    let worker = Arc::clone(&set);
    let retry = tokio::spawn(async move { worker.truncate_below(3).await });
    resume.send(()).unwrap();
    assert_eq!(retry.await.unwrap().unwrap(), 2);
    assert!(!set.has_truncatable(3));
    assert_eq!(set.sealed_retained_bytes().await.unwrap(), 0);
    assert!(set.replay().await.unwrap().is_empty());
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
async fn above_ceiling_and_crossing_versions_are_never_individually_truncatable() {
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
    assert!(set.sealed_retained_bytes().await.unwrap() > 0);
    drop(set);

    let reopened = SegmentSet::open(dir.path().to_path_buf(), 1).await.unwrap();
    assert!(!reopened.has_truncatable(10));
    assert_eq!(reopened.truncation_lag_versions(10), 0);
    assert_eq!(reopened.sealed_bytes_between(1, 10), 0);
    assert_eq!(reopened.truncate_below(10).await.unwrap(), 0);
    assert_eq!(reopened.replay().await.unwrap().len(), 3);
}

#[tokio::test]
async fn crossing_segment_ranges_are_never_truncated_individually() {
    let dir = TempDir::new().unwrap();
    let set = SegmentSet::open(dir.path().to_path_buf(), 1).await.unwrap();
    for batch in [[103, 105], [104, 106]] {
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

    assert_eq!(set.backup_bounds(), (0, 2, Some(103)));
    assert!(!set.has_truncatable(105));
    assert_eq!(set.truncate_below(105).await.unwrap(), 0);
    assert!(!set.has_truncatable(u64::MAX));
    assert_eq!(set.truncation_lag_versions(u64::MAX), 0);
    assert_eq!(set.sealed_bytes_between(1, u64::MAX), 0);
    assert_eq!(set.truncate_below(u64::MAX).await.unwrap(), 0);
    assert!(set.sealed_retained_bytes().await.unwrap() > 0);
    assert_eq!(
        set.replay()
            .await
            .unwrap()
            .iter()
            .map(|entry| entry.commit_version)
            .collect::<Vec<_>>(),
        vec![103, 105, 104, 106]
    );
    drop(set);

    // WMT4 persists the range, so the same crossing proof must hold after
    // reopen without scanning the sidecars' WAL payloads.
    let wmt4 = SegmentSet::open(dir.path().to_path_buf(), 1).await.unwrap();
    assert_eq!(wmt4.backup_bounds(), (0, 2, Some(103)));
    assert!(!wmt4.has_truncatable(105));
    assert_eq!(wmt4.truncate_below(105).await.unwrap(), 0);
    assert!(!wmt4.has_truncatable(u64::MAX));
    assert_eq!(wmt4.truncate_below(u64::MAX).await.unwrap(), 0);
    drop(wmt4);

    // WMT3 remains a valid seal marker. Reopen must replay each old sidecar's
    // segment to recover its minimum, preserving the same backup bounds and
    // refusing both crossing watermarks.
    for seq in 0..2 {
        crate::segment_meta::write_wmt3_blocking(
            &dir.path().join(format!("{seq:08}.wal")),
            if seq == 0 { 105 } else { 106 },
            false,
        )
        .unwrap();
    }
    let wmt3 = SegmentSet::open(dir.path().to_path_buf(), 1).await.unwrap();
    assert_eq!(wmt3.backup_bounds(), (0, 2, Some(103)));
    assert!(!wmt3.has_truncatable(105));
    assert_eq!(wmt3.truncate_below(105).await.unwrap(), 0);
    assert!(!wmt3.has_truncatable(u64::MAX));
    assert_eq!(wmt3.truncate_below(u64::MAX).await.unwrap(), 0);
    assert_eq!(
        wmt3.replay()
            .await
            .unwrap()
            .iter()
            .map(|entry| entry.commit_version)
            .collect::<Vec<_>>(),
        vec![103, 105, 104, 106]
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
