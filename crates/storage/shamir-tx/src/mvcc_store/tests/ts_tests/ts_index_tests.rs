//! Phase 3 — ts-index tests.
//!
//! Verify the in-memory `(ts, version)` TreeIndex provides O(log N) lookups
//! for `version_at_or_before_ts` and rebuilds correctly on open.

use std::sync::Arc;

use bytes::Bytes;
use shamir_storage::storage_in_memory::InMemoryStore;

use crate::mvcc_store::tests::gc::helpers::{make_gate, make_mvcc};
use crate::mvcc_store::tests::gc::test_stores::make_failing_history_mvcc;
use crate::mvcc_store::MvccStore;
use crate::repo_tx_gate::RepoTxGate;
use shamir_storage::types::{KvOp, RecordKey};

/// Basic: write N versions with distinct timestamps, query returns correct max version.
#[tokio::test]
async fn ts_index_basic() {
    let mvcc = make_mvcc();
    // Freeze clock and write versions at distinct timestamps.
    mvcc.set_test_now(1000);
    let v1 = mvcc
        .set_versioned(RecordKey::from(Bytes::from("k1")), Bytes::from("val1"))
        .await
        .unwrap();

    mvcc.set_test_now(2000);
    let v2 = mvcc
        .set_versioned(RecordKey::from(Bytes::from("k2")), Bytes::from("val2"))
        .await
        .unwrap();

    mvcc.set_test_now(3000);
    let v3 = mvcc
        .set_versioned(RecordKey::from(Bytes::from("k3")), Bytes::from("val3"))
        .await
        .unwrap();

    // Query at ts=2500 should return v2 (ts=2000 ≤ 2500, ts=3000 > 2500).
    let result = mvcc.version_at_or_before_ts(2500).await.unwrap();
    assert_eq!(result, Some(v2));

    // Query at ts=3000 should return v3.
    let result = mvcc.version_at_or_before_ts(3000).await.unwrap();
    assert_eq!(result, Some(v3));

    // Query at ts=999 should return None (all versions have ts >= 1000).
    let result = mvcc.version_at_or_before_ts(999).await.unwrap();
    assert_eq!(result, None);

    // Query at ts=1000 should return v1.
    let result = mvcc.version_at_or_before_ts(1000).await.unwrap();
    assert_eq!(result, Some(v1));

    let result = mvcc.version_at_or_before_ts(u64::MAX).await.unwrap();
    assert_eq!(result, Some(v3));
}

/// Compare new O(log N) ts-index result with old O(total) scan on random queries.
#[tokio::test]
async fn ts_index_byte_identical_to_scan() {
    let mvcc = make_mvcc();

    // Write 20 versions at various timestamps.
    let timestamps = [
        100, 200, 200, 300, 500, 500, 500, 700, 800, 900, 1000, 1100, 1200, 1300, 1400, 1500, 1600,
        1700, 1800, 1900,
    ];
    for (i, &ts) in timestamps.iter().enumerate() {
        mvcc.set_test_now(ts);
        let key = format!("key-{}", i);
        mvcc.set_versioned(RecordKey::from(Bytes::from(key)), Bytes::from("v"))
            .await
            .unwrap();
    }

    // Query at 100 different timestamps and compare index vs scan.
    let query_points = [
        0,
        50,
        100,
        150,
        200,
        250,
        300,
        450,
        500,
        600,
        700,
        750,
        800,
        850,
        900,
        950,
        1000,
        1050,
        1100,
        1500,
        1800,
        1900,
        2000,
        u64::MAX,
    ];
    for &ts in &query_points {
        let from_index = mvcc.version_at_or_before_ts(ts).await.unwrap();
        let from_scan = mvcc.version_at_or_before_ts_scan(ts).await;
        assert_eq!(
            from_index, from_scan,
            "Mismatch at query ts={}: index={:?}, scan={:?}",
            ts, from_index, from_scan
        );
    }
}

#[tokio::test]
async fn rv_tx_b40374fd_index_selects_largest_version_with_decreasing_timestamps() {
    let mvcc = make_mvcc();
    mvcc.ts_index_insert(2_000, 1);
    mvcc.ts_index_insert(1_000, 2);
    mvcc.ts_index_insert(1_000, 3);
    assert_eq!(mvcc.ts_index_query(2_500), Some(3));
    assert_eq!(mvcc.ts_index_query(1_000), Some(3));
    assert_eq!(mvcc.ts_index_query(999), None);
}

