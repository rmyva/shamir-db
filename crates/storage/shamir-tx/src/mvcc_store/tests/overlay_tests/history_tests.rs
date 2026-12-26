use crate::mvcc_store::tests::gc::helpers::{
    archived_count, make_gate, make_mvcc, make_mvcc_with_gate,
};
use crate::mvcc_store::{ts_key, MvccStore, Retention};
use crate::repo_tx_gate::RepoTxGate;
use bytes::Bytes;
use shamir_storage::types::RecordKey;
use std::sync::Arc;

// ========================================================================
// T4-history — history_of
// ========================================================================

#[tokio::test]
async fn history_of_returns_empty_for_unknown_key() {
    let mvcc = make_mvcc();
    let timeline = mvcc.history_of(b"absent").await.unwrap();
    assert!(timeline.is_empty(), "an unknown key has no timeline");
}

/// A key written three times must yield three timeline entries
/// (v1, v2, v3 — all from the single `history` log), ascending by
/// version, each carrying its value and its recorded commit timestamp.
#[tokio::test]
async fn history_of_three_writes_full_timeline_with_ts() {
    let mvcc = make_mvcc();
    // Default retention is CurrentOnly (max_count = 0) — vacuum
    // reclaims every archived version right after each write. To
    // observe a multi-version timeline we must opt into KeepHistory.
    mvcc.set_retention(Retention::keep_history()).unwrap();

    // Freeze the clock so each version gets a distinct, known ts.
    mvcc.set_test_now(1_000);
    mvcc.set_versioned(RecordKey::from(Bytes::from("k")), Bytes::from("v1"))
        .await
        .unwrap();
    mvcc.set_test_now(2_000);
    mvcc.set_versioned(RecordKey::from(Bytes::from("k")), Bytes::from("v2"))
        .await
        .unwrap();
    mvcc.set_test_now(3_000);
    mvcc.set_versioned(RecordKey::from(Bytes::from("k")), Bytes::from("v3"))
        .await
        .unwrap();

    let timeline = mvcc.history_of(b"k").await.unwrap();
    assert_eq!(
        timeline.len(),
        3,
        "three writes → three timeline entries (2 archived + 1 current)"
    );

    // Ascending by version.
    let versions: Vec<u64> = timeline.iter().map(|e| e.version).collect();
    assert_eq!(versions, vec![1, 2, 3]);
    assert!(
        versions.windows(2).all(|w| w[0] < w[1]),
        "timeline must be ascending by version"
    );

    // Values line up per version.
    let values: Vec<&[u8]> = timeline.iter().map(|e| e.value.as_ref()).collect();
    assert_eq!(values, vec![b"v1".as_slice(), b"v2", b"v3"]);

    // ts per version (T1c) — each matches the frozen clock at its write.
    let ts: Vec<Option<u64>> = timeline.iter().map(|e| e.ts_millis).collect();
    assert_eq!(ts, vec![Some(1_000), Some(2_000), Some(3_000)]);

    mvcc.set_test_now(0);
}

/// A deleted key contributes its prior versions plus the tombstone —
/// all from the log, in ascending version order.
#[tokio::test]
async fn history_of_deleted_key_keeps_prior_versions() {
    let mvcc = make_mvcc();
    mvcc.set_retention(Retention::keep_history()).unwrap();

    mvcc.set_versioned(RecordKey::from(Bytes::from("k")), Bytes::from("v1"))
        .await
        .unwrap();
    mvcc.set_versioned(RecordKey::from(Bytes::from("k")), Bytes::from("v2"))
        .await
        .unwrap();
    // C1: delete writes a tombstone (empty value) into the log.
    mvcc.delete_versioned(RecordKey::from(Bytes::from("k")))
        .await
        .unwrap();

    let timeline = mvcc.history_of(b"k").await.unwrap();
    // v1 + v2 (prior log entries) + v3 (tombstone, also in the log).
    assert_eq!(timeline.len(), 3);
    let versions: Vec<u64> = timeline.iter().map(|e| e.version).collect();
    assert_eq!(versions, vec![1, 2, 3]);
    let values: Vec<&[u8]> = timeline.iter().map(|e| e.value.as_ref()).collect();
    assert_eq!(values, vec![b"v1".as_slice(), b"v2", b""]);
}

