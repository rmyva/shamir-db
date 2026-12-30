use crate::completion_tracker::State;
use crate::predicate_set::{
    index_range_overlaps_sorted, index_range_probe, PredicateDep, SORTED_PREFIX_LEN, SORTED_TAG,
};
use crate::repo_tx_gate::{
    build_footprint_from_tx, record_conflicts, CommitWriteRecord, RepoTxGate, TableWriteFootprint,
};
use crate::types::{IsolationLevel, TxId};
use crate::IndexWriteOp;
use bytes::Bytes;
use futures::FutureExt;
use shamir_collections::{TFxMap, TFxSet};
use std::ops::Bound;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

#[test]
fn receipt_native_visibility_defaults_off() {
    let gate = RepoTxGate::fresh();
    assert!(!gate.receipt_native_visibility_enabled());
    gate.enable_receipt_native_visibility();
    assert!(gate.receipt_native_visibility_enabled());
}

#[test]
fn rv_tx_ed8562b0_zero_seed_starts_at_one() {
    let gate = RepoTxGate::new(0, 0);
    assert_eq!(gate.fresh_tx_id().raw(), 1);
    assert_eq!(gate.fresh_tx_id().raw(), 2);
    assert_eq!(RepoTxGate::new(0, 37).fresh_tx_id().raw(), 37);
}

#[test]
fn fresh_tx_id_monotonic() {
    let gate = RepoTxGate::fresh();
    let a = gate.fresh_tx_id();
    let b = gate.fresh_tx_id();
    let c = gate.fresh_tx_id();
    assert!(a.raw() < b.raw() && b.raw() < c.raw());
}

#[test]
fn assign_next_version_monotonic() {
    let gate = RepoTxGate::fresh();
    let v1 = gate.assign_next_version();
    let v2 = gate.assign_next_version();
    assert!(v2 > v1);
}

#[test]
fn rv_tx_58e47f9e_publish_committed_never_regresses_floor() {
    let gate = RepoTxGate::fresh();
    gate.publish_committed(12);
    gate.publish_committed(5);
    assert_eq!(gate.last_committed(), 12);
}

#[test]
fn publish_updates_last_committed() {
    let gate = RepoTxGate::fresh();
    assert_eq!(gate.last_committed(), 0);
    gate.publish_committed_max(5);
    assert_eq!(gate.last_committed(), 5);
}

#[tokio::test]
async fn snapshot_guard_removes_on_drop() {
    let gate = RepoTxGate::fresh();
    let guard = gate.open_snapshot().await;
    let _v = guard.version();
    assert!(!gate.active_snapshots_empty());
    drop(guard);
    assert!(gate.active_snapshots_empty());
}

#[tokio::test]
async fn min_alive_with_no_snapshots() {
    let gate = RepoTxGate::new(10, 1);
    assert_eq!(gate.min_alive(), 10);
}

#[tokio::test]
async fn min_alive_with_snapshots() {
    let gate = RepoTxGate::new(10, 1);
    let _g1 = gate.open_snapshot().await; // v=10
    for version in 11..=15 {
        gate.completion().mark(version, State::Materialized);
    }
    gate.publish_committed_max(15);
    let _g2 = gate.open_snapshot().await; // v=15
    assert_eq!(gate.min_alive(), 10);
}

#[tokio::test]
async fn commit_lock_serialises() {
    let gate = Arc::new(RepoTxGate::fresh());
    let gate2 = Arc::clone(&gate);

    let counter = Arc::new(AtomicU64::new(0));
    let c1 = Arc::clone(&counter);
    let c2 = Arc::clone(&counter);

    let h1 = tokio::spawn(async move {
        let _lock = gate.commit_lock().await;
        let v = c1.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        assert_eq!(c1.load(Ordering::SeqCst), v + 1);
    });

    let h2 = tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        let _lock = gate2.commit_lock().await;
        c2.fetch_add(1, Ordering::SeqCst);
    });

    h1.await.unwrap();
    h2.await.unwrap();
    assert_eq!(counter.load(Ordering::SeqCst), 2);
}