#[tokio::test]
async fn rv_tx_e59fb9ac_rebuild_failure_leaves_index_unready_for_retry() {
    let gate = make_gate();
    let (writer, history) = make_failing_history_mvcc(Arc::clone(&gate));
    writer.set_test_now(10);
    let version = writer
        .set_versioned(
            RecordKey::from(Bytes::from_static(b"timestamp-history")),
            Bytes::from_static(b"value"),
        )
        .await
        .unwrap();
    writer.drain_to_history().await.unwrap();

    // A cold store shares persisted history and the gate, but starts with an empty index.
    let mvcc = MvccStore::new(history.clone(), gate);
    history
        .fail_scan
        .store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(mvcc.ts_index_rebuild().await.is_err());
    assert!(!mvcc
        .inner
        .ts_index_ready
        .load(std::sync::atomic::Ordering::Acquire));
    history
        .fail_scan
        .store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(mvcc.version_at_or_before_ts(10).await.is_err());
    assert!(!mvcc
        .inner
        .ts_index_ready
        .load(std::sync::atomic::Ordering::Acquire));
    assert_eq!(
        mvcc.version_at_or_before_ts(10).await.unwrap(),
        Some(version)
    );
    assert!(mvcc
        .inner
        .ts_index_ready
        .load(std::sync::atomic::Ordering::Acquire));
}

/// Rebuild on open: create MvccStore, write versions, create a NEW MvccStore
/// with the same history store, verify the ts-index is rebuilt and produces
/// correct results.
#[tokio::test]
async fn ts_index_rebuilds_on_open() {
    let gate = make_gate();
    let history: Arc<dyn shamir_storage::types::Store> = Arc::new(InMemoryStore::new());
    let mvcc = MvccStore::new(Arc::clone(&history), Arc::clone(&gate));

    // Write versions with distinct timestamps.
    mvcc.set_test_now(1000);
    let _v1 = mvcc
        .set_versioned(RecordKey::from(Bytes::from("k1")), Bytes::from("val1"))
        .await
        .unwrap();

    mvcc.set_test_now(2000);
    let v2 = mvcc
        .set_versioned(RecordKey::from(Bytes::from("k2")), Bytes::from("val2"))
        .await
        .unwrap();

    mvcc.set_test_now(3000);
    let v3 = mvcc
        .set_versioned(RecordKey::from(Bytes::from("k3")), Bytes::from("val3"))
        .await
        .unwrap();

    // Create a NEW MvccStore with the SAME history (simulates restart/open).
    let gate2 = Arc::new(RepoTxGate::fresh());
    let mvcc2 = MvccStore::new(Arc::clone(&history), gate2);

    // The new store has an empty ts_index — first query triggers rebuild.
    let result = mvcc2.version_at_or_before_ts(2500).await.unwrap();
    assert_eq!(result, Some(v2));

    let result = mvcc2.version_at_or_before_ts(3000).await.unwrap();
    assert_eq!(result, Some(v3));

    let result = mvcc2.version_at_or_before_ts(999).await.unwrap();
    assert_eq!(result, None);
}

/// Audit 2.1 regression: under sustained overwrites of the same key with the
/// default `CurrentOnly` retention and no live snapshots, the in-memory
/// `ts_index` must be PRUNED in lockstep with the history versions the vacuum
/// fast path reclaims — it must NOT grow one entry per write forever.
///
/// Before the fix, `ts_index_insert` fired on every write and NOTHING ever
/// removed an entry, so `ts_index_len()` climbed to the total write count
/// (unbounded memory). After the fix, each reclaimed history version drops its
/// matching `(ts, version)` index entry, so the index stays bounded to roughly
/// the live (current + one-generation-deferred) versions.
#[tokio::test]
async fn ts_index_pruned_by_vacuum_fast_path() {
    let mvcc = make_mvcc();
    let key = Bytes::from("hot-key");

    // Overwrite the SAME key many times at monotonically-increasing ts.
    let writes = 200u64;
    for i in 0..writes {
        mvcc.set_test_now(1000 + i);
        mvcc.set_versioned(RecordKey::from(key.clone()), Bytes::from(format!("v{i}")))
            .await
            .unwrap();
    }

    // The vacuum fast path (CurrentOnly + no snapshots) reclaims old versions
    // one generation behind, so only a small constant number of versions —
    // and thus ts_index entries — survive. Assert the index did NOT grow with
    // the write count (a bound well under the pre-fix `writes` figure).
    let len = mvcc.ts_index_len();
    assert!(
        len <= 4,
        "ts_index grew to {len} entries after {writes} overwrites — vacuum \
         must prune the index in lockstep with history reclaim (bounded, not O(writes))"
    );

    // The as-of-ts query for the freshest ts still resolves to the current
    // version — pruning stale entries must not break live lookups.
    let latest = mvcc.version_at_or_before_ts(u64::MAX).await.unwrap();
    assert_eq!(latest, Some(writes)); // monotonic version allocation
}

