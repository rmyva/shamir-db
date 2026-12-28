// O(N) ack: test assertions on scc map cardinality — not a hot path.
#![allow(clippy::disallowed_methods)]

use super::helpers::{count_history_entries, make_gate, make_mvcc, make_mvcc_with_gate};
use crate::completion_tracker::State;
use crate::mvcc_store::{MvccStore, Retention};
use bytes::Bytes;
use futures::{Stream, StreamExt};
use shamir_storage::error::DbResult;
use shamir_storage::types::{KvOp, RecordKey};
use std::sync::atomic::Ordering;

#[tokio::test]
async fn gc_below_removes_old_versions_keeps_anchor() {
    let gate = make_gate();
    let mvcc = make_mvcc_with_gate(gate.clone());
    let _guard = gate.open_snapshot().await;

    let key = Bytes::from("gc_test");
    // Write 5 versions
    for i in 1..=5u32 {
        mvcc.set_versioned(RecordKey::from(key.clone()), Bytes::from(format!("v{i}")))
            .await
            .unwrap();
    }

    // C1: history has 5 entries (v1..v4 from when they were current,
    // plus v5 which IS the current version written into the log).
    let count_before = count_history_entries(&mvcc).await;
    assert_eq!(count_before, 5, "C1: 5 entries (4 old + current v5)");

    // GC below version 3: versions < 3 in history are v1 and v2.
    // Anchor = highest < 3 = v2, older one (v1) deleted.
    let deleted = mvcc.gc_below(3).await.unwrap();
    assert!(deleted >= 1, "should delete at least 1 old entry");

    let count_after = count_history_entries(&mvcc).await;
    assert!(count_after < count_before, "history should shrink");
}

#[tokio::test]
async fn gc_below_zero_deletes_nothing() {
    let gate = make_gate();
    let mvcc = make_mvcc_with_gate(gate.clone());
    let _guard = gate.open_snapshot().await;

    let key = Bytes::from("gc_noop");
    mvcc.set_versioned(RecordKey::from(key.clone()), Bytes::from("v1"))
        .await
        .unwrap();
    mvcc.set_versioned(RecordKey::from(key.clone()), Bytes::from("v2"))
        .await
        .unwrap();

    let deleted = mvcc.gc_below(0).await.unwrap();
    assert_eq!(deleted, 0);
}

#[tokio::test]
async fn gc_convenience_uses_min_alive() {
    let gate = make_gate();
    let mvcc = make_mvcc_with_gate(gate.clone());

    // No snapshots open → min_alive = last_committed = 0
    // Write some data without snapshot (no history archived)
    mvcc.set_versioned(RecordKey::from(Bytes::from("k")), Bytes::from("v"))
        .await
        .unwrap();

    let deleted = mvcc.gc().await.unwrap();
    assert_eq!(deleted, 0, "nothing to GC when no history");
}

// ----------------------------------------------------------------
// III.3 — GC prunes stale version_cache entries.
// ----------------------------------------------------------------