/// Two keys must not bleed into each other's timelines — a prefix
/// collision (`"k"` vs `"kk"`) must keep them separate.
#[tokio::test]
async fn history_of_isolates_prefix_collisions() {
    let mvcc = make_mvcc();
    mvcc.set_retention(Retention::keep_history()).unwrap();

    mvcc.set_versioned(RecordKey::from(Bytes::from("k")), Bytes::from("a"))
        .await
        .unwrap();
    mvcc.set_versioned(RecordKey::from(Bytes::from("kk")), Bytes::from("b"))
        .await
        .unwrap();

    let tl_k = mvcc.history_of(b"k").await.unwrap();
    let tl_kk = mvcc.history_of(b"kk").await.unwrap();

    assert_eq!(tl_k.len(), 1, "\"k\" has one entry");
    assert_eq!(tl_k[0].value, Bytes::from("a"));
    assert_eq!(tl_kk.len(), 1, "\"kk\" has one entry");
    assert_eq!(tl_kk[0].value, Bytes::from("b"));
}

// ========================================================================
// T4-purge — purge_below_ts
// ========================================================================

/// Core case: a key written three times (v1, v2 prior; v3 current).
/// Purging with a cutoff that falls BETWEEN v1's and v2's commit ts
/// reclaims v1 only — v2 (newer than cutoff) and v3 (current) survive.
#[tokio::test]
async fn purge_below_ts_reclaims_only_older_than_cutoff() {
    let mvcc = make_mvcc();
    mvcc.set_retention(Retention::keep_history()).unwrap();

    // v1 @ ts=1_000, v2 @ ts=2_000, v3 @ ts=3_000 (all same key).
    mvcc.set_test_now(1_000);
    mvcc.set_versioned(RecordKey::from(Bytes::from("k")), Bytes::from("v1"))
        .await
        .unwrap();
    mvcc.set_test_now(2_000);
    mvcc.set_versioned(RecordKey::from(Bytes::from("k")), Bytes::from("v2"))
        .await
        .unwrap();
    mvcc.set_test_now(3_000);
    mvcc.set_versioned(RecordKey::from(Bytes::from("k")), Bytes::from("v3"))
        .await
        .unwrap();

    // Before purge: two archived versions (v1, v2).
    assert_eq!(archived_count(&mvcc, b"k").await, 2);

    // Cutoff at 2_500: v1 was replaced at 2_000, v2 at 3_000.
    let deleted = mvcc.purge_below_ts(2_500).await.unwrap();
    assert_eq!(deleted, 1, "only v1 is older than the cutoff");

    // v2 survives; v1 is gone.
    let timeline = mvcc.history_of(b"k").await.unwrap();
    let versions: Vec<u64> = timeline.iter().map(|e| e.version).collect();
    assert_eq!(versions, vec![2, 3], "v2 (prior) + v3 (current) remain");
    assert!(!versions.contains(&1), "v1 must be purged");

    mvcc.set_test_now(0);
}

/// Sacred floor: with a live snapshot pinning `min_alive`, purge
/// does NOT reclaim any snapshot-protected version — even one
/// whose ts is older than the cutoff.
#[tokio::test]
async fn purge_below_ts_respects_live_snapshot_floor() {
    let gate = make_gate();
    let mvcc = make_mvcc_with_gate(gate.clone());
    mvcc.set_retention(Retention::keep_history()).unwrap();

    // v1 @ ts=1_000.
    mvcc.set_test_now(1_000);
    mvcc.set_versioned(RecordKey::from(Bytes::from("k")), Bytes::from("v1"))
        .await
        .unwrap();
    // Open a snapshot NOW (at version 1) → min_alive = 1. Every
    // subsequent version is >= min_alive, hence sacred.
    let _guard = gate.open_snapshot().await;

    // v2 @ ts=2_000 archives v1 into history.
    mvcc.set_test_now(2_000);
    mvcc.set_versioned(RecordKey::from(Bytes::from("k")), Bytes::from("v2"))
        .await
        .unwrap();

    // Cutoff far in the future — would reclaim v1 by ts alone.
    let deleted = mvcc.purge_below_ts(u64::MAX / 2).await.unwrap();
    assert_eq!(
        deleted, 0,
        "live snapshot pins every version >= min_alive; nothing reclaimable"
    );

    // Both archived v1 and current v2 survive.
    let timeline = mvcc.history_of(b"k").await.unwrap();
    let versions: Vec<u64> = timeline.iter().map(|e| e.version).collect();
    assert_eq!(versions, vec![1, 2], "snapshot floor protects v1");

    mvcc.set_test_now(0);
}

