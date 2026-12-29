use std::fs::OpenOptions;
use std::io::Write;
use std::sync::Arc;

use shamir_types::types::record_id::RecordId;
use tempfile::TempDir;

use crate::wal_entry_v2::{WalEntryV2, WalOpV2};
use crate::wal_segment::WalSegment;

fn assert_io_cause(error: &shamir_storage::error::DbError, kind: std::io::ErrorKind) {
    let shamir_storage::error::DbError::Io(io) = error else {
        panic!("expected I/O error, got {error}");
    };
    assert_eq!(io.kind(), kind);
    let original = io
        .get_ref()
        .unwrap()
        .source()
        .unwrap()
        .downcast_ref::<std::io::Error>()
        .unwrap();
    assert_eq!(original.kind(), kind);
}

#[tokio::test]
async fn rv_wal_79483da7_concurrent_success_survives_delayed_failure() {
    let dir = TempDir::new().unwrap();
    let path = seg_path(&dir);
    let seg = Arc::new(WalSegment::open(path.clone()).await.unwrap());
    let (entered, resume) = seg.delay_next_append();
    seg.inject_partial_write_failure(7);
    let failing_seg = Arc::clone(&seg);
    let failing = tokio::spawn(async move {
        failing_seg
            .append_batch(Arc::new(vec![entry(2, 20).encode().unwrap()]), 20)
            .await
    });
    entered.await.unwrap();
    let payload = entry(1, 10).encode().unwrap();
    let expected_len = (payload.len() + 8) as u64;
    seg.append_batch(Arc::new(vec![payload]), 10).await.unwrap();
    resume.send(()).unwrap();
    assert!(failing.await.unwrap().is_err());
    assert!(seg.is_poisoned());
    assert_eq!(seg.approx_len_bytes(), expected_len);
    assert_eq!(std::fs::metadata(&path).unwrap().len(), expected_len);
    let replayed = seg.replay().await.unwrap();
    assert_eq!(replayed.len(), 1);
    assert_eq!(replayed[0].txn_id, 1);
}

#[tokio::test]
async fn rv_wal_5839ff0d_append_preserves_io_cause() {
    let dir = TempDir::new().unwrap();
    let seg = WalSegment::open(seg_path(&dir)).await.unwrap();
    seg.inject_partial_write_failure(7);
    let err = seg
        .append_batch(Arc::new(vec![entry(1, 10).encode().unwrap()]), 10)
        .await
        .unwrap_err();
    assert_io_cause(&err, std::io::ErrorKind::StorageFull);
    assert!(seg.is_poisoned());
}

#[tokio::test]
async fn rv_wal_5839ff0d_append_ticket_preserves_io_cause_after_retry() {
    let dir = TempDir::new().unwrap();
    let set = crate::segment_set::SegmentSet::open(dir.path().to_path_buf(), u64::MAX)
        .await
        .unwrap();
    let first = set.active_segment_for_test();
    first.inject_partial_write_failure(7);
    set.inject_retry_write_failure();
    let sink = Arc::new(crate::wal_sink::WalSink::File(set));
    let group = crate::wal_group_commit::WalGroupCommit::new(sink);
    let (ticket, completion) = group.append_ticketed(
        entry(1, 10).encode().unwrap(),
        10,
        crate::wal_group_commit::WalDurability::Buffered,
    );
    assert_eq!(
        completion.await,
        Err(crate::wal_ticket::WalAppendError::Unknown)
    );
    assert_io_cause(
        &ticket.failure_cause().unwrap(),
        std::io::ErrorKind::StorageFull,
    );
    assert!(first.is_poisoned());
}