/// Concurrent safety: 8 writers + readers operating simultaneously — no panics,
/// no incorrect results under contention.
#[tokio::test]
async fn ts_index_concurrent_safe() {
    use std::sync::Arc;

    let gate = make_gate();
    let history: Arc<dyn shamir_storage::types::Store> = Arc::new(InMemoryStore::new());
    let mvcc = Arc::new(MvccStore::new(history, gate));

    let num_writers = 8;
    let writes_per_writer = 50;

    // Spawn writers.
    let mut handles = Vec::new();
    for w in 0..num_writers {
        let mvcc_clone = Arc::clone(&mvcc);
        handles.push(tokio::spawn(async move {
            for i in 0..writes_per_writer {
                let ts = (w * 1000 + i * 10 + 100) as u64;
                mvcc_clone.set_test_now(ts);
                let key = format!("w{}-k{}", w, i);
                mvcc_clone
                    .set_versioned(RecordKey::from(Bytes::from(key)), Bytes::from("data"))
                    .await
                    .unwrap();
            }
        }));
    }

    // Spawn readers concurrently.
    for _ in 0..8 {
        let mvcc_clone = Arc::clone(&mvcc);
        handles.push(tokio::spawn(async move {
            for ts in (0..8000).step_by(100) {
                // Should not panic or produce incorrect results.
                let _ = mvcc_clone.version_at_or_before_ts(ts).await.unwrap();
            }
        }));
    }

    // Await all.
    for h in handles {
        h.await.unwrap();
    }

    // Final sanity: query at a high ts should return SOME version.
    let result = mvcc.version_at_or_before_ts(u64::MAX).await.unwrap();
    assert!(result.is_some());

    // Total versions written = num_writers * writes_per_writer.
    // The max version returned should be that total (monotonic allocation).
    let total = (num_writers * writes_per_writer) as u64;
    assert_eq!(result, Some(total));
}

/// A commit counts at its commit time before the drain has moved it into the
/// history, and at the same time after.
#[tokio::test]
async fn a_commit_not_yet_drained_is_found_by_its_time() {
    let gate = make_gate();
    let mvcc = MvccStore::new(Arc::new(InMemoryStore::new()), gate.clone());
    let commit = |now: u64| {
        mvcc.set_test_now(now);
        let version = gate.assign_next_version();
        let ops = vec![KvOp::Set(
            Bytes::from_static(b"k").into(),
            Bytes::from(now.to_string()),
        )];
        mvcc.apply_committed_visible(&ops, version);
        gate.publish_committed_max(version);
        (version, ops)
    };
    let (first, first_ops) = commit(1000);
    let (second, second_ops) = commit(2000);
    mvcc.set_test_now(9000);

    for (version, ops) in [(first, first_ops), (second, second_ops)] {
        for (ts, expected) in [(999, None), (1999, Some(first)), (2000, Some(second))] {
            assert_eq!(mvcc.version_at_or_before_ts(ts).await.unwrap(), expected);
        }
        mvcc.write_committed_to_history(&ops, version)
            .await
            .unwrap();
        mvcc.gc_overlay_to(version);
    }
    assert_eq!(
        mvcc.version_at_or_before_ts(2000).await.unwrap(),
        Some(second)
    );
}

/// The entry in the WAL carries a slightly earlier time than the one stored.
#[tokio::test]
async fn a_replay_keeps_the_stored_time_and_uses_its_own_without_one() {
    let mvcc = make_mvcc();
    let ops = vec![KvOp::Set(
        Bytes::from_static(b"k").into(),
        Bytes::from_static(b"v"),
    )];
    mvcc.set_test_now(2000);
    mvcc.write_committed_to_history(&ops, 1).await.unwrap();
    mvcc.set_test_now(9000);
    for (version, header) in [(1, 1990), (2, 3000)] {
        mvcc.write_replayed_to_history(&ops, version, Some(header))
            .await
            .unwrap();
    }

    for (ts, expected) in [
        (1999, None),
        (2000, Some(1)),
        (2999, Some(1)),
        (3000, Some(2)),
    ] {
        assert_eq!(mvcc.version_at_or_before_ts_scan(ts).await, expected);
    }
    assert_eq!(mvcc.pending_ts_len(), 0);
}