/// Core eviction: keys whose cached version is `< min_alive` are dropped
/// (so `version_of` returns 0) while the current entry in the log — and
/// therefore `get_at` — stays correct. A key at/above `min_alive` is
/// NOT evicted.
#[tokio::test]
async fn gc_evicts_stale_version_cache_entries() {
    let gate = make_gate();
    let mvcc = make_mvcc_with_gate(gate.clone());

    // Keep one snapshot open the whole time so writes go through the
    // versioned (history-archiving) path and populate version_cache.
    let _guard = gate.open_snapshot().await;

    // Two "old" keys, written early (low versions).
    let old_a = Bytes::from("old_a");
    let old_b = Bytes::from("old_b");
    mvcc.set_versioned(RecordKey::from(old_a.clone()), Bytes::from("a_val"))
        .await
        .unwrap();
    mvcc.set_versioned(RecordKey::from(old_b.clone()), Bytes::from("b_val"))
        .await
        .unwrap();
    let v_old_a = mvcc.version_of(&old_a);
    let v_old_b = mvcc.version_of(&old_b);
    assert!(v_old_a > 0 && v_old_b > 0);

    // A "fresh" key written at a high version.
    let fresh = Bytes::from("fresh");
    // Advance the version counter so `fresh` lands well above the olds.
    for _ in 0..10 {
        drop(gate.assign_next_version_guarded());
    }
    mvcc.set_versioned(RecordKey::from(fresh.clone()), Bytes::from("f_val"))
        .await
        .unwrap();
    let v_fresh = mvcc.version_of(&fresh);
    assert!(v_fresh > v_old_a && v_fresh > v_old_b);

    // Cache currently holds all three.
    assert_eq!(mvcc.inner.cells.len(), 3);

    // Advance min_alive to sit strictly above the old keys but at/below
    // the fresh key. With the snapshot still open at version 0, min_alive
    // would be 0 — so drop it first, then publish a committed marker so
    // min_alive == last_committed.
    let min_alive_target = v_old_b + 1; // > both olds, <= v_fresh
    assert!(min_alive_target <= v_fresh);
    let _floor_pin = gate.open_snapshot_at(min_alive_target).await;
    drop(_guard);
    gate.publish_committed_max(min_alive_target);
    assert_eq!(gate.min_alive(), min_alive_target);

    // GC. The history threshold here is irrelevant to cache pruning,
    // which always uses min_alive.
    mvcc.gc().await.unwrap();

    // Old keys (cv < min_alive) evicted → version_of == 0.
    assert_eq!(
        mvcc.version_of(&old_a),
        0,
        "stale old_a should be evicted from version_cache"
    );
    assert_eq!(
        mvcc.version_of(&old_b),
        0,
        "stale old_b should be evicted from version_cache"
    );
    // Fresh key (cv >= min_alive) retained.
    assert_eq!(
        mvcc.version_of(&fresh),
        v_fresh,
        "fresh key (cv >= min_alive) must NOT be evicted"
    );
    assert_eq!(mvcc.inner.cells.len(), 1, "cache should have shrunk to 1");

    // Current values remain readable from the log after eviction. With the
    // cache entries gone, get_at uses the direct-read path (cur_v=0 ≤ snap).
    let snap = min_alive_target + 100;
    assert_eq!(
        mvcc.get_at(old_a.as_ref(), snap).await.unwrap(),
        Some(Bytes::from("a_val")),
        "evicting the cache entry must not change the current value"
    );
    assert_eq!(
        mvcc.get_at(old_b.as_ref(), snap).await.unwrap(),
        Some(Bytes::from("b_val"))
    );
    assert_eq!(
        mvcc.get_at(fresh.as_ref(), snap).await.unwrap(),
        Some(Bytes::from("f_val"))
    );
}

/// Boundary: a key whose cached version equals `min_alive` is retained
/// (the rule is strict `<`, not `<=`).
#[tokio::test]
async fn gc_keeps_version_cache_entry_at_min_alive_boundary() {
    let gate = make_gate();
    let mvcc = make_mvcc_with_gate(gate.clone());
    let guard = gate.open_snapshot().await;

    let key = Bytes::from("boundary");
    mvcc.set_versioned(RecordKey::from(key.clone()), Bytes::from("v"))
        .await
        .unwrap();
    let cv = mvcc.version_of(&key);
    assert!(cv > 0);

    // Set min_alive EXACTLY to cv: entry must survive (cv >= min_alive).
    drop(guard);
    gate.publish_committed_max(cv);
    assert_eq!(gate.min_alive(), cv);

    mvcc.gc().await.unwrap();

    assert_eq!(
        mvcc.version_of(&key),
        cv,
        "entry at the min_alive boundary must be retained (strict < eviction)"
    );
}

