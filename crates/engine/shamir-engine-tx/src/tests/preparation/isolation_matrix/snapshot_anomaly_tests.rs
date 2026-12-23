//! Isolation-matrix anomaly schedules for `Snapshot` (SI).
//!
//! Pins the two cells of the 6x3 isolation matrix that were previously
//! unverified for Snapshot isolation: write skew (allowed — SI performs no
//! read-set validation) and cross-row read skew (guaranteed absent — every
//! read resolves through the tx's pinned MVCC snapshot).

use shamir_tx::IsolationLevel;
use shamir_types::types::value::InnerValue;

use crate::table::TableConfig;

use super::support::{bounded, make_repo};

/// Snapshot write skew: T1 and T2 read both rows, then T1 writes `y` and
/// T2 writes `x` (disjoint write sets, so no write-write conflict and no
/// read-set validation) — both commit and the `x == y` invariant breaks.
// Allowed: docs/guide-docs/guide/02-durability.md §2 — `transactional()` defaults to SI; only `transactional('serializable')` adds commit-time read-set validation.
#[tokio::test]
async fn snapshot_write_skew_allowed() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("t"));
    let tbl = repo.get_table("t").await.unwrap();

    let rid_x = tbl.insert(&InnerValue::Str("x0".into())).await.unwrap();
    let rid_y = tbl.insert(&InnerValue::Str("x0".into())).await.unwrap();

    let (t1, _g1) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    let (t2, _g2) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();

    // Both txs read both rows (the would-be invariant's inputs).
    assert!(
        matches!(tbl.read_one_tx(rid_x, Some(&t1)).await.unwrap(), InnerValue::Str(ref s) if s == "x0")
    );
    assert!(
        matches!(tbl.read_one_tx(rid_y, Some(&t1)).await.unwrap(), InnerValue::Str(ref s) if s == "x0")
    );
    assert!(
        matches!(tbl.read_one_tx(rid_x, Some(&t2)).await.unwrap(), InnerValue::Str(ref s) if s == "x0")
    );
    assert!(
        matches!(tbl.read_one_tx(rid_y, Some(&t2)).await.unwrap(), InnerValue::Str(ref s) if s == "x0")
    );

    // T1 writes y (keeping x), commits.
    let mut t1 = t1;
    tbl.update_tx(rid_y, &InnerValue::Str("y1".into()), Some(&mut t1))
        .await
        .unwrap();
    let t1_out = bounded("T1 commit", repo.commit_tx(t1)).await.unwrap();

    // T2 writes x (keeping y) — disjoint key, so no write-write conflict.
    let mut t2 = t2;
    tbl.update_tx(rid_x, &InnerValue::Str("x1".into()), Some(&mut t2))
        .await
        .unwrap();
    let t2_out = bounded("T2 commit", repo.commit_tx(t2)).await.unwrap();

    assert!(
        t1_out.commit_version > t2_out.snapshot_version
            || t2_out.commit_version > t1_out.snapshot_version,
        "the two commits must be concurrent for this to be write skew"
    );

    // Write skew occurred: both txs committed, so the invariant (never
    // x1 AND y1 together) is violated in the committed state.
    assert!(matches!(tbl.get(rid_x).await.unwrap(), InnerValue::Str(ref s) if s == "x1"));
    assert!(matches!(tbl.get(rid_y).await.unwrap(), InnerValue::Str(ref s) if s == "y1"));
}

/// Snapshot cross-row read skew: T1 reads row A, a concurrent tx then
/// updates BOTH rows and commits, T1 reads row B — T1 must still see its
/// pinned snapshot value for B (no old-A/new-B mix).
#[tokio::test]
async fn snapshot_cross_row_read_skew_guaranteed() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("t"));
    let tbl = repo.get_table("t").await.unwrap();

    let rid_a = tbl.insert(&InnerValue::Str("a0".into())).await.unwrap();
    let rid_b = tbl.insert(&InnerValue::Str("b0".into())).await.unwrap();

    let (t1, _g1) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    assert!(
        matches!(tbl.read_one_tx(rid_a, Some(&t1)).await.unwrap(), InnerValue::Str(ref s) if s == "a0")
    );

    // Concurrent tx rewrites BOTH rows between T1's two reads.
    let (mut t2, _g2) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    tbl.update_tx(rid_a, &InnerValue::Str("a1".into()), Some(&mut t2))
        .await
        .unwrap();
    tbl.update_tx(rid_b, &InnerValue::Str("b1".into()), Some(&mut t2))
        .await
        .unwrap();
    let t2_out = bounded("T2 commit", repo.commit_tx(t2)).await.unwrap();
    assert!(t2_out.commit_version > t1.snapshot_version);

    // T1's second read resolves through its pinned snapshot: b0, not b1.
    assert!(
        matches!(tbl.read_one_tx(rid_b, Some(&t1)).await.unwrap(), InnerValue::Str(ref s) if s == "b0")
    );
}