#[test]
fn seeded_gate_preserves_values() {
    let gate = RepoTxGate::new(42, 100);
    assert_eq!(gate.last_committed(), 42);
    assert_eq!(gate.fresh_tx_id().raw(), 100);
    assert_eq!(gate.fresh_tx_id().raw(), 101);
}

#[tokio::test]
async fn assign_next_version_concurrent_no_duplicates() {
    let gate = Arc::new(RepoTxGate::fresh());
    let n = 100;
    let mut handles = Vec::new();
    for _ in 0..n {
        let g = Arc::clone(&gate);
        handles.push(tokio::spawn(async move { g.assign_next_version() }));
    }
    let mut versions = TFxSet::default();
    for h in handles {
        let v = h.await.unwrap();
        assert!(versions.insert(v), "duplicate version {v}");
    }
    assert_eq!(versions.len(), n);
}

#[tokio::test]
async fn fresh_tx_id_concurrent_no_duplicates() {
    let gate = Arc::new(RepoTxGate::fresh());
    let n = 100;
    let mut handles = Vec::new();
    for _ in 0..n {
        let g = Arc::clone(&gate);
        handles.push(tokio::spawn(async move { g.fresh_tx_id() }));
    }
    let mut ids = TFxSet::default();
    for h in handles {
        let id = h.await.unwrap();
        assert!(ids.insert(id.raw()), "duplicate tx_id");
    }
    assert_eq!(ids.len(), n);
}

// ── Phase C: commit-write log tests ──────────────────────────────

#[test]
fn commit_log_window_scan_excludes_at_or_below_snapshot() {
    let gate = RepoTxGate::new(0, 1);
    let mk = |v: u64, token: u64| CommitWriteRecord {
        commit_version: v,
        per_table: TFxMap::from_iter([(
            token,
            TableWriteFootprint {
                touched: true,
                inserted_index_keys: vec![],
            },
        )]),
    };
    gate.record_commit_writes(mk(5, 42));
    gate.record_commit_writes(mk(10, 42));
    gate.record_commit_writes(mk(15, 42));
    // Publish through v=15: all three records have settled.
    gate.publish_committed_max(15);

    // snapshot=10 -> only records with v>10 (i.e. v=15) are visible.
    assert!(gate.predicate_conflicts(&PredicateDep::TableScan { table_token: 42 }, 10));
    // snapshot=15 -> window is empty.
    assert!(!gate.predicate_conflicts(&PredicateDep::TableScan { table_token: 42 }, 15));
    // Disjoint table -> no conflict at any snapshot.
    assert!(!gate.predicate_conflicts(&PredicateDep::TableScan { table_token: 99 }, 0));
}

/// #2822: a write records its footprint before its first version settles and
/// publishes nothing. The window must hold it all the same, for a snapshot
/// below it and for one between two versions of a batch.
///
/// Red when the window ends at `last_committed`.
#[test]
fn a_recorded_write_conflicts_before_it_settles() {
    let gate = RepoTxGate::new(4, 1);
    let first = gate.assign_next_version_guarded();
    let last = gate.assign_next_version_guarded();
    assert_eq!((first.version(), last.version()), (5, 6));
    gate.record_commit_writes(CommitWriteRecord {
        commit_version: 6,
        per_table: TFxMap::from_iter([(
            42,
            TableWriteFootprint {
                touched: true,
                inserted_index_keys: vec![],
            },
        )]),
    });
    let scan = PredicateDep::TableScan { table_token: 42 };
    assert_eq!(gate.last_committed(), 4, "nothing is published");
    assert!(gate.predicate_conflicts(&scan, 4));
    assert_eq!(
        gate.predicate_conflicts_batch(std::slice::from_ref(&scan), 4),
        Some(0)
    );
    first.commit();
    assert_eq!(gate.last_committed(), 5);
    assert!(gate.predicate_conflicts(&scan, 5));
    last.commit();
    assert!(!gate.predicate_conflicts(&scan, 6));
}