/// The dangerous case the invariant protects: an entry is NOT evicted
/// while a live snapshot below its version still needs the history value.
/// We open a snapshot between v1 and v2, advance last_committed, run GC,
/// and confirm (a) the entry survives (a live snapshot is older than its
/// version), and (b) `get_at` at that old snapshot STILL returns the
/// archived v1 from history — the MVCC visibility contract holds.
#[tokio::test]
async fn gc_preserves_visibility_for_live_snapshot_below_cached_version() {
    let gate = make_gate();
    let mvcc = make_mvcc_with_gate(gate.clone());

    // Bootstrap snapshot at v0 — activates the versioned write-path for
    // the v1 write (so version_cache gets populated). Dropped once the
    // real reader is open, so it does not drag min_alive below v1.
    let bootstrap = gate.open_snapshot().await;

    let key = Bytes::from("vis");

    // v1 committed.
    mvcc.set_versioned(RecordKey::from(key.clone()), Bytes::from("v1"))
        .await
        .unwrap();
    let v1 = mvcc.version_of(&key);

    // Publish v1 so a snapshot can open AT v1, then open it: this snapshot
    // is the live reader that still needs v1 after v2 lands.
    gate.publish_committed_max(v1);
    let reader_snap = gate.open_snapshot().await;
    assert_eq!(reader_snap.version(), v1);
    // Now drop the v0 bootstrap so the reader at v1 is the oldest snapshot.
    drop(bootstrap);

    // v2 overwrites; v1 is archived to history (the reader snapshot at v1
    // is still active).
    mvcc.set_versioned(RecordKey::from(key.clone()), Bytes::from("v2"))
        .await
        .unwrap();
    let v2 = mvcc.version_of(&key);
    assert!(v2 > v1);

    // Advance last_committed past v2. But the live reader snapshot pins
    // min_alive down to v1, so the cache entry (cv == v2) is NOT < v1
    // and must NOT be evicted.
    for version in 1..=v2 + 50 {
        gate.completion().mark(version, State::Materialized);
    }
    gate.publish_committed_max(v2 + 50);
    assert_eq!(
        gate.min_alive(),
        v1,
        "live reader snapshot must pin min_alive to v1"
    );

    mvcc.gc().await.unwrap();

    // Entry retained (cv == v2 >= min_alive == v1).
    assert_eq!(
        mvcc.version_of(&key),
        v2,
        "entry needed by a live snapshot below its version must survive GC"
    );

    // Visibility contract: the live snapshot at v1 still sees v1 (slow
    // path, because cur_v (v2) > snapshot (v1) → scan history).
    assert_eq!(
        mvcc.get_at(key.as_ref(), reader_snap.version())
            .await
            .unwrap(),
        Some(Bytes::from("v1")),
        "snapshot below the cached version must still read the archived v1"
    );

    // And a snapshot at/after v2 sees v2 (direct-read path from log).
    assert_eq!(
        mvcc.get_at(key.as_ref(), v2).await.unwrap(),
        Some(Bytes::from("v2"))
    );
}

/// Even after an entry is legitimately evicted, a (hypothetical) read at
/// an OLD snapshot below the real version is still answered correctly,
/// BECAUSE eviction only ever happens once no such live snapshot exists.
/// This test exercises the "evict, then read at the boundary snapshot"
/// path to prove the post-eviction read returns the correct log entry
/// (the post-eviction contract) rather than a stale/incorrect one.
#[tokio::test]
async fn gc_evicted_key_read_at_boundary_snapshot_returns_main() {
    let gate = make_gate();
    let mvcc = make_mvcc_with_gate(gate.clone());
    let guard = gate.open_snapshot().await;

    let key = Bytes::from("evict_then_read");
    // Two versions: v1 (prior entry) and v2 (current entry), both in the log.
    mvcc.set_versioned(RecordKey::from(key.clone()), Bytes::from("v1"))
        .await
        .unwrap();
    mvcc.set_versioned(RecordKey::from(key.clone()), Bytes::from("v2"))
        .await
        .unwrap();
    let v2 = mvcc.version_of(&key);

    // Move min_alive strictly above v2 (no live snapshots), making the
    // entry redundant: every surviving/ future snapshot is >= min_alive
    // > v2, so none can observe v1.
    drop(guard);
    for version in 1..=v2 + 1 {
        gate.completion().mark(version, State::Materialized);
    }
    gate.publish_committed_max(v2 + 1);
    assert_eq!(gate.min_alive(), v2 + 1);

    mvcc.gc().await.unwrap();
    assert_eq!(mvcc.version_of(&key), 0, "redundant entry evicted");

    // A read at exactly min_alive (the lowest a fresh snapshot could be):
    // cur_v = 0 (cell evicted) → log range-scan → finds v2
    // (the anchor, still in the log). The log is the sole source of truth;
    // v2 survives as the anchor.
    assert_eq!(
        mvcc.get_at(key.as_ref(), v2 + 1).await.unwrap(),
        Some(Bytes::from("v2")),
        "post-eviction read returns v2 from the log (anchor kept by gc)"
    );
}

// ================================================================
// C1 — vacuum-guard tests.
// ================================================================

