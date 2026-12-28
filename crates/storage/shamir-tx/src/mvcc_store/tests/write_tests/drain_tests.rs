//! Phase F.2 — `drain_to_history` unit tests.
//!
//! `drain_to_history` is the synchronous overlay→history drain used by
//! `rename_table_stores` to ensure every committed overlay entry is durable
//! in `__history__` before the store is copied to the new table name.
//!
//! Proof obligations:
//! 1. After drain, the overlay is empty (all entries reclaimed by `gc_overlay_to`).
//! 2. After drain, history holds the value for every drained version.
//! 3. Drain is idempotent — a second call on an already-drained store is a no-op.
//! 4. The durable watermark is not advanced by a table-local drain.

use bytes::Bytes;
use shamir_storage::types::KvOp;

use crate::mvcc_store::tests::gc::helpers::{
    count_history_entries, make_gate, make_mvcc, make_mvcc_with_gate,
};
use crate::mvcc_store::tests::gc::test_stores::make_failing_history_mvcc;
use crate::version_codec::encode_version_key;
use shamir_storage::types::RecordKey;
use std::sync::Arc;
use std::time::Duration;

/// Read the raw value stored in history under `encode_version_key(key, v)`.
async fn history_raw(mvcc: &crate::mvcc_store::MvccStore, key: &[u8], v: u64) -> Option<Bytes> {
    match mvcc
        .history_store()
        .get(encode_version_key(key, v).into())
        .await
    {
        Ok(val) => Some(val),
        Err(shamir_storage::error::DbError::NotFound(_)) => None,
        Err(e) => panic!("unexpected history error: {e:?}"),
    }
}

/// After draining a store with one written key, the overlay is empty and
/// history holds the value.
#[tokio::test]
async fn drain_empties_overlay_and_lands_in_history() {
    let mvcc = make_mvcc();

    // Write a key — populates overlay AND history (non-tx inline dual-write).
    let v = mvcc
        .set_versioned(
            RecordKey::from(Bytes::from_static(b"k1")),
            Bytes::from_static(b"v1"),
        )
        .await
        .unwrap();

    // Overlay should be non-empty before drain.
    assert_eq!(
        mvcc.overlay_len(),
        1,
        "overlay should hold 1 entry pre-drain"
    );

    // Drain.
    mvcc.drain_to_history().await.unwrap();

    // Overlay is now empty.
    assert_eq!(mvcc.overlay_len(), 0, "overlay must be empty post-drain");

    // History still holds the value (drain did not delete it).
    let hist_val = history_raw(&mvcc, b"k1", v).await;
    assert_eq!(
        hist_val,
        Some(Bytes::from_static(b"v1")),
        "history must hold the drained value"
    );
}

/// Drain lands ALL keys, not just one — verify with multiple writes.
#[tokio::test]
async fn drain_lands_multiple_keys() {
    let mvcc = make_mvcc();

    let _v1 = mvcc
        .set_versioned(
            RecordKey::from(Bytes::from_static(b"a")),
            Bytes::from_static(b"val-a"),
        )
        .await
        .unwrap();
    let _v2 = mvcc
        .set_versioned(
            RecordKey::from(Bytes::from_static(b"b")),
            Bytes::from_static(b"val-b"),
        )
        .await
        .unwrap();
    let v3 = mvcc
        .set_versioned(
            RecordKey::from(Bytes::from_static(b"c")),
            Bytes::from_static(b"val-c"),
        )
        .await
        .unwrap();

    assert_eq!(mvcc.overlay_len(), 3, "overlay should hold 3 entries");

    mvcc.drain_to_history().await.unwrap();

    assert_eq!(mvcc.overlay_len(), 0, "overlay must be empty post-drain");

    // All three values must be readable from history.
    assert_eq!(
        history_raw(&mvcc, b"a", 1).await,
        Some(Bytes::from_static(b"val-a"))
    );
    assert_eq!(
        history_raw(&mvcc, b"b", 2).await,
        Some(Bytes::from_static(b"val-b"))
    );
    assert_eq!(
        history_raw(&mvcc, b"c", v3).await,
        Some(Bytes::from_static(b"val-c"))
    );
}