/// #2822: the footprint of a direct write goes with its settlement, but not
/// while a snapshot below it is open, or can still open there.
///
/// Two writes stand above the lower one: whoever comes last drops the
/// footprints of both. Red while a write dropped only its own.
#[tokio::test]
async fn a_settled_footprint_is_retired_only_above_no_snapshot() {
    let gate = RepoTxGate::new(4, 1);
    let record = |version| {
        gate.record_commit_writes(CommitWriteRecord {
            commit_version: version,
            per_table: TFxMap::from_iter([(
                42,
                TableWriteFootprint {
                    touched: true,
                    inserted_index_keys: vec![],
                },
            )]),
        });
    };

    let lower = gate.assign_next_version_guarded();
    for _ in 0..2 {
        let write = gate.assign_next_version_guarded();
        record(write.version());
        write.commit();
        gate.retire_commit_writes();
    }
    assert_eq!(
        gate.commit_log_len(),
        2,
        "the floor is still below the writes"
    );

    let reader = gate.open_snapshot_serializable().await;
    assert_eq!(reader.version(), lower.version() - 1);
    record(lower.version());
    lower.commit();
    gate.retire_commit_writes();
    assert_eq!(gate.commit_log_len(), 3, "a snapshot below them is open");

    drop(reader);
    let opening = gate.test_hold_opening_barrier();
    gate.retire_commit_writes();
    assert_eq!(gate.commit_log_len(), 3, "a snapshot is being opened");
    drop(opening);

    gate.retire_commit_writes();
    assert_eq!(gate.commit_log_len(), 0);
}

/// #2822: a long snapshot leaves many records; no write pays for all of them,
/// and each takes more than the one it adds.
#[test]
fn a_backlog_of_footprints_is_retired_in_batches() {
    let gate = RepoTxGate::new(0, 1);
    let write = || {
        let guard = gate.assign_next_version_guarded();
        gate.record_commit_writes(CommitWriteRecord {
            commit_version: guard.version(),
            per_table: TFxMap::from_iter([(42, TableWriteFootprint::default())]),
        });
        guard.commit();
    };
    for _ in 0..200 {
        write();
    }
    assert_eq!(gate.commit_log_len(), 200);
    write();
    gate.retire_commit_writes();
    let left = gate.commit_log_len();
    assert!((1..200).contains(&left), "one batch, not all: {left}");
    for _ in 0..10 {
        write();
        gate.retire_commit_writes();
    }
    assert_eq!(gate.commit_log_len(), 0);
}

// ── Phase C inversion: predicate_conflicts_batch must detect the SAME
//    conflict set as the per-dep predicate_conflicts loop, just in a
//    single window walk with one shared EBR guard. ────────────────────

#[test]
fn batch_conflicts_matches_per_dep_loop() {
    let gate = RepoTxGate::new(0, 1);
    let mk = |v: u64, token: u64| CommitWriteRecord {
        commit_version: v,
        per_table: TFxMap::from_iter([(
            token,
            TableWriteFootprint {
                touched: true,
                inserted_index_keys: vec![],
            },
        )]),
    };
    gate.record_commit_writes(mk(5, 42));
    gate.record_commit_writes(mk(10, 7));
    gate.record_commit_writes(mk(15, 42));
    gate.publish_committed_max(15);

    // Multiple deps: one conflicts on table 42, one on table 99 (no
    // record writes there), one on table 7.
    let deps = vec![
        PredicateDep::TableScan { table_token: 99 },
        PredicateDep::TableScan { table_token: 42 },
        PredicateDep::TableScan { table_token: 7 },
    ];

    // Batch (inverted): walks the window once, finds the first dep that
    // conflicts against ANY record. Dep index 1 (table 42) conflicts.
    let batch_idx = gate.predicate_conflicts_batch(&deps, 0);
    assert_eq!(batch_idx, Some(1), "batch should detect dep[1] (table 42)");

    // Cross-check: the per-dep loop agrees on which deps conflict.
    for (i, dep) in deps.iter().enumerate() {
        let per_dep = gate.predicate_conflicts(dep, 0);
        // batch short-circuits at the FIRST conflicting dep, so a dep
        // AFTER the first conflict may be conflating but still true.
        if per_dep {
            assert!(
                batch_idx.is_some() && batch_idx.unwrap() <= i,
                "per-dep says dep[{i}] conflicts but batch found none / a later one"
            );
        }
    }

    // Non-conflicting deps → batch returns None (commits successfully).
    let clean = vec![PredicateDep::TableScan { table_token: 100 }];
    assert!(gate.predicate_conflicts_batch(&clean, 0).is_none());

    // Empty window (snapshot == last) → None.
    assert!(gate.predicate_conflicts_batch(&deps, 15).is_none());
}

