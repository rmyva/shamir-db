//! Isolation-matrix anomaly schedules for `Serializable` (SSI).
//!
//! Pins the cells previously unverified for Serializable isolation: dirty
//! read, repeated read and cross-row read skew (all guaranteed absent —
//! every point read resolves through the tx's pinned MVCC snapshot).

use shamir_tx::IsolationLevel;
use shamir_types::types::value::InnerValue;

use crate::table::TableConfig;
use crate::tx::CommitError;

use super::support::{bounded, make_repo};

/// Serializable dirty read: while another tx holds a staged (uncommitted)
/// update, a Serializable reader must see the last committed value only, and
/// — because SSI validates the read set even for a read-only tx — its commit
/// after the writer's commit of the observed row must abort with exactly
/// `CommitError::SsiConflict`.
#[tokio::test]
async fn serializable_dirty_read_snapshot_stable_and_reader_commit_ssi_conflict() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("t"));
    let tbl = repo.get_table("t").await.unwrap();

    let rid = tbl.insert(&InnerValue::Str("v0".into())).await.unwrap();

    let (reader, _gr) = repo.begin_tx(IsolationLevel::Serializable).await.unwrap();
    let (mut writer, _gw) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();

    // Writer stages v1 but does NOT commit.
    tbl.update_tx(rid, &InnerValue::Str("v1".into()), Some(&mut writer))
        .await
        .unwrap();

    // The Serializable reader must see the committed v0, never staged v1.
    assert!(matches!(
        tbl.read_one_tx(rid, Some(&reader)).await.unwrap(),
        InnerValue::Str(ref s) if s == "v0"
    ));

    let writer_out = bounded("writer commit", repo.commit_tx(writer))
        .await
        .unwrap();
    assert!(writer_out.commit_version > reader.snapshot_version);

    // SSI validates the read set even for a read-only tx (see
    // `tx/preparation/pre_commit/locked.rs` Phase 2): the observed row's
    // version advanced past what the reader recorded, so the commit must
    // abort — snapshot-stable reads were not enough to serialize T1.
    let reader_commit = bounded("reader commit", repo.commit_tx(reader)).await;
    match reader_commit {
        Err(CommitError::SsiConflict { .. }) => {}
        other => panic!(
            "read-only Serializable reader whose observed row was concurrently \
             committed must abort with SsiConflict; got {:?}",
            other.map(|_| "Ok").unwrap_or("Err(other)")
        ),
    }
}

/// Serializable repeated read: after a concurrent tx commits a new value,
/// the open Serializable tx must re-read its original snapshot value, and
/// its subsequent commit must abort with exactly `CommitError::SsiConflict`
/// (read-set validation covers the twice-read row even with no writes).
#[tokio::test]
async fn serializable_repeated_read_snapshot_stable_and_reader_commit_ssi_conflict() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("t"));
    let tbl = repo.get_table("t").await.unwrap();

    let rid = tbl.insert(&InnerValue::Str("v0".into())).await.unwrap();

    let (t1, _g1) = repo.begin_tx(IsolationLevel::Serializable).await.unwrap();
    assert!(
        matches!(tbl.read_one_tx(rid, Some(&t1)).await.unwrap(), InnerValue::Str(ref s) if s == "v0")
    );

    // A concurrent tx commits v1 after T1's first read.
    let (mut t2, _g2) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    tbl.update_tx(rid, &InnerValue::Str("v1".into()), Some(&mut t2))
        .await
        .unwrap();
    let t2_out = bounded("T2 commit", repo.commit_tx(t2)).await.unwrap();
    assert!(t2_out.commit_version > t1.snapshot_version);

    assert!(
        matches!(tbl.read_one_tx(rid, Some(&t1)).await.unwrap(), InnerValue::Str(ref s) if s == "v0")
    );

    // Snapshot-stable second read is necessary but NOT sufficient: the
    // committed v1 advanced the observed key past T1's recorded read
    // version, so Phase 2 read-set validation must abort the read-only T1.
    let t1_commit = bounded("T1 commit", repo.commit_tx(t1)).await;
    match t1_commit {
        Err(CommitError::SsiConflict { .. }) => {}
        other => panic!(
            "read-only Serializable tx whose twice-read row was concurrently \
             committed must abort with SsiConflict; got {:?}",
            other.map(|_| "Ok").unwrap_or("Err(other)")
        ),
    }
}

/// Serializable cross-row read skew: T1 reads row A, a concurrent tx
/// updates BOTH rows and commits, T1 reads row B — both reads stay
/// snapshot-stable (no old-A/new-B mix), and T1's commit must abort with
/// exactly `CommitError::SsiConflict` (both observed rows are validated).
#[tokio::test]
async fn serializable_cross_row_read_skew_snapshot_stable_and_reader_commit_ssi_conflict() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("t"));
    let tbl = repo.get_table("t").await.unwrap();

    let rid_a = tbl.insert(&InnerValue::Str("a0".into())).await.unwrap();
    let rid_b = tbl.insert(&InnerValue::Str("b0".into())).await.unwrap();

    let (t1, _g1) = repo.begin_tx(IsolationLevel::Serializable).await.unwrap();
    assert!(
        matches!(tbl.read_one_tx(rid_a, Some(&t1)).await.unwrap(), InnerValue::Str(ref s) if s == "a0")
    );

    let (mut t2, _g2) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    tbl.update_tx(rid_a, &InnerValue::Str("a1".into()), Some(&mut t2))
        .await
        .unwrap();
    tbl.update_tx(rid_b, &InnerValue::Str("b1".into()), Some(&mut t2))
        .await
        .unwrap();
    let t2_out = bounded("T2 commit", repo.commit_tx(t2)).await.unwrap();
    assert!(t2_out.commit_version > t1.snapshot_version);

    assert!(
        matches!(tbl.read_one_tx(rid_b, Some(&t1)).await.unwrap(), InnerValue::Str(ref s) if s == "b0")
    );

    // Both recorded reads (A and B) now sit behind the concurrent commit's
    // versions — Phase 2 validation must abort the read-only T1 exactly
    // with `SsiConflict`.
    let t1_commit = bounded("T1 commit", repo.commit_tx(t1)).await;
    match t1_commit {
        Err(CommitError::SsiConflict { .. }) => {}
        other => panic!(
            "read-only Serializable tx whose cross-row reads were concurrently \
             committed must abort with SsiConflict; got {:?}",
            other.map(|_| "Ok").unwrap_or("Err(other)")
        ),
    }
}