/// A second `drain_to_history` call on an already-drained store is a no-op:
/// no panic, no error, overlay stays empty, history unchanged.
#[tokio::test]
async fn drain_is_idempotent() {
    let mvcc = make_mvcc();

    mvcc.set_versioned(
        RecordKey::from(Bytes::from_static(b"k")),
        Bytes::from_static(b"v"),
    )
    .await
    .unwrap();

    // First drain.
    mvcc.drain_to_history().await.unwrap();
    assert_eq!(mvcc.overlay_len(), 0);

    let hist_count_after_first = count_history_entries(&mvcc).await;

    // Second drain — must be a no-op.
    mvcc.drain_to_history().await.unwrap();
    assert_eq!(
        mvcc.overlay_len(),
        0,
        "overlay must stay empty after re-drain"
    );

    let hist_count_after_second = count_history_entries(&mvcc).await;
    assert_eq!(
        hist_count_after_first, hist_count_after_second,
        "history entry count must not change on idempotent re-drain"
    );
}

/// Drain on a fresh (never-written) store is a no-op — no panic, no error.
#[tokio::test]
async fn drain_on_empty_store_is_noop() {
    let mvcc = make_mvcc();

    // No writes — overlay is empty, visibility watermark is 0.
    mvcc.drain_to_history().await.unwrap();

    assert_eq!(mvcc.overlay_len(), 0);
    assert_eq!(count_history_entries(&mvcc).await, 0);
}

/// After drain, `get_current` still returns the correct value — the
/// read path resolves from history (overlay miss → history fallback).
#[tokio::test]
async fn get_current_works_after_drain() {
    let mvcc = make_mvcc();

    mvcc.set_versioned(
        RecordKey::from(Bytes::from_static(b"k")),
        Bytes::from_static(b"v1"),
    )
    .await
    .unwrap();

    mvcc.drain_to_history().await.unwrap();

    // Read path must still resolve correctly from history after overlay GC.
    let val = mvcc
        .get_current(RecordKey::from(Bytes::from_static(b"k")))
        .await
        .unwrap();
    assert_eq!(val, Some(Bytes::from_static(b"v1")));
}

/// Drain advances the durable watermark to the visibility watermark.
#[tokio::test]
async fn drain_advances_durable_watermark() {
    let mvcc = make_mvcc();

    mvcc.set_versioned(
        RecordKey::from(Bytes::from_static(b"k")),
        Bytes::from_static(b"v"),
    )
    .await
    .unwrap();

    let visibility = mvcc.inner.gate.last_committed();
    assert!(
        visibility > 0,
        "visibility watermark must be > 0 after write"
    );

    // Drain should advance durable watermark to visibility.
    mvcc.drain_to_history().await.unwrap();

    let durable = mvcc.inner.gate.durable_watermark();
    assert_eq!(
        durable, visibility,
        "durable watermark must equal visibility after drain"
    );
}