/// #2628: the purge-through marker and the reclamation share one boundary.
/// Writes that land after the marker is published (v3..v5) must survive a
/// purge capped at the marker even with an unbounded time cutoff — an
/// uncapped purge would reclaim them while the journal still serves their
/// events, which the marker does not cover. A tombstone above the boundary
/// survives too, `through: 0` removes nothing, and a later uncapped purge
/// cleans up.
#[tokio::test]
async fn purge_below_ts_through_never_exceeds_the_marker() {
    let mvcc = make_mvcc();
    mvcc.set_retention(Retention::keep_history()).unwrap();

    let key = RecordKey::from(Bytes::from("k"));
    mvcc.set_test_now(1_000);
    mvcc.set_versioned(key.clone(), Bytes::from("v1"))
        .await
        .unwrap();
    mvcc.set_test_now(2_000);
    let v2 = mvcc
        .set_versioned(key.clone(), Bytes::from("v2"))
        .await
        .unwrap();

    // The marker is published; v3..v5 are the writes that land afterwards.
    mvcc.record_purge_through(v2).await.unwrap();
    for (ts, value) in [(3_000, "v3"), (4_000, "v4"), (5_000, "v5")] {
        mvcc.set_test_now(ts);
        mvcc.set_versioned(key.clone(), Bytes::from(value))
            .await
            .unwrap();
    }

    // A lone tombstone of another key, written entirely above the boundary
    // (no value version under it).
    let t = RecordKey::from(Bytes::from("t"));
    mvcc.set_test_now(6_000);
    mvcc.delete_versioned(t.clone()).await.unwrap();

    // A ceiling of 0 removes nothing at all.
    let removed = mvcc.purge_below_ts_through(u64::MAX, 0).await.unwrap();
    assert_eq!(removed, 0, "through=0 removes nothing");

    // Capped at the marker: only v1 is reclaimed. v2..v5 and the
    // above-boundary tombstone survive.
    let removed = mvcc.purge_below_ts_through(u64::MAX, v2).await.unwrap();
    assert_eq!(
        removed, 1,
        "only v1 goes under the cap; v2 (the marker) stays"
    );
    let versions: Vec<u64> = mvcc
        .history_of(b"k")
        .await
        .unwrap()
        .iter()
        .map(|e| e.version)
        .collect();
    assert_eq!(versions, vec![v2, v2 + 1, v2 + 2, v2 + 3]);
    assert_eq!(mvcc.history_of(b"t").await.unwrap().len(), 1);
    assert_eq!(mvcc.purge_through().await.unwrap(), v2);

    // A later uncapped purge cleans what the cap held back; only the
    // current version remains for `k`, and the lone tombstone is gone.
    mvcc.purge_below_ts(u64::MAX).await.unwrap();
    let versions: Vec<u64> = mvcc
        .history_of(b"k")
        .await
        .unwrap()
        .iter()
        .map(|e| e.version)
        .collect();
    assert_eq!(versions, vec![v2 + 3], "only the current v5 remains");
    assert!(mvcc.history_of(b"t").await.unwrap().is_empty());
    assert_eq!(mvcc.purge_through().await.unwrap(), v2, "monotone");
}

/// A later timestamp on another row cannot establish when this row was
/// replaced.
#[tokio::test]
async fn purge_below_ts_keeps_unknown_ts_versions() {
    let mvcc = make_mvcc();
    mvcc.set_retention(Retention::keep_history()).unwrap();

    // v1@1_000 and v2@2_000 of `k`; an unrelated write at 2_100 proves the
    // feed is alive but proves nothing about `k`'s replacement; v3@3_000.
    mvcc.set_test_now(1_000);
    let v1 = mvcc
        .set_versioned(RecordKey::from(Bytes::from("k")), Bytes::from("v1"))
        .await
        .unwrap();
    mvcc.set_test_now(2_000);
    let v2 = mvcc
        .set_versioned(RecordKey::from(Bytes::from("k")), Bytes::from("v2"))
        .await
        .unwrap();
    mvcc.set_test_now(2_100);
    mvcc.set_versioned(RecordKey::from(Bytes::from("other")), Bytes::from("o1"))
        .await
        .unwrap();
    mvcc.set_test_now(3_000);
    mvcc.set_versioned(RecordKey::from(Bytes::from("k")), Bytes::from("v3"))
        .await
        .unwrap();

    // Remove v2's ts-key: v1's replacement time is unknown, and v1's own
    // time proves nothing (its age counts from its replacement). Without
    // pre-cutoff proof, v1 stays even at an aggressive cutoff.
    assert!(
        mvcc.history_store()
            .remove(ts_key(v2).into())
            .await
            .unwrap(),
        "v2's ts-key must exist"
    );
    let deleted = mvcc.purge_below_ts(2_500).await.unwrap();
    assert_eq!(
        deleted, 0,
        "v1 without a known replacement stays (no pre-cutoff proof)"
    );
    assert_eq!(mvcc.history_of(b"k").await.unwrap().len(), 3);

    // Restore v2's timestamp and remove v1's own instead: the replacement
    // is known again, so v1 is proven superseded and goes — its own missing
    // timestamp must not keep it.
    mvcc.history_store()
        .set(
            ts_key(v2).into(),
            Bytes::copy_from_slice(&2_000u64.to_le_bytes()),
        )
        .await
        .unwrap();
    assert!(
        mvcc.history_store()
            .remove(ts_key(v1).into())
            .await
            .unwrap(),
        "v1's ts-key must exist"
    );
    let deleted = mvcc.purge_below_ts(2_500).await.unwrap();
    assert_eq!(
        deleted, 1,
        "the known replacement supersedes v1 despite v1's own missing timestamp"
    );
    assert_eq!(mvcc.history_of(b"k").await.unwrap().len(), 2);

    mvcc.set_test_now(0);
}