#[tokio::test]
async fn rv_wal_5839ff0d_sync_ticket_preserves_io_cause() {
    let dir = TempDir::new().unwrap();
    let set = crate::segment_set::SegmentSet::open(dir.path().to_path_buf(), u64::MAX)
        .await
        .unwrap();
    let active = set.active_segment_for_test();
    active.inject_sync_failure();
    let sink = Arc::new(crate::wal_sink::WalSink::File(set));
    let group = crate::wal_group_commit::WalGroupCommit::new(sink);
    let (ticket, completion) = group.append_ticketed(
        entry(1, 10).encode().unwrap(),
        10,
        crate::wal_group_commit::WalDurability::Synced,
    );
    assert_eq!(
        completion.await,
        Err(crate::wal_ticket::WalAppendError::WrittenNotDurable)
    );
    assert_io_cause(
        &ticket.failure_cause().unwrap(),
        std::io::ErrorKind::PermissionDenied,
    );
    assert!(active.is_poisoned());
}

#[tokio::test]
async fn rv_wal_5839ff0d_replay_read_preserves_io_cause() {
    let dir = TempDir::new().unwrap();
    let seg = WalSegment::open(seg_path(&dir)).await.unwrap();
    seg.inject_replay_read_failure();
    let err = seg.replay_at_startup().await.unwrap_err();
    assert_io_cause(&err, std::io::ErrorKind::PermissionDenied);
}

fn rid(n: u8) -> RecordId {
    let mut a = [0u8; 16];
    a[15] = n;
    RecordId(a)
}

fn entry(txn_id: u64, commit_version: u64) -> WalEntryV2 {
    WalEntryV2::new(
        txn_id,
        7,
        vec![WalOpV2::Delete {
            table_id_interned: 7,
            rid: rid(txn_id as u8),
        }],
    )
    .with_commit_version(commit_version)
}

fn seg_path(dir: &TempDir) -> std::path::PathBuf {
    dir.path().join("segment.wal")
}

/// Simulate a partial/torn write reaching the file (the ENOSPC-mid-write_all
/// scenario from audit §1.3): write two good frames through `append_batch`,
/// then *manually* extend the file with a torn tail (a len header promising
/// more bytes than are present) — exactly what a crashed `write_all` would
/// leave behind. A *fresh* `WalSegment` opened over that file must:
///
///   1. detect the torn tail on `repair_torn_tail` (or the next `append_batch`
///      via an internal repair), and
///   2. truncate the file back to the last good frame boundary so that
///      `replay()` cleanly returns the two intact frames.
///
/// Before the fix: the torn tail persisted on disk, so a later successful
/// `append_batch` window N+1 would land *behind* the torn frame and be
/// silently unreachable on replay (the exact data-loss scenario).
#[tokio::test]
async fn repair_torn_tail_restores_last_good_boundary() {
    let dir = TempDir::new().unwrap();
    let path = seg_path(&dir);

    // Two good frames via the real append path.
    let seg = WalSegment::open(path.clone()).await.unwrap();
    let entries = [entry(1, 10), entry(2, 20)];
    let payloads: Vec<Vec<u8>> = entries.iter().map(|e| e.encode().unwrap()).collect();
    seg.append_batch(Arc::new(payloads), 20).await.unwrap();
    let good_len = std::fs::metadata(&path).unwrap().len();

    // Append a torn tail: a len header claiming 999 bytes, then only 2 bytes.
    {
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(&999u32.to_le_bytes()).unwrap();
        f.write_all(b"xx").unwrap();
        f.flush().unwrap();
    }
    let torn_len = std::fs::metadata(&path).unwrap().len();
    assert!(torn_len > good_len, "torn tail must extend the file");

    // Re-open (simulating the in-process continuation after the failed write).
    // `repair_torn_tail` removes the partial frame from the file.
    let seg2 = WalSegment::open(path.clone()).await.unwrap();
    seg2.repair_torn_tail().await.unwrap();

    let repaired_len = std::fs::metadata(&path).unwrap().len();
    assert_eq!(
        repaired_len, good_len,
        "torn tail must be truncated back to the last good boundary"
    );

    let replayed = seg2.replay().await.unwrap();
    assert_eq!(replayed.len(), 2, "the two good frames survive");
    assert_eq!(replayed[0].txn_id, 1);
    assert_eq!(replayed[1].txn_id, 2);
}