/// CRIT-3 (#437): `drain_to_history` on ONE table must NOT advance the
/// (repo-shared) durable watermark past a DIFFERENT table's still-undrained
/// version. `self.inner.gate` is a single `Arc<RepoTxGate>` shared across every
/// table in a repo (mirrors production: `per_table_mvcc` stores share one
/// gate) — pre-fix, `drain_to_history` called `gate.mark_durable(visibility)`
/// where `visibility` is the repo-GLOBAL last_committed, not this table's own
/// drained versions. If table B commits AFTER table A's last drained
/// version but BEFORE A's `drain_to_history` runs (the RENAME-race the
/// audit describes), the pre-fix code would mark B's version durable
/// despite never having drained B's overlay — opening the door for a
/// repo-wide overlay GC to erase B's only RAM copy before it ever reaches
/// history.
#[tokio::test]
async fn drain_on_one_table_does_not_advance_watermark_past_another_undrained_table() {
    let gate = make_gate();
    let table_a = make_mvcc_with_gate(gate.clone());
    let table_b = make_mvcc_with_gate(gate.clone());

    // Both tables commit via `apply_committed_visible` + a manual
    // `VersionGuard` — this is the REAL tx-commit ack-path shape (populate
    // the overlay, mark visibility Materialized) that leaves durability
    // to a LATER drain (the background Drainer, or here, `drain_to_history`
    // on RENAME). `set_versioned` (used by the OTHER tests in this file) is
    // the "non-tx" path and marks `mark_durable` INLINE at write time
    // (`mvcc_store/mod.rs::set_versioned`) — it would make every version
    // durable immediately, defeating the whole point of this test (there
    // would be nothing left "undrained" for table A's drain to wrongly
    // mark durable).
    //
    // Table A commits first (version 1) — visible, NOT durable.
    let guard_a = table_a.inner.gate.assign_next_version_guarded();
    let v_a = guard_a.version();
    table_a.apply_committed_visible(
        &[KvOp::Set(
            Bytes::from_static(b"a-key").into(),
            Bytes::from_static(b"a-val"),
        )],
        v_a,
    );
    guard_a.commit();

    // Table B commits second (version 2) — visible, NOT durable. This is
    // the version drain_to_history on A must NOT mark durable, since A
    // never touched B's overlay.
    let guard_b = table_b.inner.gate.assign_next_version_guarded();
    let v_b = guard_b.version();
    table_b.apply_committed_visible(
        &[KvOp::Set(
            Bytes::from_static(b"b-key").into(),
            Bytes::from_static(b"b-val"),
        )],
        v_b,
    );
    guard_b.commit();
    assert!(v_b > v_a, "table B's commit must be the later version");
    assert_eq!(
        gate.durable_watermark(),
        0,
        "test setup: neither commit is durable yet — both are only visible"
    );

    // Repo-global visibility now covers BOTH tables' versions.
    assert_eq!(gate.last_committed(), v_b);

    // Drain ONLY table A (the RENAME path drains the table being renamed,
    // not every table in the repo).
    table_a.drain_to_history().await.unwrap();
    assert_eq!(
        history_raw(&table_a, b"a-key", v_a).await,
        Some(Bytes::from_static(b"a-val"))
    );
    // The shared durable watermark must NOT have jumped to v_b —
    // table B's overlay entry was never drained by this call. Pre-fix, this
    // would have incorrectly advanced to v_b (the repo-global `visibility`
    // at the time of A's drain).
    let durable = gate.durable_watermark();
    assert!(
        durable < v_b,
        "CRIT-3 regression: draining table A alone must not mark table B's \
         undrained version {v_b} durable (got durable_watermark={durable}) — \
         this would let a repo-wide overlay GC erase B's only RAM copy \
         before it ever reaches history"
    );
    assert_eq!(
        durable, 0,
        "a table-local drain cannot certify a repository-wide version"
    );

    // Table B's overlay entry must still be present and readable — the
    // failure mode this guards against is exactly its premature erasure.
    assert_eq!(
        table_b.overlay_len(),
        1,
        "table B's overlay entry must survive table A's drain untouched"
    );
    let b_val = table_b
        .get_current(RecordKey::from(Bytes::from_static(b"b-key")))
        .await
        .unwrap();
    assert_eq!(
        b_val,
        Some(Bytes::from_static(b"b-val")),
        "table B's value must still be readable after table A's drain"
    );

    // Table B's forced table-local drain leaves the repository watermark unchanged.
    table_b.drain_to_history().await.unwrap();
    assert_eq!(
        gate.durable_watermark(),
        0,
        "forced drains do not establish repository-wide completion"
    );
}

