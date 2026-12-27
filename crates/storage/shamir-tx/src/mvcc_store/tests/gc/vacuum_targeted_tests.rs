use super::helpers::{count_history_entries, make_gate, make_mvcc_with_gate};
use super::test_stores::counting_store::CountingStore;
use crate::mvcc_store::{MvccStore, Retention};
use crate::version_codec::encode_version_key;
use bytes::Bytes;
use shamir_storage::error::DbError;
use shamir_storage::types::RecordKey;
use shamir_storage::types::Store;
use std::sync::atomic::Ordering;
use std::sync::Arc;

/// Helper: build an MvccStore backed by a CountingStore so we can
/// assert scan_prefix_stream call counts.
fn make_counting_mvcc(
    gate: Arc<crate::repo_tx_gate::RepoTxGate>,
) -> (MvccStore, Arc<CountingStore>) {
    let store = Arc::new(CountingStore::new());
    let mvcc = MvccStore::new(store.clone() as Arc<dyn Store>, gate);
    (mvcc, store)
}

// ================================================================
// L6 — targeted-remove fast path tests.
// ================================================================

/// CurrentOnly, no snapshots, rewrite-same-key: vacuum does NOT call
/// scan_prefix_stream (the L6 targeted-remove fast path fires).
#[tokio::test]
async fn currentonly_rewrite_no_prefix_scan() {
    let gate = make_gate();
    let (mvcc, store) = make_counting_mvcc(gate);
    // Default retention is CurrentOnly.

    let key = Bytes::from("targeted");
    // First write — append-only, old_v == 0 → vacuum is a no-op, no scan.
    mvcc.set_versioned(RecordKey::from(key.clone()), Bytes::from("v1"))
        .await
        .unwrap();
    assert_eq!(
        store.scan_prefix_count.load(Ordering::Relaxed),
        0,
        "append-only write must not scan"
    );

    // Second write — old_v > 0, targeted remove fires, no scan.
    mvcc.set_versioned(RecordKey::from(key.clone()), Bytes::from("v2"))
        .await
        .unwrap();
    assert_eq!(
        store.scan_prefix_count.load(Ordering::Relaxed),
        0,
        "CurrentOnly rewrite must not scan (targeted remove)"
    );

    // Third write — same.
    mvcc.set_versioned(RecordKey::from(key.clone()), Bytes::from("v3"))
        .await
        .unwrap();
    assert_eq!(
        store.scan_prefix_count.load(Ordering::Relaxed),
        0,
        "CurrentOnly rewrite must not scan (targeted remove, third write)"
    );

    // Verify correctness: A10 anchor deferral keeps 2 entries (current +
    // deferred previous). The fast path still does NOT scan.
    let hist = count_history_entries(&mvcc).await;
    assert_eq!(
        hist, 2,
        "CurrentOnly with A10 anchor deferral: current + deferred previous = 2"
    );
}

/// A version pinned by a live snapshot is NOT reclaimed — the targeted
/// fast path does NOT fire when a snapshot is active.
#[tokio::test]
async fn snapshot_pins_old_version_no_targeted_remove() {
    let gate = make_gate();
    let (mvcc, store) = make_counting_mvcc(gate.clone());

    let key = Bytes::from("snap_pin");
    // Write v1.
    mvcc.set_versioned(RecordKey::from(key.clone()), Bytes::from("v1"))
        .await
        .unwrap();
    let v1 = mvcc.version_of(&key);

    // Open a snapshot at v1 — pins min_alive.
    let snap = gate.open_snapshot().await;
    let snap_v = snap.version();
    assert_eq!(snap_v, v1);

    // Overwrite with v2. Targeted fast path must NOT fire (snapshot active).
    // The scan path runs instead.
    mvcc.set_versioned(RecordKey::from(key.clone()), Bytes::from("v2"))
        .await
        .unwrap();
    assert!(
        store.scan_prefix_count.load(Ordering::Relaxed) > 0,
        "with a live snapshot, vacuum must fall back to scan path"
    );

    // The snapshot at v1 still reads v1 (sacred floor).
    let result = mvcc.get_at(&key, snap_v).await.unwrap();
    assert_eq!(
        result,
        Some(Bytes::from("v1")),
        "live snapshot must still read the pinned prior version"
    );

    // Drop snapshot, write v3 — the first write after snapshot drop uses the
    // scan path (to clean up accumulated old versions from the snapshot epoch).
    drop(snap);
    mvcc.set_versioned(RecordKey::from(key.clone()), Bytes::from("v3"))
        .await
        .unwrap();

    // After the scan-path cleanup, subsequent writes use targeted remove.
    let prev_count = store.scan_prefix_count.load(Ordering::Relaxed);
    mvcc.set_versioned(RecordKey::from(key.clone()), Bytes::from("v4"))
        .await
        .unwrap();
    assert_eq!(
        store.scan_prefix_count.load(Ordering::Relaxed),
        prev_count,
        "second write after snapshot drop must use targeted remove (no new scan)"
    );
}