#[tokio::test]
async fn rv_wal_99f291ce_file_partial_append_rolls_back_rotates_and_retries_once() {
    // Part A: same-call rollback + rotate + retry-once via SegmentSet.
    let dir = TempDir::new().unwrap();
    let first_path = dir.path().join("00000000.wal");
    let set = crate::segment_set::SegmentSet::open(dir.path().to_path_buf(), u64::MAX)
        .await
        .unwrap();
    set.append_batch(vec![entry(1, 10).encode().unwrap()], 10)
        .await
        .unwrap();
    let good_bytes = std::fs::read(&first_path).unwrap();
    set.active_segment_for_test()
        .inject_partial_write_failure(7);

    // ONE call: the injected partial write poisons 00000000.wal, the leader
    // rotates to 00000001.wal, and the SAME entry-2 batch is retried once on
    // the fresh segment — so the call itself succeeds.
    let last_seq = set
        .append_batch(vec![entry(2, 20).encode().unwrap()], 20)
        .await
        .unwrap();
    let _ = last_seq;

    // The poisoned segment was rolled back to its last good boundary.
    assert_eq!(
        std::fs::read(&first_path).unwrap(),
        good_bytes,
        "partial prefix must be rolled back to the last good frame boundary"
    );
    // The SAME entry-2 batch was retried by the leader (not resubmitted):
    // both durable entries replay exactly once.
    assert_eq!(
        set.replay()
            .await
            .unwrap()
            .iter()
            .map(|e| e.txn_id)
            .collect::<Vec<_>>(),
        vec![1, 2]
    );
}

#[tokio::test]
async fn rv_wal_99f291ce_rollback_failure_poisons_without_recovery() {
    let dir = TempDir::new().unwrap();
    let path = seg_path(&dir);
    let seg = WalSegment::open(path.clone()).await.unwrap();
    seg.append_batch(Arc::new(vec![entry(1, 10).encode().unwrap()]), 10)
        .await
        .unwrap();
    let good_bytes = std::fs::read(&path).unwrap();

    // Partial write leaves a 7-byte torn prefix, AND the rollback itself
    // fails (e.g. ENOSPC / denied write handle): the file is in an unknown
    // state and the segment must poison without any recovery attempt.
    seg.inject_partial_write_failure(7);
    seg.inject_rollback_failure();
    let res = seg
        .append_batch(Arc::new(vec![entry(2, 20).encode().unwrap()]), 20)
        .await;
    assert!(res.is_err(), "append with failing rollback must error");
    assert!(seg.is_poisoned(), "segment must be poisoned");

    // No rollback happened: the 7-byte torn prefix is still on disk
    // (unknown state) — nothing further is appended or replayed here.
    assert_eq!(
        std::fs::metadata(&path).unwrap().len(),
        (good_bytes.len() + 7) as u64,
        "file must NOT have been rolled back"
    );
    assert!(seg.rollback_unproven());
    // The entries before the torn one still get their protection.
    seg.sync().await.unwrap();
}

/// Once a segment has seen a write/sync failure, further `append_batch` calls
/// must refuse — the file is quarantined and the leader must rotate to a new
/// segment instead of writing more data behind a potentially-torn tail.
#[tokio::test]
async fn poisoned_segment_rejects_further_appends() {
    let dir = TempDir::new().unwrap();
    let seg = WalSegment::open(seg_path(&dir)).await.unwrap();

    // Sanity: appends work before poisoning.
    seg.append_batch(Arc::new(vec![entry(1, 10).encode().unwrap()]), 10)
        .await
        .unwrap();
    assert!(!seg.is_poisoned());

    // Mark poisoned (as a real write/sync failure would internally).
    seg.mark_poisoned();
    assert!(seg.is_poisoned());

    // A subsequent append must fail fast — never touch the bad file again.
    let res = seg
        .append_batch(Arc::new(vec![entry(2, 20).encode().unwrap()]), 20)
        .await;
    assert!(
        res.is_err(),
        "append_batch on a poisoned segment must error, got {:?}",
        res
    );
    let msg = res.unwrap_err().to_string();
    assert!(
        msg.contains("poisoned") || msg.contains("Poisoned"),
        "error should mention the segment is poisoned, got: {}",
        msg
    );
}

