//! PERF-233: what the SSI footprint of a direct write costs without a
//! Serializable transaction.
//!
//! The write used to skip its footprint while `active_serializable_count` was
//! zero. That was unsound: a Serializable transaction can open below the write
//! after the count was read and before the write settles (#2822, see
//! `direct_write_window_tests`). The footprint is now always recorded and
//! dropped again when no snapshot lies below it any more. Cost: one log entry
//! inserted and removed per direct write. The log holds the writes that
//! overlap and those above the oldest open snapshot; the last of them to
//! settle, or the next write, drops them.

use std::sync::Arc;

use shamir_engine_table::DirectWritePostingsPauseHook;
use shamir_query_types::batch::VisibilityWait;
use shamir_tx::IsolationLevel;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use crate::table::TableConfig;

use super::super::helpers::make_repo;

/// PERF-233 — direct inserts WITHOUT an open snapshot must not leave anything
/// in the commit_write_log; with one they must.
///
/// Sequence:
///   1. No snapshot → direct insert → log stays empty.
///   2. Open Serializable snapshot → direct insert → log grows by 1.
///   3. Drop the guard → direct insert → log is empty again.
#[tokio::test]
async fn perf233_nontx_footprint_leaves_no_trace_without_serializable_snapshot() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("t"));
    let tbl = repo.get_table("t").await.unwrap();
    let gate = repo.tx_gate().await.unwrap();

    // --- Phase 1: no snapshot open.
    assert_eq!(
        gate.active_serializable_count(),
        0,
        "baseline: no Serializable snapshots"
    );
    tbl.insert(&InnerValue::Str("no_observer".into()))
        .await
        .unwrap();
    assert_eq!(
        gate.commit_log_len(),
        0,
        "the footprint must go with the settlement when no snapshot is below it"
    );

    // --- Phase 2: open a Serializable snapshot → footprint must stay.
    let (_, ser_guard) = repo.begin_tx(IsolationLevel::Serializable).await.unwrap();
    assert_eq!(
        gate.active_serializable_count(),
        1,
        "active_serializable_count must be 1 while Serializable guard is alive"
    );
    let log_before = gate.commit_log_len();
    tbl.insert(&InnerValue::Str("with_observer".into()))
        .await
        .unwrap();
    assert_eq!(
        gate.commit_log_len(),
        log_before + 1,
        "footprint must stay while a snapshot below the write is open"
    );

    // --- Phase 3: drop the Serializable guard → count returns to 0.
    drop(ser_guard);
    assert_eq!(
        gate.active_serializable_count(),
        0,
        "active_serializable_count must return to 0 after guard drop"
    );
    tbl.insert(&InnerValue::Str("no_observer_again".into()))
        .await
        .unwrap();
    assert_eq!(
        gate.commit_log_len(),
        0,
        "the next write drops what the snapshot had kept"
    );
}

/// Writers that overlap: the upper ones settle while the lowest still stands,
/// so their footprints stay, and the lowest drops them when it ends.
///
/// Red while a write dropped only its own footprint: each round left three.
#[tokio::test]
async fn perf233_overlapping_writers_leave_no_footprints() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("t"));
    let tbl = repo.get_table("t").await.unwrap();
    let gate = repo.tx_gate().await.unwrap();
    let text = |value: &str| InnerValue::Str(value.into());

    for round in 0..3 {
        let hook = Arc::new(DirectWritePostingsPauseHook::default());
        tbl.set_direct_write_postings_pause_hook(Some(Arc::clone(&hook)));
        let (writer, row) = (tbl.clone(), text("lowest"));
        let lowest = tokio::spawn(async move { writer.insert(&row).await });
        hook.wait_until_parked().await;
        tbl.set_direct_write_postings_pause_hook(None);

        for _ in 0..3 {
            let created = tbl
                .set_with_receipt(
                    RecordId::new(),
                    &text("upper"),
                    VisibilityWait::Bounded { timeout_ms: 0 },
                )
                .await
                .unwrap();
            assert!(created.value);
        }
        assert_eq!(gate.commit_log_len(), 3, "round {round}: held back");
        hook.release();
        lowest.await.unwrap().unwrap();
        assert_eq!(gate.commit_log_len(), 0, "round {round}");
    }
}

/// PERF-233 — opening a Snapshot (level-1) snapshot must NOT increment
/// `active_serializable_count`.
#[tokio::test]
async fn perf233_snapshot_isolation_does_not_increment_serializable_count() {
    let repo = make_repo();
    let gate = repo.tx_gate().await.unwrap();

    let (_, snap_guard) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    assert_eq!(
        gate.active_serializable_count(),
        0,
        "Snapshot-isolation guard must not increment active_serializable_count"
    );
    drop(snap_guard);
    assert_eq!(gate.active_serializable_count(), 0);
}