// ── P3a: inter-batch phantom — record_conflicts against a batch-local
//        footprint (the building blocks the commit pipeline's Phase 2-bis
//        guards use). The committed-log path is already covered by
//        commit_log_window_scan_*; this verifies the SAME footprint shape
//        (build_footprint_from_tx) and the SAME conflict predicate
//        (record_conflicts) detect an intra-batch phantom without going
//        through the gate's published log. ──────────────────────────────

#[test]
fn p3a_batch_footprint_table_scan_conflict_detected() {
    // A footprint produced exactly as the leader produces it for an
    // accepted survivor: build_footprint_from_tx on a Serializable tx that
    // touched table 42.
    let footprint = CommitWriteRecord {
        commit_version: 7,
        per_table: TFxMap::from_iter([(
            42u64,
            TableWriteFootprint {
                touched: true,
                inserted_index_keys: vec![],
            },
        )]),
    };

    // A subsequent survivor whose predicate scans table 42 → conflict.
    assert!(
        record_conflicts(&footprint, &PredicateDep::TableScan { table_token: 42 }),
        "table-scan predicate over a written table must conflict with the batch footprint"
    );
    // A predicate over a disjoint table → no conflict.
    assert!(
        !record_conflicts(&footprint, &PredicateDep::TableScan { table_token: 99 }),
        "disjoint table predicate must NOT conflict"
    );
}

#[test]
fn p3a_build_footprint_from_tx_snapshot_is_empty() {
    // Snapshot txs never produce SSI footprints — so the leader's
    // `!footprint.is_empty()` guard skips accumulating them, and the
    // intra-batch phantom check is a no-op for non-Serializable survivors.
    let ctx = crate::TxContext::new(TxId::new(1), 0, 0, IsolationLevel::Snapshot);
    let fp = build_footprint_from_tx(&ctx, 5);
    assert!(
        fp.is_empty(),
        "Snapshot tx footprint must be empty (no phantom protection)"
    );
}

#[test]
fn commit_log_index_range_intersects_posting_key() {
    use std::ops::Bound;
    let gate = RepoTxGate::new(0, 1);

    let index_id: u64 = 7;

    // Build a posting key: SORTED_TAG || index_id BE8 || encoded_value || rid(16)
    let make_posting = |encoded: &[u8]| -> Bytes {
        let mut k = Vec::with_capacity(SORTED_PREFIX_LEN + encoded.len() + 16);
        k.push(SORTED_TAG);
        k.extend_from_slice(&index_id.to_be_bytes());
        k.extend_from_slice(encoded);
        k.extend_from_slice(&[0xAAu8; 16]); // fake rid
        Bytes::from(k)
    };

    // Build a bound prefix: SORTED_TAG || index_id BE8 || tail
    let make_bound = |tail: &[u8]| -> Bytes {
        let mut b = Vec::with_capacity(SORTED_PREFIX_LEN + tail.len());
        b.push(SORTED_TAG);
        b.extend_from_slice(&index_id.to_be_bytes());
        b.extend_from_slice(tail);
        Bytes::from(b)
    };

    // Two posting keys committed at v=7.
    let rec = CommitWriteRecord {
        commit_version: 7,
        per_table: TFxMap::from_iter([(
            42,
            TableWriteFootprint {
                touched: true,
                inserted_index_keys: vec![
                    make_posting(&[0x10]), // "low"
                    make_posting(&[0x50]), // "high"
                ],
            },
        )]),
    };
    gate.record_commit_writes(rec);
    // Publish through v=7 so the record is in the window `(0, 7]`.
    gate.publish_committed_max(7);

    // Range covering only the LOW key.
    let hits_low = PredicateDep::IndexRange {
        table_token: 42,
        index_id,
        lo: Bound::Included(make_bound(&[0x00])),
        hi: Bound::Included(make_bound(&[0x20, 0xFF, 0xFF, 0xFF])),
    };
    // Range that misses both keys entirely.
    let misses = PredicateDep::IndexRange {
        table_token: 42,
        index_id,
        lo: Bound::Included(make_bound(&[0x60])),
        hi: Bound::Included(make_bound(&[0x70])),
    };
    assert!(gate.predicate_conflicts(&hits_low, 0));
    assert!(!gate.predicate_conflicts(&misses, 0));
}