/// Anchor protection: with two archived versions below min_alive,
/// the non-anchor (older) one is reclaimed but the anchor (newest
/// below min_alive) survives even though its ts is older than the
/// cutoff.
#[tokio::test]
async fn purge_below_ts_keeps_anchor_reclaims_older() {
    let mvcc = make_mvcc();
    mvcc.set_retention(Retention::keep_history()).unwrap();

    // v1 @ ts=1_000, v2 @ ts=2_000, v3 @ ts=3_000.
    // After three writes: log = {v1, v2, v3 (current)},
    // min_alive = last_committed = 3 (no snapshot).
    mvcc.set_test_now(1_000);
    mvcc.set_versioned(RecordKey::from(Bytes::from("k")), Bytes::from("v1"))
        .await
        .unwrap();
    mvcc.set_test_now(2_000);
    mvcc.set_versioned(RecordKey::from(Bytes::from("k")), Bytes::from("v2"))
        .await
        .unwrap();
    mvcc.set_test_now(3_000);
    mvcc.set_versioned(RecordKey::from(Bytes::from("k")), Bytes::from("v3"))
        .await
        .unwrap();

    // Cutoff far in the future: both v1 and v2 are older. v1 is
    // reclaimed, but v2 — the anchor (largest < min_alive=3) —
    // survives.
    let deleted = mvcc.purge_below_ts(u64::MAX / 2).await.unwrap();
    assert_eq!(deleted, 1, "v1 reclaimed, v2 kept as anchor");

    let timeline = mvcc.history_of(b"k").await.unwrap();
    let versions: Vec<u64> = timeline.iter().map(|e| e.version).collect();
    assert_eq!(versions, vec![2, 3], "anchor v2 + current v3 remain");

    mvcc.set_test_now(0);
}

/// An empty / future cutoff reclaims nothing.
#[tokio::test]
async fn purge_below_ts_zero_cutoff_reclaims_nothing() {
    let mvcc = make_mvcc();
    mvcc.set_retention(Retention::keep_history()).unwrap();

    mvcc.set_test_now(1_000);
    mvcc.set_versioned(RecordKey::from(Bytes::from("k")), Bytes::from("v1"))
        .await
        .unwrap();
    mvcc.set_test_now(2_000);
    mvcc.set_versioned(RecordKey::from(Bytes::from("k")), Bytes::from("v2"))
        .await
        .unwrap();

    // cutoff = 0: no version has ts < 0.
    let deleted = mvcc.purge_below_ts(0).await.unwrap();
    assert_eq!(deleted, 0);

    mvcc.set_test_now(0);
}

// ========================================================================
// T4-purge — the immediate successor proves a version's age
// ========================================================================