/// C1 guarantee: vacuum never reclaims the current version.
#[tokio::test]
async fn c1_vacuum_never_reclaims_current() {
    use crate::version_codec::encode_version_key;

    let mvcc = make_mvcc(); // CurrentOnly — max_count=0

    let key = Bytes::from("c1_sacred");
    let mut latest_val = Bytes::new();
    for i in 1..=5u32 {
        latest_val = Bytes::from(format!("v{i}"));
        mvcc.set_versioned(RecordKey::from(key.clone()), latest_val.clone())
            .await
            .unwrap();
    }

    // After 5 writes with eager vacuum, only the current version survives.
    let cur_v = mvcc.version_of(&key);
    let log_val = mvcc
        .history_store()
        .get(encode_version_key(&key, cur_v).into())
        .await
        .unwrap();
    assert_eq!(
        log_val, latest_val,
        "C1: current version must survive vacuum"
    );

    // A10 anchor deferral: current (v5) + deferred previous (v4) = 2 entries.
    let hist = count_history_entries(&mvcc).await;
    assert_eq!(
        hist, 2,
        "C1+A10: current + deferred anchor survive vacuum = 2"
    );
}

/// C1 guarantee: the tombstone (current after delete) survives vacuum.
#[tokio::test]
async fn c1_vacuum_keeps_tombstone_current() {
    use crate::version_codec::encode_version_key;

    let mvcc = make_mvcc(); // CurrentOnly

    let key = Bytes::from("c1_tomb");
    mvcc.set_versioned(RecordKey::from(key.clone()), Bytes::from("val"))
        .await
        .unwrap();
    let del_v = mvcc
        .delete_versioned(RecordKey::from(key.clone()))
        .await
        .unwrap();

    // The tombstone is the current version for this key — it must survive.
    let tombstone = mvcc
        .history_store()
        .get(encode_version_key(&key, del_v).into())
        .await
        .unwrap();
    assert_eq!(
        tombstone,
        Bytes::new(),
        "C1: delete tombstone must survive vacuum"
    );
}

// ================================================================
// Rows written by commits: noted, then swept by the background task.
// ================================================================

/// One commit of `rows`; `None` deletes. History is written, not yet durable.
async fn commit_rows(mvcc: &MvccStore, rows: &[(&'static str, Option<&'static str>)]) -> u64 {
    let ops = rows
        .iter()
        .map(|(key, value)| match value {
            Some(value) => KvOp::Set(RecordKey::from(Bytes::from(*key)), Bytes::from(*value)),
            None => KvOp::Remove(RecordKey::from(Bytes::from(*key))),
        })
        .collect();
    let guard = mvcc.inner.gate.assign_next_version_guarded();
    let version = guard.version();
    mvcc.apply_committed_ops(ops, version).await.unwrap();
    guard.commit();
    version
}

/// Everything the background task does with the rows that are due.
async fn sweep(mvcc: &MvccStore) {
    for row in mvcc.take_superseded() {
        mvcc.vacuum_superseded(row).await.unwrap();
    }
}

#[tokio::test]
async fn a_sweep_leaves_the_current_version_of_updated_and_deleted_rows() {
    let mvcc = make_mvcc();
    mvcc.set_test_now(1);
    commit_rows(&mvcc, &[("a", Some("a1")), ("b", Some("b1"))]).await;
    commit_rows(&mvcc, &[("a", Some("a2"))]).await;
    let last = commit_rows(&mvcc, &[("a", Some("a3")), ("b", None)]).await;
    for version in 1..=last {
        mvcc.inner.gate.mark_durable(version);
    }
    assert_eq!(count_history_entries(&mvcc).await, 5);

    sweep(&mvcc).await;
    assert_eq!(count_history_entries(&mvcc).await, 5, "not due yet");

    mvcc.set_test_now(40_000);
    sweep(&mvcc).await;
    assert_eq!(count_history_entries(&mvcc).await, 1, "`b` is forgotten");
    let current = mvcc.get_current_bytes(b"a").await.unwrap();
    assert_eq!(current, Some(Bytes::from("a3")));
    assert_eq!(mvcc.get_current_bytes(b"b").await.unwrap(), None);
    assert!(
        mvcc.inner.superseded.is_empty(),
        "nothing is left to look at"
    );
}