#[test]
fn commit_log_prune_below_min_alive() {
    let gate = RepoTxGate::new(0, 1);
    let mk = |v: u64| CommitWriteRecord {
        commit_version: v,
        per_table: TFxMap::from_iter([(
            1,
            TableWriteFootprint {
                touched: true,
                inserted_index_keys: vec![],
            },
        )]),
    };
    for v in [1u64, 2, 3, 4, 5] {
        gate.record_commit_writes(mk(v));
    }
    assert_eq!(gate.commit_log_len(), 5);

    let removed = gate.prune_commit_log_below(3);
    assert_eq!(removed, 3); // v=1,2,3 dropped
    assert_eq!(gate.commit_log_len(), 2); // v=4,5 remain
}

#[test]
fn commit_log_prune_uses_min_alive_floor() {
    let gate = Arc::new(RepoTxGate::new(0, 1));
    // Publish through v=5 so last_committed=5.
    for _ in 0..5 {
        let guard = gate.assign_next_version_guarded();
        let v = guard.version();
        gate.record_commit_writes(CommitWriteRecord {
            commit_version: v,
            per_table: TFxMap::from_iter([(
                1,
                TableWriteFootprint {
                    touched: true,
                    inserted_index_keys: vec![],
                },
            )]),
        });
        guard.commit();
    }
    assert_eq!(gate.commit_log_len(), 5);

    let floor = gate.min_alive(); // = last_committed() = 5 (no snapshots)
    gate.prune_commit_log_below(floor);
    assert_eq!(gate.commit_log_len(), 0); // all <=5 dropped, none left
}

/// A10 in-flight barrier: `min_alive()` returns 0 while an opener is
/// mid-registration, so `prune_commit_log_below(min_alive())` is a no-op
/// (no records have `commit_version <= 0`). This protects the in-flight
/// reader's predicate-conflict window from being pruned by a racing
/// background GC tick.
#[test]
fn a10_min_alive_barrier_protects_commit_log() {
    let gate = RepoTxGate::new(0, 1);
    let mk = |v: u64| CommitWriteRecord {
        commit_version: v,
        per_table: TFxMap::from_iter([(
            1,
            TableWriteFootprint {
                touched: true,
                inserted_index_keys: vec![],
            },
        )]),
    };
    for v in 1..=5 {
        gate.record_commit_writes(mk(v));
    }
    for version in 1..=5 {
        gate.completion().mark(version, State::Materialized);
    }
    gate.publish_committed_max(5);
    assert_eq!(gate.commit_log_len(), 5);

    // Without barrier: min_alive = last_committed = 5, snapshots are empty.
    assert_eq!(gate.min_alive(), 5);
    assert!(gate.active_snapshots_empty());

    // Hold the in-flight barrier — simulates a reader mid-open_snapshot.
    let barrier = gate.test_hold_opening_barrier();
    assert!(gate.snapshots_opening());

    // min_alive() now returns 0 (maximally conservative).
    assert_eq!(
        gate.min_alive(),
        0,
        "barrier held: min_alive must return 0 to protect all versions"
    );
    assert!(
        !gate.active_snapshots_empty(),
        "barrier held: active_snapshots_empty must return false"
    );

    // prune_commit_log_below(0) is a no-op — no record has commit_version <= 0.
    let removed = gate.prune_commit_log_below(gate.min_alive());
    assert_eq!(removed, 0, "barrier held: prune must not remove anything");
    assert_eq!(
        gate.commit_log_len(),
        5,
        "barrier held: all 5 records must survive"
    );

    // Release the barrier — reader completes registration.
    drop(barrier);

    // Now min_alive returns to normal and pruning proceeds.
    assert_eq!(gate.min_alive(), 5);
    let removed = gate.prune_commit_log_below(gate.min_alive());
    assert_eq!(removed, 5, "barrier released: prune removes all 5 records");
    assert_eq!(gate.commit_log_len(), 0);
}