/// Shared fixture: one key written four times with the clock ROLLING BACK
/// at the third write (ts: 1000, 2500, 2000, 3000 — versions 1..4), then
/// `purge_below_ts(cutoff)` run THREE times: once, again identically in
/// the same instance, and once more after reopening the same history with
/// a fresh store. Returns the surviving versions.
async fn rolled_back_timeline_purged(cutoff: u64, drop_ts_of_v2: bool) -> Vec<u64> {
    let mvcc = make_mvcc();
    mvcc.set_retention(Retention::keep_history()).unwrap();
    for ts in [1_000u64, 2_500, 2_000, 3_000] {
        mvcc.set_test_now(ts);
        mvcc.set_versioned(RecordKey::from(Bytes::from("k")), Bytes::from("v"))
            .await
            .unwrap();
    }
    if drop_ts_of_v2 {
        // Simulate a lost commit time: the successor's age is unknown.
        assert!(mvcc.history_store().remove(ts_key(2).into()).await.unwrap());
    }
    // A purge removes a run from the oldest version and stops at the
    // first version that has to stay: the count is the SAME on every
    // identical invocation, and a repeat never removes more.
    let expected = usize::from(cutoff > 2_500 && !drop_ts_of_v2) * 2;
    let purged = mvcc.purge_below_ts(cutoff).await.unwrap();
    assert_eq!(purged, expected, "first purge");
    let purged = mvcc.purge_below_ts(cutoff).await.unwrap();
    assert_eq!(purged, 0, "an identical repeat removes nothing more");

    let history = mvcc.history_store().clone();
    drop(mvcc);
    // A gate seeded at the real watermark (4), not a fresh one: a fresh
    // gate's watermark zero would protect every version vacuously.
    let reopened = MvccStore::new(history, Arc::new(RepoTxGate::new(4, 1)));
    let purged = reopened.purge_below_ts(cutoff).await.unwrap();
    assert_eq!(purged, 0, "the same purge after a reopen removes nothing");

    reopened
        .history_of(b"k")
        .await
        .unwrap()
        .into_iter()
        .map(|entry| entry.version)
        .collect()
}

/// Known successor times with cutoff 2500: v1's successor (v2@2500) is
/// NOT below the cutoff, so the run stops at v1 — NOTHING goes, not even
/// v2 whose own successor (v3@2000) would prove it. The old
/// next-surviving-version rule removed v2 and left a hole; a second
/// identical purge then removed v1 through that hole. Now the answer is
/// stable across repeats and reopens.
#[tokio::test]
async fn purge_stops_at_the_first_version_that_has_to_stay() {
    assert_eq!(
        rolled_back_timeline_purged(2_500, false).await,
        vec![1, 2, 3, 4],
        "the run stops at v1; no hole is made"
    );
}

/// Control with a cutoff one above the rollback: v1 and v2 both have
/// successors strictly below 2501, so exactly the proven run goes and the
/// same purge stays inert afterwards, including after a reopen.
#[tokio::test]
async fn purge_with_a_wider_cutoff_takes_both_proven_versions() {
    assert_eq!(
        rolled_back_timeline_purged(2_501, false).await,
        vec![3, 4],
        "v1 and v2 are proven by their successors"
    );
}

/// A proven prefix (v1@1000, proven by v2@2000) is removed; the run then
/// stops at v2, whose successor v3@2500 is not strictly below the cutoff.
/// No hole: v2 stays between the proven past and the staying present.
#[tokio::test]
async fn purge_removes_a_proven_prefix_then_stops_at_a_too_recent_successor() {
    let mvcc = make_mvcc();
    mvcc.set_retention(Retention::keep_history()).unwrap();
    for ts in [1_000u64, 2_000, 2_500, 3_000] {
        mvcc.set_test_now(ts);
        mvcc.set_versioned(RecordKey::from(Bytes::from("k")), Bytes::from("v"))
            .await
            .unwrap();
    }
    assert_eq!(
        mvcc.purge_below_ts(2_500).await.unwrap(),
        1,
        "v1 goes (its successor v2@2000 proves it)"
    );
    assert_eq!(
        mvcc.purge_below_ts(2_500).await.unwrap(),
        0,
        "the run stopped at v2 (v3@2500 is not below the cutoff)"
    );
    let versions: Vec<u64> = mvcc
        .history_of(b"k")
        .await
        .unwrap()
        .into_iter()
        .map(|entry| entry.version)
        .collect();
    assert_eq!(versions, vec![2, 3, 4], "no hole after the proven prefix");
}

/// A MISSING successor time (v2's commit time lost) stops the run at v1:
/// nothing goes, on any invocation, before or after a reopen.
#[tokio::test]
async fn purge_keeps_everything_when_its_successor_time_is_missing() {
    assert_eq!(
        rolled_back_timeline_purged(2_500, true).await,
        vec![1, 2, 3, 4],
        "v1 is kept: v2's time is unknown; the run stops and makes no hole"
    );
}