#[tokio::test]
async fn rv_tx_e5e0cc50_same_version_other_table_remains_undurable() {
    let gate = make_gate();
    let table_a = make_mvcc_with_gate(gate.clone());
    let table_b = make_mvcc_with_gate(gate.clone());
    let commit = gate.assign_next_version_guarded();
    let version = commit.version();
    table_a.apply_committed_visible(
        &[KvOp::Set(
            Bytes::from_static(b"same-a").into(),
            Bytes::from_static(b"a"),
        )],
        version,
    );
    table_b.apply_committed_visible(
        &[KvOp::Set(
            Bytes::from_static(b"same-b").into(),
            Bytes::from_static(b"b"),
        )],
        version,
    );
    commit.commit();
    table_a.drain_to_history().await.unwrap();

    // The value reached table A's raw history, but the table-local forced
    // drain does not retire entries or advance the repository watermark.
    assert_eq!(
        history_raw(&table_a, b"same-a", version).await,
        Some(Bytes::from_static(b"a"))
    );
    assert_eq!(gate.durable_watermark(), 0);
    assert_eq!(table_b.overlay_len(), 1);
    assert_eq!(
        table_b
            .get_current(RecordKey::from(Bytes::from_static(b"same-b")))
            .await
            .unwrap(),
        Some(Bytes::from_static(b"b"))
    );

    // This models the repository coordinator completing both stores. The
    // forced table-local drain alone does not retire B's overlay entry.
    table_b
        .write_committed_to_history(
            &[KvOp::Set(
                Bytes::from_static(b"same-b").into(),
                Bytes::from_static(b"b"),
            )],
            version,
        )
        .await
        .unwrap();
    gate.mark_durable(version);
    table_a.gc_overlay_to(gate.durable_watermark());
    table_b.gc_overlay_to(gate.durable_watermark());

    assert_eq!(table_b.overlay_len(), 0);
    assert_eq!(
        history_raw(&table_b, b"same-b", version).await,
        Some(Bytes::from_static(b"b"))
    );
    assert_eq!(
        table_b
            .get_current(RecordKey::from(Bytes::from_static(b"same-b")))
            .await
            .unwrap(),
        Some(Bytes::from_static(b"b"))
    );
}

/// #1032: `drain_to_history` holds `drain_exclusive` for its ENTIRE
/// duration, so a concurrent `write_committed_batch_to_history` (the
/// background Drainer's periodic path) for the SAME table serializes with it
/// rather than racing `self.inner.history.transact(...)` against it (see
/// `batched_write_waits_for_drain_exclusive_instead_of_skipping` for the
/// other direction).
///
/// Proof, without any pause hook or timing-sensitive assertion beyond the
/// standard "block until released" shape already used elsewhere in this
/// codebase (e.g. F-3's admission tests): hold `drain_exclusive`
/// externally BEFORE spawning `drain_to_history`, so the spawned call is
/// guaranteed to park on the SAME lock this test already holds — no race
/// to lose.
#[tokio::test]
async fn drain_to_history_blocks_concurrent_batched_drain() {
    let mvcc = Arc::new(make_mvcc());

    let v = mvcc
        .set_versioned(
            RecordKey::from(Bytes::from_static(b"k1")),
            Bytes::from_static(b"v1"),
        )
        .await
        .unwrap();
    assert_eq!(mvcc.overlay_len(), 1);

    // Hold the SAME field a real forced drain would hold, BEFORE spawning
    // drain_to_history — guarantees the spawned call parks here, not a
    // timing-dependent race to acquire first.
    let held = mvcc.lock_drain_exclusive_for_test().await;

    let mvcc_spawned = Arc::clone(&mvcc);
    let drain_task = tokio::spawn(async move { mvcc_spawned.drain_to_history().await });

    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(
        !drain_task.is_finished(),
        "#1032: drain_to_history must block on drain_exclusive while it is \
         externally held (pre-fix it took no such lock and would finish \
         immediately)"
    );
    // Nothing drained yet — the overlay entry survives untouched.
    assert_eq!(
        mvcc.overlay_len(),
        1,
        "overlay must be untouched while drain_to_history is blocked"
    );

    drop(held);

    drain_task
        .await
        .unwrap()
        .expect("drain_to_history must complete once drain_exclusive is released");
    assert_eq!(
        mvcc.overlay_len(),
        0,
        "overlay must be drained after unblocking"
    );
    assert_eq!(
        count_history_entries(&mvcc).await,
        1,
        "the drained entry must have landed in history"
    );
    let _ = v;
}