/// Anchor preserved under keep_history + live snapshot: the vacuum scan
/// path keeps the anchor (largest version < min_alive).
#[tokio::test]
async fn anchor_preserved_with_keep_history_and_snapshot() {
    let gate = make_gate();
    let mvcc = make_mvcc_with_gate(gate.clone());
    // Switch to keep_history(max_count = 5) so scan path is always used.
    mvcc.set_retention(Retention {
        max_count: Some(5),
        max_age_secs: None,
        min_count: None,
    })
    .unwrap();

    let key = Bytes::from("anchor_key");
    // Write v1..v3.
    for i in 1..=3u32 {
        mvcc.set_versioned(RecordKey::from(key.clone()), Bytes::from(format!("v{i}")))
            .await
            .unwrap();
    }
    let v3 = mvcc.version_of(&key);

    // Open snapshot at v3.
    let snap = gate.open_snapshot().await;
    assert_eq!(snap.version(), v3);

    // Write v4..v8 (exceeds max_count=5 with some versions).
    for i in 4..=8u32 {
        mvcc.set_versioned(RecordKey::from(key.clone()), Bytes::from(format!("v{i}")))
            .await
            .unwrap();
    }

    // Snapshot at v3 must still read v3 (anchor protects it).
    let result = mvcc.get_at(&key, v3).await.unwrap();
    assert_eq!(
        result,
        Some(Bytes::from("v3")),
        "anchor must protect the version readable by the live snapshot"
    );
}

/// Append-only (cell.current_version == 0) — vacuum is a no-op, no scan.
#[tokio::test]
async fn append_only_no_vacuum_scan() {
    let gate = make_gate();
    let (mvcc, store) = make_counting_mvcc(gate);

    // Write distinct keys — each is an append (old_v == 0).
    for i in 0..5u32 {
        let key = Bytes::from(format!("new_key_{i}"));
        mvcc.set_versioned(RecordKey::from(key), Bytes::from("val"))
            .await
            .unwrap();
    }
    assert_eq!(
        store.scan_prefix_count.load(Ordering::Relaxed),
        0,
        "append-only writes must not trigger any scan"
    );

    // All 5 entries present.
    let hist = count_history_entries(&mvcc).await;
    assert_eq!(hist, 5, "5 distinct keys → 5 history entries");
}