/// `repair_torn_tail` on an already-intact file is a no-op (the common case:
/// every clean open finds no torn tail to repair).
#[tokio::test]
async fn repair_torn_tail_noop_on_clean_file() {
    let dir = TempDir::new().unwrap();
    let path = seg_path(&dir);
    let seg = WalSegment::open(path.clone()).await.unwrap();

    seg.append_batch(Arc::new(vec![entry(1, 10).encode().unwrap()]), 10)
        .await
        .unwrap();
    let before = std::fs::metadata(&path).unwrap().len();

    seg.repair_torn_tail().await.unwrap();
    let after = std::fs::metadata(&path).unwrap().len();
    assert_eq!(before, after, "clean file must be untouched");

    let replayed = seg.replay().await.unwrap();
    assert_eq!(replayed.len(), 1);
}

/// After a power loss a file can be longer than what reached the disk, and the
/// rest reads as zeros. The entries before it must stay readable.
#[tokio::test]
async fn a_tail_of_zeros_is_cut_like_a_torn_one() {
    for zeros in [4, 8, 16, 4096, 10_000] {
        let dir = TempDir::new().unwrap();
        let first = dir.path().join("00000000.wal");
        let set = crate::segment_set::SegmentSet::open(dir.path().to_path_buf(), u64::MAX)
            .await
            .unwrap();
        set.append_batch(vec![entry(1, 10).encode().unwrap()], 10)
            .await
            .unwrap();
        drop(set);
        let good = std::fs::read(&first).unwrap();
        let mut file = OpenOptions::new().append(true).open(&first).unwrap();
        file.write_all(&vec![0; zeros]).unwrap();
        drop(file);

        let set = crate::segment_set::SegmentSet::open(dir.path().to_path_buf(), u64::MAX)
            .await
            .unwrap_or_else(|e| panic!("{zeros} zeros: {e}"));
        let replayed = set.replay().await.unwrap();
        assert_eq!(replayed.len(), 1, "{zeros} zeros");
        assert_eq!(replayed[0].txn_id, 1);
        assert_eq!(std::fs::read(&first).unwrap(), good, "{zeros} zeros");
    }
}

/// A batch of several frames can be longer than one frame may be.
#[tokio::test]
async fn a_tail_of_zeros_longer_than_any_frame_is_cut() {
    let dir = TempDir::new().unwrap();
    let path = seg_path(&dir);
    let segment = WalSegment::open(path.clone()).await.unwrap();
    segment
        .append_batch(Arc::new(vec![entry(1, 10).encode().unwrap()]), 10)
        .await
        .unwrap();
    let good = std::fs::read(&path).unwrap();
    let file = OpenOptions::new().write(true).open(&path).unwrap();
    let zeros = crate::segment::frame_reader::MAX_FRAME_BYTES as u64 + 4096;
    file.set_len(good.len() as u64 + zeros).unwrap();
    drop(file);

    segment.repair_torn_tail().await.unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), good);
}

/// Zeros in the middle are damage, not a tail: nothing behind them is dropped.
#[tokio::test]
async fn zeros_before_an_entry_are_refused_and_kept() {
    let dir = TempDir::new().unwrap();
    let path = seg_path(&dir);
    let segment = WalSegment::open(path.clone()).await.unwrap();
    segment
        .append_batch(Arc::new(vec![entry(1, 10).encode().unwrap()]), 10)
        .await
        .unwrap();
    drop(segment);
    let mut bytes = vec![0; 8];
    bytes.extend(std::fs::read(&path).unwrap());
    std::fs::write(&path, &bytes).unwrap();

    let segment = WalSegment::open(path.clone()).await.unwrap();
    segment.repair_torn_tail().await.unwrap_err();
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
}