#[tokio::test]
async fn a_sweep_waits_until_the_new_version_is_durable() {
    let mvcc = make_mvcc();
    mvcc.set_test_now(1);
    let first = commit_rows(&mvcc, &[("a", Some("a1"))]).await;
    mvcc.inner.gate.mark_durable(first);
    let second = commit_rows(&mvcc, &[("a", Some("a2"))]).await;

    mvcc.set_test_now(40_000);
    sweep(&mvcc).await;
    assert_eq!(count_history_entries(&mvcc).await, 2);

    mvcc.inner.gate.mark_durable(second);
    mvcc.set_test_now(80_000);
    sweep(&mvcc).await;
    assert_eq!(count_history_entries(&mvcc).await, 1);
}

#[tokio::test]
async fn a_sweep_keeps_what_a_snapshot_reads_until_it_closes() {
    let mvcc = make_mvcc();
    mvcc.set_test_now(1);
    let first = commit_rows(&mvcc, &[("a", Some("a1"))]).await;
    let snapshot = mvcc.inner.gate.open_snapshot().await;
    let second = commit_rows(&mvcc, &[("a", None)]).await;
    mvcc.inner.gate.mark_durable(first);
    mvcc.inner.gate.mark_durable(second);

    mvcc.set_test_now(40_000);
    sweep(&mvcc).await;
    let seen = mvcc.get_at(b"a", first).await.unwrap();
    assert_eq!(seen, Some(Bytes::from("a1")));

    // The row is never written again: the sweep itself has to come back.
    drop(snapshot);
    mvcc.set_test_now(80_000);
    sweep(&mvcc).await;
    assert_eq!(count_history_entries(&mvcc).await, 0);
}

#[tokio::test]
async fn a_sweep_obeys_the_count_and_the_age_of_the_retention() {
    let by_count = make_mvcc();
    let by_age = make_mvcc();
    let keep = |max_count, max_age_secs| Retention {
        max_age_secs,
        max_count,
        min_count: None,
    };
    by_count.set_retention(keep(Some(2), None)).unwrap();
    by_age.set_retention(keep(None, Some(100))).unwrap();
    for mvcc in [&by_count, &by_age] {
        mvcc.set_test_now(1);
        for value in ["1", "2", "3", "4"] {
            // Two rows share each commit, and with it the commit time.
            let version = commit_rows(mvcc, &[("a", Some(value)), ("b", Some(value))]).await;
            mvcc.inner.gate.mark_durable(version);
        }
        mvcc.set_test_now(40_000);
        sweep(mvcc).await;
    }
    let kept = by_count.history_of(b"a").await.unwrap().len();
    // max_count counts old versions: two old ones plus the current version.
    assert_eq!(kept, 3, "two old versions plus the current one");
    assert_eq!(count_history_entries(&by_age).await, 8, "all are young");

    by_age.set_test_now(200_000);
    sweep(&by_age).await;
    assert_eq!(
        count_history_entries(&by_age).await,
        2,
        "both rows are swept"
    );
}

#[tokio::test]
async fn a_table_that_keeps_its_history_is_not_swept() {
    let mvcc = make_mvcc();
    mvcc.set_retention(Retention::keep_history()).unwrap();
    mvcc.set_test_now(1);
    for value in ["1", "2", "3"] {
        let version = commit_rows(&mvcc, &[("a", Some(value))]).await;
        mvcc.inner.gate.mark_durable(version);
    }
    mvcc.set_test_now(40_000);
    sweep(&mvcc).await;
    assert_eq!(count_history_entries(&mvcc).await, 3);
}

/// The drain writes the older version first; without a cell it would name it
/// the current one.
#[tokio::test]
async fn a_cell_stays_until_its_version_is_in_history() {
    let mvcc = make_mvcc();
    let mut ops = Vec::new();
    for (key, value) in [("k", "old"), ("k", "new"), ("other", "x")] {
        let guard = mvcc.inner.gate.assign_next_version_guarded();
        let version = guard.version();
        let op = vec![KvOp::Set(Bytes::from(key).into(), Bytes::from(value))];
        mvcc.apply_committed_visible(&op, version);
        guard.commit();
        ops.push((version, op));
    }
    mvcc.gc().await.unwrap();

    mvcc.write_committed_to_history(&ops[0].1, ops[0].0)
        .await
        .unwrap();
    assert_eq!(
        mvcc.get_current_bytes(b"k").await.unwrap(),
        Some(Bytes::from("new"))
    );
}

// ================================================================
// A running scan outside a transaction holds its floor.
// ================================================================