/// RV-TX-1480F306: the scan-path vacuum must select versions by the
/// entry's OWN decoded original key, not the scan's requested key.
/// `p\xFFchild`'s physical keys prefix-collide with `p`'s scan prefix.
/// PRE-FIX (filter reverted): the parent's scan collects the child's
/// entries into the parent's ranked list; with max_count=1 only the newest
/// entry overall is kept, so BOTH child versions plus parent v1 are
/// reclaimed → child_v2 missing → this test fails. POST-FIX: only the
/// parent's own entries are ranked — parent v1 is reclaimed and the child
/// is untouched by the parent's vacuum; child_v1 is gone only via the
/// child's OWN second-write vacuum (max_count=1, no snapshot), which is
/// legitimate.
#[tokio::test]
async fn rv_mvcc_gc_1480f306_scan_vacuum_selects_by_original_key() {
    let gate = make_gate();
    let mvcc = make_mvcc_with_gate(gate);
    mvcc.set_retention(Retention {
        max_count: Some(1),
        max_age_secs: None,
        min_count: None,
    })
    .unwrap();

    let parent = Bytes::from_static(b"p");
    // The child's encoded physical key `p || 0xFF || child || 0xFF || v`
    // starts with the parent's scan prefix `p || 0xFF`.
    let child = Bytes::from_static(b"p\xFFchild");

    // Child: two versions; the child's own second-write vacuum (max_count=1,
    // no snapshot) legitimately reclaims child_v1.
    mvcc.set_versioned(RecordKey::from(child.clone()), Bytes::from("c1"))
        .await
        .unwrap();
    let child_v1 = mvcc.version_of(&child);
    mvcc.set_versioned(RecordKey::from(child.clone()), Bytes::from("c2"))
        .await
        .unwrap();
    let child_v2 = mvcc.version_of(&child);
    mvcc.set_versioned(RecordKey::from(child.clone()), Bytes::from("c3"))
        .await
        .unwrap();

    // Parent: two writes; the second triggers the parent's scan-path vacuum
    // (keep_history retention, no live snapshots).
    mvcc.set_versioned(RecordKey::from(parent.clone()), Bytes::from("pa"))
        .await
        .unwrap();
    mvcc.set_versioned(RecordKey::from(parent.clone()), Bytes::from("pb"))
        .await
        .unwrap();
    mvcc.set_versioned(RecordKey::from(parent.clone()), Bytes::from("pc"))
        .await
        .unwrap();

    let child_v2_key = encode_version_key(&child, child_v2);
    let child_v2_physical = mvcc.history_store().get(child_v2_key.into()).await.unwrap();
    assert!(
        !child_v2_physical.is_empty(),
        "child_v2 physical history key must survive the parent's vacuum scan"
    );
    let child_v1_key = encode_version_key(&child, child_v1);
    // A reclaimed physical key reads back as NotFound.
    assert!(
        matches!(
            mvcc.history_store().get(child_v1_key.into()).await,
            Err(DbError::NotFound(_))
        ),
        "child_v1 physical history key must be reclaimed by its own vacuum"
    );
}

/// delete_versioned + CurrentOnly: the tombstone for the new version is
/// present; the old data version is deferred (A10 anchor) — the tombstone
/// is current, the old data version stays as the deferred anchor.
#[tokio::test]
async fn delete_versioned_currentonly_reclaims_old() {
    let gate = make_gate();
    let (mvcc, store) = make_counting_mvcc(gate);

    let key = Bytes::from("del_key");
    // Write v1.
    mvcc.set_versioned(RecordKey::from(key.clone()), Bytes::from("data"))
        .await
        .unwrap();
    assert_eq!(count_history_entries(&mvcc).await, 1);

    // Delete — fast path fires (no scan). A10: v1 is deferred as anchor,
    // the tombstone becomes current.
    mvcc.delete_versioned(RecordKey::from(key.clone()))
        .await
        .unwrap();
    assert_eq!(
        store.scan_prefix_count.load(Ordering::Relaxed),
        0,
        "delete_versioned CurrentOnly must use fast path (no scan)"
    );

    // A10: 2 entries — tombstone (current) + deferred old data version.
    let hist = count_history_entries(&mvcc).await;
    assert_eq!(
        hist, 2,
        "after delete: tombstone (current) + deferred old version = 2"
    );

    // get_current returns None (tombstone).
    let result = mvcc.get_current(RecordKey::from(key)).await.unwrap();
    assert!(result.is_none(), "deleted key must return None");
}

// ================================================================
// #2652 — age-enabled vacuum drops only a contiguous oldest prefix.
// ================================================================
//
// Commit times are not monotone in version order (versions commit out of
// order), so an independent per-version age decision — drop by the
// version's OWN successor time — can remove a version BETWEEN two retained
// ones. Exact purge counts and pinned AS OF reads at kept moments pin the
// retention set: on the unfixed code the interior hole surfaces as an
// over-purge (the explicit purge proves a hole's predecessor with a
// too-old replacement ts) and as a wrong row or wrong absence.

