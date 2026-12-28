//! F2 #1 regressions: an unconfirmable WAL directory entry must FAIL the
//! segment open (and thereby every `synced` ack that would follow it).
//! Unix only — the directory barrier exists there.
//!
//! The fault seam is PATH-KEYED (`arm_dir_open_failure_for_test` /
//! `arm_dir_sync_failure_for_test`), so tests using distinct temp dirs can
//! never steal each other's injected failures; nothing arms it outside tests
//! (no production / local use). The two seams are independent: one injects at
//! the directory `File::open`, the other at its `sync_all`, and both flow
//! through the real `?` / `wal_io_error` propagation. The two injected kinds
//! are DISTINCT so every failure below is attributable to exactly one site:
//! the dir-OPEN seam injects `PermissionDenied`, the dir-SYNC seam injects
//! `ErrorKind::Other`.
#![cfg(unix)]

use tempfile::TempDir;

use crate::segment::wal_segment::{
    arm_dir_open_failure_for_test, arm_dir_sync_failure_for_test, WalSegment,
};

fn assert_io_cause(error: &shamir_storage::error::DbError, kind: std::io::ErrorKind) {
    let shamir_storage::error::DbError::Io(io) = error else {
        panic!("expected I/O error, got {error}");
    };
    assert_eq!(io.kind(), kind);
}

/// the dir-SYNC seam injects `ErrorKind::Other`. Red on the old code: open
/// swallowed the dir error and succeeded, so the
/// first open below would have returned a segment whose name durability was
/// never confirmed. Now the open FAILS twice for the same path and only the
/// third attempt (fault budget drained) succeeds.
#[tokio::test]
async fn f2_open_fails_while_dir_entry_unconfirmable_then_succeeds() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("00000009.wal");
    arm_dir_sync_failure_for_test(&path, 2);

    for _attempt in 1..=2 {
        let err = WalSegment::open(path.clone())
            .await
            .err()
            .expect("open must fail while the dir barrier fails");
        assert_io_cause(&err, std::io::ErrorKind::Other);
        assert!(
            path.exists(),
            "the failure is a dir-barrier failure, not a missing file"
        );
    }

    let seg = WalSegment::open(path.clone()).await.unwrap();
    // With the entry confirmed at the open boundary, `sync` is a plain file
    // fsync again and succeeds.
    seg.sync().await.unwrap();
}

/// Neighbour path: reopen of an EXISTING file also re-runs the barrier —
/// with an armed budget for that exact path the reopen FAILS (the old
/// `existed_before` short-circuit would have skipped the dir fsync and
/// succeeded), and without a budget it succeeds.
#[tokio::test]
async fn f2_reopen_of_existing_file_reconfirmfsyncs_the_dir_entry() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("00000010.wal");
    drop(WalSegment::open(path.clone()).await.unwrap());

    arm_dir_sync_failure_for_test(&path, 1);
    let err = WalSegment::open(path.clone())
        .await
        .err()
        .expect("reopen must re-run the dir barrier");
    assert_io_cause(&err, std::io::ErrorKind::Other);

    let seg = WalSegment::open(path).await.unwrap();
    seg.sync().await.unwrap();
}

/// Red on the old code: the two dir-barrier sites shared one path-keyed
/// budget that fired BEFORE the directory `File::open`, so a failure could
/// never be attributed to (or injected at) the `sync_all` site alone. Now the
/// dir-SYNC budget leaves the directory open untouched and fails only the
/// barrier sync — with the sync seam's distinct `ErrorKind::Other` — twice
/// (retries), then the open succeeds.
#[tokio::test]
async fn f2_dir_sync_fault_fails_only_the_sync_barrier_then_succeeds() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("00000011.wal");
    // First open without any fault: the directory entry is confirmed, so the
    // directory `File::open` site demonstrably works.
    drop(WalSegment::open(path.clone()).await.unwrap());

    arm_dir_sync_failure_for_test(&path, 2);
    for _attempt in 1..=2 {
        let err = WalSegment::open(path.clone())
            .await
            .err()
            .expect("open must fail while the dir-sync fault budget lasts");
        assert_io_cause(&err, std::io::ErrorKind::Other);
        assert!(
            path.exists(),
            "the failure is a dir-barrier failure, not a missing file"
        );
    }

    // Budget drained: the same open succeeds and the file fsync is plain.
    let seg = WalSegment::open(path.clone()).await.unwrap();
    seg.sync().await.unwrap();
}

/// The dir-OPEN seam fails the directory `File::open` itself (the sync site
/// is never reached — an armed dir-SYNC budget stays untouched), with the
/// same retry shape: two failures, then success.
#[tokio::test]
async fn f2_dir_open_fault_fails_the_directory_open_then_succeeds() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("00000012.wal");
    arm_dir_open_failure_for_test(&path, 2);
    arm_dir_sync_failure_for_test(&path, 1);

    for _attempt in 1..=2 {
        let err = WalSegment::open(path.clone())
            .await
            .err()
            .expect("open must fail while the dir-open fault budget lasts");
        assert_io_cause(&err, std::io::ErrorKind::PermissionDenied);
        assert!(
            path.exists(),
            "the file itself is created (create(true)) — only the directory \
             open of the barrier failed"
        );
    }

    // The dir-OPEN budget is drained; the dir-SYNC budget (1) now fires ONCE
    // — proving the two seams are independent and the sync site is reachable.
    let err = WalSegment::open(path.clone())
        .await
        .err()
        .expect("the remaining dir-sync fault must fail the next open");
    assert_io_cause(&err, std::io::ErrorKind::Other);

    let seg = WalSegment::open(path.clone()).await.unwrap();
    seg.sync().await.unwrap();
}

/// Neighbour path: without any armed budget for the exact path, both barrier
/// sites run clean and open succeeds (no cross-test fault stealing).
#[tokio::test]
async fn f2_open_succeeds_when_no_dir_fault_is_armed_for_the_path() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("00000013.wal");
    let seg = WalSegment::open(path.clone()).await.unwrap();
    seg.sync().await.unwrap();
    assert!(!seg.is_poisoned());
}