/// Six rows `a`..`f` in one durable commit.
async fn six_rows(mvcc: &MvccStore) {
    let rows = [
        ("a", Some("a1")),
        ("b", Some("b1")),
        ("c", Some("c1")),
        ("d", Some("d1")),
        ("e", Some("e1")),
        ("f", Some("f1")),
    ];
    let version = commit_rows(mvcc, &rows).await;
    mvcc.inner.gate.mark_durable(version);
}

async fn read_to_end(
    stream: &mut (impl Stream<Item = DbResult<Vec<(Bytes, Bytes)>>> + Unpin),
) -> Vec<(Bytes, Bytes)> {
    let mut rows = Vec::new();
    while let Some(batch) = stream.next().await {
        rows.extend(batch.unwrap());
    }
    rows
}

#[tokio::test]
async fn a_sweep_keeps_what_a_running_scan_reads() {
    let mvcc = make_mvcc();
    mvcc.set_test_now(1);
    six_rows(&mvcc).await;
    let mut scan = mvcc.current_stream(2);
    assert_eq!(scan.next().await.unwrap().unwrap().len(), 2);

    let update = commit_rows(&mvcc, &[("f", Some("f2"))]).await;
    mvcc.inner.gate.mark_durable(update);
    mvcc.set_test_now(40_000);
    sweep(&mvcc).await;

    let rest = read_to_end(&mut scan).await;
    assert_eq!(rest.len(), 4, "{rest:?}");
    assert_eq!(rest[3], (Bytes::from("f"), Bytes::from("f1")));

    drop(scan);
    mvcc.set_test_now(80_000);
    sweep(&mvcc).await;
    assert_eq!(count_history_entries(&mvcc).await, 6, "`f1` goes after it");
}

#[tokio::test]
async fn a_sweep_keeps_what_a_scan_as_of_an_older_version_reads() {
    let mvcc = make_mvcc();
    mvcc.set_test_now(1);
    six_rows(&mvcc).await;
    let first = mvcc.inner.gate.last_committed();
    let mut scan = mvcc.snapshot_stream(2, first);
    assert_eq!(scan.next().await.unwrap().unwrap().len(), 2);

    let update = commit_rows(&mvcc, &[("f", Some("f2"))]).await;
    mvcc.inner.gate.mark_durable(update);
    mvcc.set_test_now(40_000);
    sweep(&mvcc).await;

    let rest = read_to_end(&mut scan).await;
    assert_eq!(rest.last(), Some(&(Bytes::from("f"), Bytes::from("f1"))));
}

#[tokio::test]
async fn a_scan_dropped_half_way_releases_its_floor() {
    let mvcc = make_mvcc();
    mvcc.set_test_now(1);
    six_rows(&mvcc).await;
    let mut scan = mvcc.current_stream(2);
    scan.next().await.unwrap().unwrap();
    let floor = mvcc.inner.gate.last_committed();
    let update = commit_rows(&mvcc, &[("f", Some("f2"))]).await;
    mvcc.inner.gate.mark_durable(update);
    assert_eq!(mvcc.inner.gate.min_alive(), floor);
    assert!(
        mvcc.inner.gate.active_snapshots_empty(),
        "not a transaction"
    );

    drop(scan);
    assert_eq!(mvcc.inner.gate.min_alive(), update);
    mvcc.set_test_now(40_000);
    sweep(&mvcc).await;
    assert_eq!(count_history_entries(&mvcc).await, 6);
}

/// One write outside a transaction, published.
async fn set(mvcc: &MvccStore, key: &'static str, value: &'static str) {
    let version = mvcc
        .set_versioned(RecordKey::from(Bytes::from(key)), Bytes::from(value))
        .await
        .unwrap();
    mvcc.inner.gate.publish_committed_max(version);
}

#[tokio::test]
async fn writes_during_a_scan_keep_what_it_reads_and_stay_targeted() {
    let mvcc = make_mvcc();
    for k in ["a", "b", "c", "d", "e", "f"] {
        set(&mvcc, k, "old").await;
    }
    let mut scan = mvcc.current_stream(2);
    scan.next().await.unwrap().unwrap();

    // The second write is the one that drops the version before the first.
    set(&mvcc, "f", "new1").await;
    set(&mvcc, "f", "new2").await;

    let rest = read_to_end(&mut scan).await;
    assert_eq!(rest.last(), Some(&(Bytes::from("f"), Bytes::from("old"))));
    assert!(!mvcc.inner.vacuum_needs_scan.load(Ordering::Acquire));
}