// ── Phase C Step 7: prune commit-write-log tests ──────────────────

#[test]
fn prune_commit_write_log_drops_only_at_or_below_min() {
    let gate = RepoTxGate::new(0, 1);
    let mk = |v: u64| CommitWriteRecord {
        commit_version: v,
        per_table: TFxMap::from_iter([(
            1,
            TableWriteFootprint {
                touched: true,
                inserted_index_keys: vec![],
            },
        )]),
    };
    for v in 1..=5 {
        gate.record_commit_writes(mk(v));
    }
    // Publish through v=5: all records have settled.
    for version in 1..=5 {
        gate.completion().mark(version, State::Materialized);
    }
    gate.publish_committed_max(5);
    assert_eq!(gate.commit_log_len(), 5);

    // Prune with floor=3: entries 1,2,3 dropped, 4,5 remain.
    let removed = gate.prune_commit_log_below(3);
    assert_eq!(removed, 3);
    assert_eq!(gate.commit_log_len(), 2);

    // Verify 4 and 5 survive: predicate_conflicts at snapshot=3 sees v>3.
    assert!(gate.predicate_conflicts(&PredicateDep::TableScan { table_token: 1 }, 3));
    // And snapshot=5 sees nothing.
    assert!(!gate.predicate_conflicts(&PredicateDep::TableScan { table_token: 1 }, 5));
}

#[test]
fn prune_commit_write_log_empty_is_noop_no_write_lock() {
    // On an empty log, prune returns 0 immediately. This exercises the
    // fast path that protects Snapshot/non-tx repos from write-lock
    // acquisition overhead. The test simply asserts the return value and
    // idempotency — the "no write lock" part is a design invariant, not
    // directly observable from outside.
    let gate = RepoTxGate::fresh();
    assert_eq!(gate.commit_log_len(), 0);
    let removed = gate.prune_commit_log_below(100);
    assert_eq!(removed, 0);
    assert_eq!(gate.commit_log_len(), 0);
}

#[test]
fn prune_commit_write_log_idempotent() {
    let gate = RepoTxGate::new(0, 1);
    let mk = |v: u64| CommitWriteRecord {
        commit_version: v,
        per_table: TFxMap::from_iter([(
            1,
            TableWriteFootprint {
                touched: true,
                inserted_index_keys: vec![],
            },
        )]),
    };
    for v in 1..=3 {
        gate.record_commit_writes(mk(v));
    }
    assert_eq!(gate.commit_log_len(), 3);

    // First prune at floor=2: removes 1,2.
    let r1 = gate.prune_commit_log_below(2);
    assert_eq!(r1, 2);
    assert_eq!(gate.commit_log_len(), 1);

    // Same floor again: nothing to remove.
    let r2 = gate.prune_commit_log_below(2);
    assert_eq!(r2, 0);
    assert_eq!(gate.commit_log_len(), 1);

    // Higher floor removes the last entry.
    let r3 = gate.prune_commit_log_below(10);
    assert_eq!(r3, 1);
    assert_eq!(gate.commit_log_len(), 0);

    // On empty, idempotent.
    let r4 = gate.prune_commit_log_below(10);
    assert_eq!(r4, 0);
}

#[test]
fn build_footprint_is_noop_off_serializable() {
    let tx = crate::TxContext::new(TxId::new(1), 0, 10, IsolationLevel::Snapshot);
    let rec = build_footprint_from_tx(&tx, 99);
    assert!(rec.is_empty(), "Snapshot must produce empty footprint");

    // And `record_commit_writes` on an empty record is a no-op.
    let gate = RepoTxGate::fresh();
    gate.record_commit_writes(rec);
    assert_eq!(gate.commit_log_len(), 0);
}