/// #1234: a batched drain write that contends with another history writer
/// must WAIT for it, never return `Ok` without writing. `Drainer::drain_step`
/// reads `Ok` as "landed in history" and goes on to `mark_durable`, commit the
/// WAL marker and GC the overlay, so a silent skip leaves a window (or, if the
/// other writer fails, a permanent loss) where neither overlay nor history
/// holds the commit.
#[tokio::test]
async fn batched_write_waits_for_drain_exclusive_instead_of_skipping() {
    let mvcc = Arc::new(make_mvcc());
    let version = 7u64;
    let pass = vec![(
        version,
        vec![KvOp::Set(
            RecordKey::from(Bytes::from_static(b"k1")),
            Bytes::from_static(b"v1"),
        )],
    )];

    let held = mvcc.lock_drain_exclusive_for_test().await;

    let mvcc_spawned = Arc::clone(&mvcc);
    let write_task =
        tokio::spawn(async move { mvcc_spawned.write_committed_batch_to_history(&pass).await });

    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(
        !write_task.is_finished(),
        "#1234: the batched write must park on drain_exclusive while it is held \
         (a try_lock deferral returns Ok(()) here with nothing written)"
    );
    assert_eq!(
        history_raw(&mvcc, b"k1", version).await,
        None,
        "nothing may be in history while the write is parked"
    );

    drop(held);

    write_task
        .await
        .unwrap()
        .expect("the batched write must complete once drain_exclusive is released");
    assert_eq!(
        history_raw(&mvcc, b"k1", version).await,
        Some(Bytes::from_static(b"v1")),
        "the batched write must have landed in history"
    );
}

// ================================================================
// RV-TX-D54D3EE5 — a FAILED drain must release `drain_exclusive`.
// ================================================================

/// RV-TX-D54D3EE5 — drain-error guard release: when `drain_to_history`
/// fails mid-drain (injected history I/O fault), the `drain_exclusive`
/// guard must still be released, so a retrying drain (or the background
/// batched drainer) is not wedged behind a leaked lock forever.
///
/// Proof is timing-bounded but deterministic: a leaked tokio Mutex guard
/// NEVER releases, so the timeout cannot flake — the retry either acquires
/// (guard released, current behaviour) or the assertion fails.
#[tokio::test]
async fn rv_tx_d54d3ee5_failed_drain_releases_drain_exclusive() {
    let gate = make_gate();
    let (mvcc, history) = make_failing_history_mvcc(gate.clone());

    // Commit a visible-but-undurable overlay entry (the real tx-ack shape):
    // this gives the drain real work to do.
    let guard = mvcc.inner.gate.assign_next_version_guarded();
    let v = guard.version();
    mvcc.apply_committed_visible(
        &[KvOp::Set(
            RecordKey::from(Bytes::from_static(b"k1")),
            Bytes::from_static(b"v1"),
        )],
        v,
    );
    guard.commit();
    assert_eq!(mvcc.overlay_len(), 1, "setup: overlay holds the commit");
    assert_eq!(gate.durable_watermark(), 0, "setup: nothing durable yet");

    // Fail the drain's history write.
    history
        .fail_set
        .store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(
        mvcc.drain_to_history().await.is_err(),
        "the injected history fault must fail the drain"
    );
    history
        .fail_set
        .store(false, std::sync::atomic::Ordering::Relaxed);

    // The guard must have been dropped with the error path: a retrying
    // drain acquires the lock and completes. A leaked guard would never
    // release, so the timeout fires deterministically and the test fails.
    let retry = tokio::time::timeout(Duration::from_millis(1000), mvcc.drain_to_history()).await;
    assert!(
        retry.is_ok(),
        "RV-TX-D54D3EE5: drain_exclusive must be released after a failed drain"
    );
    retry
        .expect("guard released")
        .expect("retry drain must succeed once the fault is disarmed");
    // The table-local drain writes history but leaves retiring the overlay to
    // the repository coordinator (RV-TX-E5E0CC50): the entry stays until the
    // watermark covers it.
    assert_eq!(
        mvcc.overlay_len(),
        1,
        "a table-local drain does not retire undurable overlay entries"
    );
    gate.mark_durable(v);
    mvcc.gc_overlay_to(gate.durable_watermark());
    assert_eq!(
        mvcc.overlay_len(),
        0,
        "the overlay retires once the coordinator advances the watermark"
    );
}