/// Monotonic commit times, strict age threshold: a version whose successor
/// was replaced exactly at the cutoff stays; one write later (one past) it
/// goes.
#[tokio::test]
async fn age_vacuum_monotonic_strict_threshold() {
    let mvcc = make_mvcc_with_gate(make_gate());
    mvcc.set_retention(Retention {
        max_age_secs: Some(60),
        max_count: None,
        min_count: None,
    })
    .unwrap();

    let key = Bytes::from("prefix_age_mono");
    let mut v = Vec::new();
    for (t, i) in [(1_000u64, 1u8), (1_001, 2), (1_002, 3), (1_003, 4)] {
        mvcc.set_test_now(t);
        mvcc.set_versioned(RecordKey::from(key.clone()), Bytes::from(format!("v{i}")))
            .await
            .unwrap();
        v.push(mvcc.version_of(&key));
    }
    // The seed writes vacuum eagerly at cutoff 0 (nothing over age yet):
    // the empty-removal edge leaves all four entries in place.
    assert_eq!(count_history_entries(&mvcc).await, 4);

    // cutoff = 1_003: v1, v2 go (successors 1_001, 1_002); v3's successor
    // was replaced EXACTLY at the cutoff — strict threshold keeps it, and
    // the prefix run stops there: v4 stays too.
    mvcc.set_test_now(61_003);
    mvcc.set_versioned(RecordKey::from(key.clone()), Bytes::from("v5"))
        .await
        .unwrap();
    assert_eq!(count_history_entries(&mvcc).await, 3);
    assert_eq!(
        mvcc.get_at(&key, v[2]).await.unwrap(),
        Some(Bytes::from("v3"))
    );
    assert_eq!(mvcc.get_at(&key, v[1]).await.unwrap(), None);
    assert_eq!(mvcc.get_at(&key, v[0]).await.unwrap(), None);

    // One past the threshold (cutoff = 1_004): v3 goes; v4's successor is
    // young (ts 61_003) — the run stops, the prefix stays whole.
    mvcc.set_test_now(61_004);
    mvcc.set_versioned(RecordKey::from(key.clone()), Bytes::from("v6"))
        .await
        .unwrap();
    assert_eq!(count_history_entries(&mvcc).await, 3);
    assert_eq!(
        mvcc.get_at(&key, v[3]).await.unwrap(),
        Some(Bytes::from("v4"))
    );
    assert_eq!(mvcc.get_at(&key, v[2]).await.unwrap(), None);
}

/// THE #2652 reproducer: non-monotone successor commit times. v2 was
/// replaced by a version committed BEFORE v1's replacement, so v1 is young
/// and v2 old by the successor-time rule. The fixed vacuum keeps the
/// whole run; the explicit purge that follows proves it — on the unfixed
/// code v2 is gone, so the purge discharges v1 against v3's too-old
/// ts (2_000) and wrongly removes it too.
#[tokio::test]
async fn age_vacuum_no_interior_hole_with_nonmonotone_commit_times() {
    let mvcc = make_mvcc_with_gate(make_gate());
    mvcc.set_retention(Retention {
        max_age_secs: Some(60),
        max_count: None,
        min_count: None,
    })
    .unwrap();

    let key = Bytes::from("prefix_age_hole");
    // Successor commit times: v1's successor (v2) committed at 5_000,
    // v2's successor (v3) at 2_000, v3's successor (v4) at 6_000.
    for (t, val) in [
        (1_000u64, "v1"),
        (5_000, "v2"),
        (2_000, "v3"),
        (6_000, "v4"),
    ] {
        mvcc.set_test_now(t);
        mvcc.set_versioned(RecordKey::from(key.clone()), Bytes::from(val))
            .await
            .unwrap();
    }
    let v1 = mvcc.version_of(&key) - 3;
    let v2 = v1 + 1;
    let v3 = v1 + 2;

    // cutoff = 4_000: v1's successor ts 5_000 is young -> keep; the prefix
    // run stops there and v2 (successor ts 2_000, "old" by its own
    // successor) must NOT be dropped under the kept v1.
    mvcc.set_test_now(64_000);
    mvcc.set_versioned(RecordKey::from(key.clone()), Bytes::from("v5"))
        .await
        .unwrap();

    // The explicit purge at the same cutoff must refuse to remove
    // anything: v1's true successor v2 is still present and young.
    // Before the fix this over-purges v1 through the hole.
    assert_eq!(mvcc.purge_below_ts(4_000).await.unwrap(), 0);
    assert_eq!(count_history_entries(&mvcc).await, 5);

    // Exact reads at the kept moments; pinning AS OF v2 must succeed
    // outright (stronger than the permitted floor refusal).
    assert_eq!(
        mvcc.get_at(&key, v1).await.unwrap(),
        Some(Bytes::from("v1"))
    );
    let _pin = mvcc.pin_as_of(v2).await.unwrap();
    assert_eq!(
        mvcc.get_at(&key, v2).await.unwrap(),
        Some(Bytes::from("v2")),
        "AS OF v2 must return v2, not fall through to v1"
    );
    assert_eq!(
        mvcc.get_at(&key, v3).await.unwrap(),
        Some(Bytes::from("v3"))
    );
}