#[test]
fn build_footprint_projects_index_set_postings_only() {
    let mut tx = crate::TxContext::new(TxId::new(1), 0, 10, IsolationLevel::Serializable);
    tx.index_write_set.push((
        42,
        IndexWriteOp::SetPosting {
            key: Bytes::from_static(b"K1"),
            value: Bytes::from_static(b"V"),
            provenance: Default::default(),
        },
    ));
    tx.index_write_set.push((
        42,
        IndexWriteOp::RemovePosting {
            key: Bytes::from_static(b"K_DEL"),
            provenance: Default::default(),
            owner: None,
        },
    ));
    tx.index_write_set.push((
        42,
        IndexWriteOp::BumpFtsStats {
            doc_len: 7,
            sign: 1,
            provenance: Default::default(),
        },
    ));

    let rec = build_footprint_from_tx(&tx, 11);
    let f = &rec.per_table[&42];
    assert!(f.touched);
    assert_eq!(f.inserted_index_keys, vec![Bytes::from_static(b"K1")]);
}

#[tokio::test]
async fn record_commit_writes_concurrent_no_loss() {
    // Lock-free CAS append under simulated commit_lock serialisation.
    let gate = Arc::new(RepoTxGate::fresh());
    let n = 50u64;
    let mut handles = Vec::new();
    for i in 1..=n {
        let g = Arc::clone(&gate);
        handles.push(tokio::spawn(async move {
            let _lock = g.commit_lock().await;
            let v = g.assign_next_version();
            g.publish_committed_max(v);
            g.record_commit_writes(CommitWriteRecord {
                commit_version: v,
                per_table: TFxMap::from_iter([(
                    i,
                    TableWriteFootprint {
                        touched: true,
                        inserted_index_keys: vec![],
                    },
                )]),
            });
        }));
    }
    for h in handles {
        h.await.unwrap();
    }
    assert_eq!(gate.commit_log_len(), n as usize);
}

// ---- RV-TX-3095C5C9 / RV-TX-06ED4CDB regression pins ---------------------

#[tokio::test]
async fn rv_repo_tx_gate_3095c5c9_min_alive_is_bounded_lookup() {
    let gate = RepoTxGate::new(100, 1);
    let mut guards = Vec::new();
    for pin in 0..64u64 {
        guards.push(gate.open_snapshot_at(pin).await);
    }
    let before = crate::repo_tx_gate::min_alive_probe();
    assert_eq!(gate.min_alive(), 0);
    let examined = crate::repo_tx_gate::min_alive_probe() - before;
    assert_eq!(
        examined, 1,
        "min_alive examined {examined} entries for 64 registered snapshots — full-map iteration"
    );
    // Dropping the minimum pin moves the floor to the next pinned version.
    drop(guards.remove(0));
    assert_eq!(gate.min_alive(), 1);
}

