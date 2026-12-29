// shamir-collections not a dep in shamir-wal
#![allow(clippy::disallowed_types)]
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use shamir_types::types::record_id::RecordId;
use tempfile::TempDir;

use crate::segment_set::SegmentSet;
use crate::wal_entry_v2::{WalEntryV2, WalOpV2};
use crate::wal_group_commit::{WalDurability, WalGroupCommit};
use crate::wal_sink::WalSink;

#[path = "wal_group_commit/recoverability_tests.rs"]
mod recoverability_tests;
use recoverability_tests::tracked_group;
#[path = "wal_group_commit/background_fsync_tests.rs"]
mod background_fsync_tests;

/// Large per-segment cap (64 MiB) keeps legacy single-segment fixtures stable.
const BIG_SEG: u64 = 64 * 1024 * 1024;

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

/// Poll `condition` every 10ms until it returns `true` or `deadline` elapses.
/// Used in place of a single fixed `sleep` for background-timer-driven
/// assertions: a fixed sleep margin comfortable on an idle dev box can be
/// too tight under CI-runner scheduler/disk contention (observed on
/// windows-latest CI), where a background fsync can legitimately take
/// longer than a couple of its own timer ticks to actually complete.
async fn poll_until(deadline: std::time::Duration, mut condition: impl FnMut() -> bool) -> bool {
    let start = std::time::Instant::now();
    loop {
        if condition() {
            return true;
        }
        if start.elapsed() >= deadline {
            return false;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

async fn open_sink(dir: &TempDir) -> WalSink {
    let segset = SegmentSet::open(dir.path().to_path_buf(), BIG_SEG)
        .await
        .unwrap();
    WalSink::File(segset)
}

#[tokio::test]
async fn file_partial_write_and_failed_rollback_fail_stops_until_reopen() {
    tokio::time::timeout(Duration::from_secs(120), async {
        let dir = TempDir::new().unwrap();
        let set = SegmentSet::open(dir.path().to_path_buf(), BIG_SEG)
            .await
            .unwrap();
        let active = set.active_segment_for_test();
        let sink = Arc::new(WalSink::File(set));
        let gc = tracked_group(Arc::clone(&sink));

        gc.append(entry(1, 10).encode().unwrap(), 10, WalDurability::Synced)
            .await
            .unwrap();
        active.inject_partial_write_failure(7);
        active.inject_rollback_failure();

        let (ticket, completion) =
            gc.append_ticketed(entry(2, 20).encode().unwrap(), 20, WalDurability::Synced);
        assert_eq!(
            completion.await,
            Err(crate::wal_ticket::WalAppendError::Unknown)
        );
        assert_eq!(ticket.state(), crate::wal_ticket::WalTicketState::Unknown);
        assert!(gc.requires_reopen(), "unknown write must stop the group");
        assert_eq!(gc.segment_count(), 1, "must not create a successor segment");
        assert!(gc
            .append(entry(3, 30).encode().unwrap(), 30, WalDurability::Synced)
            .await
            .is_err());
        assert_eq!(gc.segment_count(), 1, "stopped group must not rotate");
        drop(active);
        drop(gc);
        drop(sink);

        let reopened = Arc::new(open_sink(&dir).await);
        let before = reopened.replay().await.unwrap();
        assert_eq!(
            before.iter().map(|item| item.txn_id).collect::<Vec<_>>(),
            vec![1],
            "reopen must discard the torn B frame and retain synced A"
        );
        let reopened_group = tracked_group(Arc::clone(&reopened));
        reopened_group
            .append(entry(3, 30).encode().unwrap(), 30, WalDurability::Synced)
            .await
            .unwrap();

        let replayed = reopened.replay().await.unwrap();
        assert_eq!(
            replayed.iter().map(|item| item.txn_id).collect::<Vec<_>>(),
            vec![1, 3],
            "A remains exactly once; the failed B append must not reappear"
        );
    })
    .await
    .expect("file-backed WAL regression exceeded 120 seconds");
}

#[tokio::test]
async fn buffered_append_durable() {
    let dir = TempDir::new().unwrap();
    let sink = Arc::new(open_sink(&dir).await);
    let gc = tracked_group(Arc::clone(&sink));

    gc.append(entry(1, 10).encode().unwrap(), 10, WalDurability::Buffered)
        .await
        .unwrap();

    let replayed = sink.replay().await.unwrap();
    assert_eq!(replayed.len(), 1);
    assert_eq!(replayed[0].txn_id, 1);
}

#[tokio::test]
async fn synced_append_durable() {
    let dir = TempDir::new().unwrap();
    let sink = Arc::new(open_sink(&dir).await);
    let gc = tracked_group(Arc::clone(&sink));

    gc.append(entry(1, 10).encode().unwrap(), 10, WalDurability::Synced)
        .await
        .unwrap();

    let replayed = sink.replay().await.unwrap();
    assert_eq!(replayed.len(), 1);
    assert_eq!(replayed[0].txn_id, 1);
    assert!(gc.fsync_count() >= 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_mixed_tiers_all_durable() {
    let dir = TempDir::new().unwrap();
    let sink = Arc::new(open_sink(&dir).await);
    let gc = Arc::new(tracked_group(Arc::clone(&sink)));

    let mut handles = Vec::new();
    // txn_ids 1..=32 Buffered, 33..=64 Synced — all distinct.
    for i in 1..=64u64 {
        let gc = Arc::clone(&gc);
        let tier = if i <= 32 {
            WalDurability::Buffered
        } else {
            WalDurability::Synced
        };
        handles.push(tokio::spawn(async move {
            gc.append(entry(i, i * 10).encode().unwrap(), i * 10, tier)
                .await
                .unwrap();
        }));
    }
    for h in handles {
        h.await.unwrap();
    }

    let replayed = sink.replay().await.unwrap();
    assert_eq!(replayed.len(), 64);
    let got: HashSet<u64> = replayed.iter().map(|e| e.txn_id).collect();
    let want: HashSet<u64> = (1..=64u64).collect();
    assert_eq!(got, want);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn synced_fsyncs_are_batched() {
    let dir = TempDir::new().unwrap();
    let sink = Arc::new(open_sink(&dir).await);
    let gc = Arc::new(tracked_group(Arc::clone(&sink)));

    let mut handles = Vec::new();
    for i in 1..=32u64 {
        let gc = Arc::clone(&gc);
        handles.push(tokio::spawn(async move {
            gc.append(
                entry(i, i * 10).encode().unwrap(),
                i * 10,
                WalDurability::Synced,
            )
            .await
            .unwrap();
        }));
    }
    for h in handles {
        h.await.unwrap();
    }

    let replayed = sink.replay().await.unwrap();
    assert_eq!(replayed.len(), 32);

    let fsyncs = gc.fsync_count();
    assert!(fsyncs >= 1, "expected at least one fsync, got {fsyncs}");
    assert!(
        fsyncs < 32,
        "group commit should coalesce fsyncs, got {fsyncs}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn buffered_only_window_issues_no_fsync() {
    let dir = TempDir::new().unwrap();
    let sink = Arc::new(open_sink(&dir).await);
    let gc = Arc::new(tracked_group(Arc::clone(&sink)));

    // A workload of ONLY Buffered appends — no matter how the windows
    // form, none of them carry a Synced waiter, so no fsync is ever
    // issued. fsync_count() == 0 is therefore deterministic, not timing
    // dependent.
    let mut handles = Vec::new();
    for i in 1..=16u64 {
        let gc = Arc::clone(&gc);
        handles.push(tokio::spawn(async move {
            gc.append(
                entry(i, i * 10).encode().unwrap(),
                i * 10,
                WalDurability::Buffered,
            )
            .await
            .unwrap();
        }));
    }
    for h in handles {
        h.await.unwrap();
    }

    let replayed = sink.replay().await.unwrap();
    assert_eq!(replayed.len(), 16);
    assert_eq!(gc.fsync_count(), 0);
}

#[tokio::test]
async fn mem_append_returns_ok_and_replays() {
    let sink = Arc::new(WalSink::mem());
    let gc = tracked_group(Arc::clone(&sink));

    gc.append(entry(1, 10).encode().unwrap(), 10, WalDurability::Buffered)
        .await
        .unwrap();

    // Mem replay returns the appended entry (in-RAM segment).
    let replayed = sink.replay().await.unwrap();
    assert_eq!(replayed.len(), 1);
    assert_eq!(replayed[0].txn_id, 1);
}

#[tokio::test]
async fn mem_sync_returns_ok() {
    let sink = Arc::new(WalSink::mem());
    let gc = tracked_group(Arc::clone(&sink));

    // Mem sync is a no-op; a Synced append still succeeds.
    gc.append(entry(1, 10).encode().unwrap(), 10, WalDurability::Synced)
        .await
        .unwrap();

    let replayed = sink.replay().await.unwrap();
    assert_eq!(replayed.len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn background_fsync_fires_for_buffered() {
    let dir = TempDir::new().unwrap();
    let sink = Arc::new(open_sink(&dir).await);
    let gc = Arc::new(tracked_group(Arc::clone(&sink)));

    gc.spawn_background_fsync(Duration::from_millis(30));

    // Append one Buffered entry (no inline fsync).
    gc.append(entry(1, 10).encode().unwrap(), 10, WalDurability::Buffered)
        .await
        .unwrap();

    // Inline fsync_count should be 0 (Buffered doesn't fsync inline).
    assert_eq!(gc.fsync_count(), 0);

    // Wait for the bg timer to fire — poll rather than a fixed sleep, since
    // a background fsync can take longer than a couple of its own 30ms
    // ticks to complete under CI-runner contention.
    poll_until(Duration::from_secs(10), || gc.fsync_count() >= 1).await;

    // Background fsync should have fired at least once.
    assert!(
        gc.fsync_count() >= 1,
        "expected bg fsync to fire, got {}",
        gc.fsync_count()
    );
}

/// Audit §1.5 regression: a failed background fsync must restore the dirty
/// flag so the next tick retries, instead of silently losing the unflushed
/// Buffered entries (unbounded data-at-risk window on a quiescent system).
///
/// A real failed sync after timer admission must re-arm dirty for retry.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dirty_flag_restored_after_failed_fsync() {
    let dir = TempDir::new().unwrap();
    let sink = Arc::new(open_sink(&dir).await);
    let gc = Arc::new(tracked_group(Arc::clone(&sink)));

    // Append a Buffered entry → dirty flag is set.
    gc.append(entry(1, 10).encode().unwrap(), 10, WalDurability::Buffered)
        .await
        .unwrap();
    assert!(gc.is_dirty(), "Buffered append must set the dirty flag");

    // Happy path: a successful sync_now() clears the dirty flag.
    gc.sync_now().await.unwrap();
    assert!(
        !gc.is_dirty(),
        "successful sync_now must clear the dirty flag"
    );

    // New bytes require a new generation, rather than already-covered sync.
    gc.append(entry(2, 11).encode().unwrap(), 11, WalDurability::Buffered)
        .await
        .unwrap();
    assert!(
        gc.take_dirty(),
        "timer admission clears dirty before demand"
    );
    sink.arm_fail_next_sync();
    assert!(gc.sync_now().await.is_err());
    assert!(
        gc.is_dirty(),
        "failed shared work must re-arm timer admission"
    );
    gc.sync_now().await.unwrap();
    assert!(!gc.is_dirty(), "successful retry clears dirty");
}

/// Audit §1.6 regression: `append_many` must write all payloads in ONE
/// leader window (one `append_batch` to the sink), so a partial write
/// quarantines the whole batch — no entry survives a partial batch to be
/// resurrected by recovery as a "committed" transaction the caller was told
/// failed. This test verifies the atomicity contract: all entries land
/// together and are replayable.
#[tokio::test]
async fn append_many_is_atomic_all_entries_land() {
    let dir = TempDir::new().unwrap();
    let sink = Arc::new(open_sink(&dir).await);
    let gc = tracked_group(Arc::clone(&sink));

    // A batch of 5 entries (txn_ids 1..=5) — all must land together.
    let entries: Vec<(Vec<u8>, u64)> = (1..=5u64)
        .map(|i| (entry(i, i * 10).encode().unwrap(), i * 10))
        .collect();
    gc.append_many(entries, WalDurability::Buffered)
        .await
        .unwrap();

    let replayed = sink.replay().await.unwrap();
    assert_eq!(
        replayed.len(),
        5,
        "all 5 batched entries must land — append_many is atomic"
    );
    let got: HashSet<u64> = replayed.iter().map(|e| e.txn_id).collect();
    let want: HashSet<u64> = (1..=5u64).collect();
    assert_eq!(got, want);
}

/// Audit §1.6 regression (task #531): `append_many` claims all-or-nothing
/// atomicity — a write failure mid-batch quarantines the whole batch so NO
/// entry survives to be resurrected by recovery as a "committed" transaction
/// the caller was told failed. The pre-existing happy-path test only proved
/// the success side (all land). This test injects a GENUINE failure through
/// the real Mem write path (`WalSink::append_batch` returns `Err` before any
/// frame is pushed — not a manually-asserted rollback), drives it through the
/// group-commit leader's single `append_batch` call in `lead_until_drained`,
/// and confirms:
///   1. `append_many` returns `Err` to the caller (circuit breaker fired);
///   2. a SUBSEQUENT replay sees ZERO of the batch's N>1 entries — no partial
///      survival, the actual property the doc comment guarantees.
#[tokio::test]
async fn append_many_write_failure_leaves_zero_entries() {
    let sink = Arc::new(WalSink::mem());
    let gc = tracked_group(Arc::clone(&sink));

    // Arm the NEXT append_batch (the batch's single leader write) to fail.
    sink.arm_fail_next_append_for_test();

    // A batch of 4 entries (N>1) — the whole batch flows through ONE
    // append_batch call, which the armed knob fails at the real write path.
    let entries: Vec<(Vec<u8>, u64)> = (1..=4u64)
        .map(|i| (entry(i, i * 10).encode().unwrap(), i * 10))
        .collect();
    let res = gc.append_many(entries, WalDurability::Buffered).await;

    assert!(
        res.is_err(),
        "append_many must surface the mid-batch write failure to the caller"
    );

    // The all-or-nothing claim: recovery must never replay a subset of a
    // failed batch. ZERO frames were pushed, so a fresh replay is empty.
    let replayed = sink.replay().await.unwrap();
    assert!(
        replayed.is_empty(),
        "a failed batch must leave NO entries behind (all-or-nothing); \
         replay saw {} — partial survival would resurrect a 'failed' commit",
        replayed.len()
    );

    // The injection is one-shot: the sink is healthy again, so a follow-up
    // batch of DIFFERENT entries lands whole — proving the failure quarantined
    // only the first batch, not the sink.
    let entries2: Vec<(Vec<u8>, u64)> = (10..=12u64)
        .map(|i| (entry(i, i * 10).encode().unwrap(), i * 10))
        .collect();
    gc.append_many(entries2, WalDurability::Buffered)
        .await
        .unwrap();
    let replayed2 = sink.replay().await.unwrap();
    let got: HashSet<u64> = replayed2.iter().map(|e| e.txn_id).collect();
    let want: HashSet<u64> = (10..=12u64).collect();
    assert_eq!(
        got, want,
        "after the one-shot injected failure the sink recovers; only the \
         SECOND batch's entries are present, never the first's"
    );
}

/// Audit §1.6 regression: an empty batch is a no-op (no append, no error).
#[tokio::test]
async fn append_many_empty_is_noop() {
    let sink = Arc::new(WalSink::mem());
    let gc = tracked_group(Arc::clone(&sink));

    gc.append_many(Vec::new(), WalDurability::Buffered)
        .await
        .unwrap();

    let replayed = sink.replay().await.unwrap();
    assert!(replayed.is_empty());
}

/// Audit §1.5 integration: the background fsync task, when running against
/// a healthy sink, clears the dirty flag within one interval. This confirms
/// the restore-on-error path does not accidentally prevent the happy-path
/// clearing (a regression where dirty is never cleared would hang readers
/// waiting for durability).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn background_fsync_clears_dirty_on_success() {
    let dir = TempDir::new().unwrap();
    let sink = Arc::new(open_sink(&dir).await);
    let gc = Arc::new(tracked_group(Arc::clone(&sink)));

    gc.spawn_background_fsync(Duration::from_millis(30));

    gc.append(entry(1, 10).encode().unwrap(), 10, WalDurability::Buffered)
        .await
        .unwrap();
    assert!(gc.is_dirty());

    // Wait for the bg fsync to fire and succeed (clearing dirty) — poll
    // rather than a fixed sleep, since this can take longer than a couple
    // of the timer's own 30ms ticks under CI-runner contention.
    //
    // Poll on BOTH conditions, not just `!is_dirty()`: the background task
    // (`spawn_background_fsync`) clears the dirty flag via `take_dirty()`
    // BEFORE calling `sync_now()`, which only increments `fsync_count()`
    // AFTER the fsync itself completes (see `wal_group_commit.rs`'s
    // `spawn_background_fsync`/`sync_now`). Polling on `!is_dirty()` alone
    // can observe the flag already cleared while `fsync_count()` hasn't
    // incremented yet, exiting the loop one tick too early (this exact race
    // fired on CI once with the single-condition version).
    poll_until(Duration::from_secs(10), || {
        !gc.is_dirty() && gc.fsync_count() >= 1
    })
    .await;

    assert!(
        !gc.is_dirty(),
        "successful background fsync must clear the dirty flag"
    );
    assert!(
        gc.fsync_count() >= 1,
        "background fsync must have fired at least once"
    );
}