/// Combined `max_count` + `max_age`: both caps must allow a drop. Versions
/// beyond the count window go together with the older prefix; a version
/// over age but inside the count window still stops the run.
#[tokio::test]
async fn age_vacuum_with_max_count_requires_both_caps() {
    let mvcc = make_mvcc_with_gate(make_gate());
    mvcc.set_retention(Retention {
        max_age_secs: Some(60),
        max_count: Some(2),
        min_count: None,
    })
    .unwrap();

    let key = Bytes::from("prefix_age_count");
    let mut v = Vec::new();
    for (t, i) in [
        (1_000u64, 1u8),
        (1_001, 2),
        (1_002, 3),
        (1_003, 4),
        (1_004, 5),
    ] {
        mvcc.set_test_now(t);
        mvcc.set_versioned(RecordKey::from(key.clone()), Bytes::from(format!("v{i}")))
            .await
            .unwrap();
        v.push(mvcc.version_of(&key));
    }

    // cutoff = 1_005: v1..v3 are over age AND beyond the count window
    // (newest two old versions kept) — one contiguous prefix. v4 is
    // strictly over age too (successor v5 committed at 1_004 < 1_005) but
    // within the count window: the count cap protects it and stops the run.
    mvcc.set_test_now(61_005);
    mvcc.set_versioned(RecordKey::from(key.clone()), Bytes::from("v6"))
        .await
        .unwrap();
    assert_eq!(count_history_entries(&mvcc).await, 3);
    assert_eq!(
        mvcc.get_at(&key, v[3]).await.unwrap(),
        Some(Bytes::from("v4"))
    );
    assert_eq!(mvcc.get_at(&key, v[2]).await.unwrap(), None);
    assert_eq!(mvcc.get_at(&key, v[0]).await.unwrap(), None);
}

/// Middle tombstone: the deletion marker sits between retained versions.
/// With non-monotone times the unfixed code drops the tombstone (successor
/// ts 2_000) UNDER the kept v1 and then over-purges v1 through the hole;
/// the fixed code keeps the run intact, so a pre-deletion read returns the
/// old row and the deleted moment returns absence — never a resurrection.
#[tokio::test]
async fn age_vacuum_middle_tombstone_as_of_reads_exact() {
    let mvcc = make_mvcc_with_gate(make_gate());
    mvcc.set_retention(Retention {
        max_age_secs: Some(60),
        max_count: None,
        min_count: None,
    })
    .unwrap();

    let key = Bytes::from("prefix_age_tomb");
    mvcc.set_test_now(1_000);
    mvcc.set_versioned(RecordKey::from(key.clone()), Bytes::from("v1"))
        .await
        .unwrap();
    let v1 = mvcc.version_of(&key);
    // Tombstone committed late; the next version commits EARLIER, so the
    // tombstone's successor time (2_000) is "older" than v1's (5_000).
    mvcc.set_test_now(5_000);
    mvcc.delete_versioned(RecordKey::from(key.clone()))
        .await
        .unwrap();
    let tomb = mvcc.version_of(&key);
    mvcc.set_test_now(2_000);
    mvcc.set_versioned(RecordKey::from(key.clone()), Bytes::from("v3"))
        .await
        .unwrap();
    mvcc.set_test_now(6_000);
    mvcc.set_versioned(RecordKey::from(key.clone()), Bytes::from("v4"))
        .await
        .unwrap();

    // cutoff = 4_000: v1's successor (the tombstone) ts 5_000 is young ->
    // keep, the prefix run stops there, tombstone included.
    mvcc.set_test_now(64_000);
    mvcc.set_versioned(RecordKey::from(key.clone()), Bytes::from("v5"))
        .await
        .unwrap();

    // The purge at the same cutoff must remove nothing: on the unfixed
    // code the hole lets it discharge v1 against v3's ts 2_000.
    assert_eq!(mvcc.purge_below_ts(4_000).await.unwrap(), 0);
    assert_eq!(count_history_entries(&mvcc).await, 5);

    assert_eq!(
        mvcc.get_at(&key, v1).await.unwrap(),
        Some(Bytes::from("v1"))
    );
    assert_eq!(
        mvcc.get_at(&key, tomb).await.unwrap(),
        None,
        "the deleted moment must return absence, not a resurrected row"
    );
}