#[test]
fn rv_progress_06ed4cdb_record_conflicts_bounded_interval() {
    // Sorted posting vector whose target index's keys are interleaved with
    // two other indexes' keys: the bounded search must skip foreign-prefix
    // runs without changing the verdict.
    let mk = |index_id: u64, v: u64| {
        let mut k = vec![SORTED_TAG];
        k.extend_from_slice(&index_id.to_be_bytes());
        k.extend_from_slice(&v.to_be_bytes());
        Bytes::from(k)
    };
    let mut keys: Vec<Bytes> = Vec::new();
    for v in 0..16u64 {
        keys.push(mk(1, v));
        keys.push(mk(2, v));
        keys.push(mk(3, v));
    }
    keys.sort();
    // Probe instrumentation: bounded walk for an INCLUDED lower bound.
    let probe_before = index_range_probe();
    assert!(index_range_overlaps_sorted(
        &keys,
        2,
        &Bound::Included(mk(2, 8)),
        &Bound::Included(mk(2, 9))
    ));
    let probe_first = index_range_probe() - probe_before;
    assert_eq!(
        probe_first, 1,
        "Included-lo walk examined {probe_first} keys — start-at-0 linear scan"
    );
    // Probe instrumentation: bounded walk for an UNBOUNDED lower bound —
    // the walk must start inside index 2's prefix run, not at key 0.
    let probe_before = index_range_probe();
    assert!(index_range_overlaps_sorted(
        &keys,
        2,
        &Bound::Unbounded,
        &Bound::Included(mk(2, 9))
    ));
    let probe_unbounded = index_range_probe() - probe_before;
    assert_eq!(
        probe_unbounded, 1,
        "Unbounded-lo walk examined {probe_unbounded} keys — binary-search prefix jump missing"
    );
    assert!(index_range_overlaps_sorted(
        &keys,
        2,
        &Bound::Included(mk(2, 8)),
        &Bound::Included(mk(2, 9))
    ));
    // Interval strictly before the first index-2 key.
    assert!(!index_range_overlaps_sorted(
        &keys,
        2,
        &Bound::Included(mk(2, 0)),
        &Bound::Excluded(mk(2, 0))
    ));
    // Interval strictly after the last index-2 key.
    assert!(!index_range_overlaps_sorted(
        &keys,
        2,
        &Bound::Excluded(mk(2, 15)),
        &Bound::Included(mk(2, 99))
    ));
    // Bounded interval search through record_conflicts.
    let rec = CommitWriteRecord {
        commit_version: 1,
        per_table: TFxMap::from_iter([(
            7u64,
            TableWriteFootprint {
                touched: true,
                inserted_index_keys: keys,
            },
        )]),
    };
    let dep = PredicateDep::IndexRange {
        table_token: 7,
        index_id: 2,
        lo: Bound::Included(mk(2, 8)),
        hi: Bound::Included(mk(2, 9)),
    };
    assert!(record_conflicts(&rec, &dep));
    let miss = PredicateDep::IndexRange {
        table_token: 7,
        index_id: 2,
        lo: Bound::Excluded(mk(2, 15)),
        hi: Bound::Included(mk(2, 99)),
    };
    assert!(!record_conflicts(&rec, &miss));
}

// ---- RV-TX-3095C5C9 (round 2): snapshot-minimum index handoff atomicity ---

#[tokio::test]
async fn rv_repo_tx_gate_3095c5c9_snapshot_min_index_handoff_is_atomic() {
    let gate = RepoTxGate::new(100, 1);
    let mut guard = gate.open_snapshot_at(9).await;
    assert_eq!(guard.version(), 9);
    gate.test_set_drop_hook(&mut guard, |tree_present| {
        assert!(
            !tree_present,
            "tree key must already be removed between the production mutations"
        );
    });
    drop(guard);

    // Reopen the same pin after dropping the real guard; the live pin must
    // still constrain the floor and be removed by its own real drop.
    let reopened = gate.open_snapshot_at(9).await;
    assert_eq!(gate.min_alive(), 9);
    drop(reopened);
    assert!(!gate.snapshot_min_index_contains(9));
}

#[test]
fn dropped_version_guard_leaves_a_permit_for_the_drain() {
    let gate = RepoTxGate::fresh();
    let signal = gate.drain_work();
    let mut guard = gate.assign_next_version_guarded();
    guard.wal_accepted();
    drop(guard);
    // Nobody was parked at the drop: the signal must still be there.
    assert!(signal.notified().now_or_never().is_some());
}

/// #2822: a scan holds rows, not footprints: it validates nothing.
#[test]
fn a_running_scan_keeps_no_footprint() {
    let gate = RepoTxGate::new(4, 1);
    let scan = gate.pin_scan(|| gate.last_committed());
    let write = gate.assign_next_version_guarded();
    gate.record_commit_writes(CommitWriteRecord {
        commit_version: write.version(),
        per_table: TFxMap::from_iter([(42, TableWriteFootprint::default())]),
    });
    write.commit();
    gate.retire_commit_writes();
    assert_eq!(gate.min_alive(), 4, "the scan holds its rows");
    assert_eq!(gate.commit_log_len(), 0);
    drop(scan);
}
