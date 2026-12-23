//! Task #2202 — stream-level tests for the shared backfill record scan
//! (`TableManager::backfill_record_stream`), the scan source every CREATE
//! INDEX family consumes.
//!
//! Branch selection is proven through the `#[cfg(test)]` seams, mirroring the
//! task-#2200 pattern (`chunked_tx_scan_tests`): the small-estimate serial
//! fallback makes zero `split_over` calls; the forced-parallel branch makes
//! ≥ 1 and must produce EXACTLY the serial output — same rows, same decoded
//! values, strictly ascending record-id order (the chunked merge's emission
//! contract; the first and last chunks of a split are unbounded, so coverage
//! is total).
//!
//! The in-flight-write test pins the observable #2202 window contract: a row
//! committed WHILE the backfill scan is being consumed (after the pin was
//! resolved) is absent from the in-build scan and present in a fresh scan
//! afterward — nothing lost, nothing duplicated (the barrier/dirty-set
//! accounting on top of the scan is the callers' existing mechanism).
//!
//! Global-seam note: `TEST_FORCE_PARALLEL_BACKFILL` and `TEST_SPLIT_OVER_CALLS`
//! are crate-global `#[cfg(test)]` state; every test that resets/reads them is
//! `#[serial_test::serial]`.

use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;

use futures::StreamExt;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_tx::{MvccStore, RepoTxGate};
use shamir_types::core::interner::InternerKey;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use crate::table_manager::accessors::chunked_snapshot_scan::TEST_SPLIT_OVER_CALLS;
use crate::table_manager::backfill_record_scan::TEST_FORCE_PARALLEL_BACKFILL;
use crate::table_manager::TableManager;

async fn make_mvcc_table() -> (TableManager, Arc<MvccStore>) {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let history: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let base = TableManager::create("t".into(), data, info).await.unwrap();
    let gate = Arc::new(RepoTxGate::fresh());
    let mvcc = Arc::new(MvccStore::new(history, Arc::clone(&gate)));
    (base.with_mvcc_store(Arc::clone(&mvcc)), mvcc)
}

// Fixture pattern from `chunked_tx_scan_tests`: after the writes each test
// calls `mvcc.drain_to_history()` — the parallel chunked gate requires an
// empty overlay, and the drain empties it deterministically.

async fn intern_field(tbl: &TableManager, field: &str) -> InternerKey {
    let interner = tbl.interner().get().await.unwrap();
    let key = interner.touch_ind(field).unwrap().into_key();
    tbl.interner().persist().await.unwrap();
    key
}

async fn insert_with_value(tbl: &TableManager, field: &str, value: &str) -> RecordId {
    let key = intern_field(tbl, field).await;
    let mut m = new_map();
    m.insert(key, InnerValue::Str(value.to_string()));
    tbl.insert(&InnerValue::Map(m)).await.unwrap()
}

type Row = (RecordId, InnerValue);

async fn collect_backfill(tbl: &TableManager) -> Vec<Row> {
    let stream = tbl.backfill_record_stream(2, None);
    futures::pin_mut!(stream);
    let mut out = Vec::new();
    while let Some(batch) = stream.next().await {
        for (id, cow) in batch.unwrap() {
            out.push((id, cow.into_inner().unwrap()));
        }
    }
    out
}

async fn collect_serial(tbl: &TableManager) -> Vec<Row> {
    let stream = tbl.list_stream(2);
    futures::pin_mut!(stream);
    let mut out = Vec::new();
    while let Some(batch) = stream.next().await {
        for (id, cow) in batch.unwrap() {
            out.push((id, cow.into_inner().unwrap()));
        }
    }
    out
}

fn payload(row: &Row) -> String {
    match &row.1 {
        InnerValue::Map(m) => match m.values().next() {
            Some(InnerValue::Str(s)) => s.clone(),
            other => format!("{other:?}"),
        },
        other => format!("{other:?}"),
    }
}

#[tokio::test]
#[serial_test::serial]
async fn small_estimate_backfill_stays_serial_with_zero_chunk_splits() {
    let (tbl, mvcc) = make_mvcc_table().await;
    let mut ids = Vec::new();
    for i in 0..5 {
        ids.push(insert_with_value(&tbl, "tag", &format!("v{i}")).await);
    }
    mvcc.drain_to_history().await.unwrap();
    TEST_SPLIT_OVER_CALLS.store(0, Relaxed);
    TEST_FORCE_PARALLEL_BACKFILL.store(false, Relaxed);
    let rows = collect_backfill(&tbl).await;
    assert_eq!(
        TEST_SPLIT_OVER_CALLS.load(Relaxed),
        0,
        "small estimate must stay on the serial path (no split_over)"
    );
    assert_eq!(rows.len(), 5);
    let got: std::collections::BTreeSet<RecordId> = rows.iter().map(|r| r.0).collect();
    let want: std::collections::BTreeSet<RecordId> = ids.into_iter().collect();
    assert_eq!(got, want);
}

#[tokio::test]
#[serial_test::serial]
async fn forced_parallel_backfill_is_identical_to_the_serial_scan() {
    let (tbl, mvcc) = make_mvcc_table().await;
    for i in 0..6 {
        insert_with_value(&tbl, "tag", &format!("row{i}")).await;
    }
    mvcc.drain_to_history().await.unwrap();
    TEST_FORCE_PARALLEL_BACKFILL.store(true, Relaxed);
    TEST_SPLIT_OVER_CALLS.store(0, Relaxed);
    let parallel_rows = collect_backfill(&tbl).await;
    assert!(
        TEST_SPLIT_OVER_CALLS.load(Relaxed) >= 1,
        "forced parallel branch must route through ChunkedSnapshotScan::split_over"
    );
    TEST_FORCE_PARALLEL_BACKFILL.store(false, Relaxed);
    let serial_rows = collect_serial(&tbl).await;
    assert_eq!(parallel_rows.len(), serial_rows.len(), "same row count");
    let ids_match = parallel_rows
        .iter()
        .zip(serial_rows.iter())
        .all(|(p, s)| p.0 == s.0);
    assert!(ids_match, "same rows in the same (ascending) order");
    let payloads_match = parallel_rows
        .iter()
        .zip(serial_rows.iter())
        .all(|(p, s)| payload(p) == payload(s));
    assert!(payloads_match, "same decoded values");
}

#[tokio::test]
#[serial_test::serial]
async fn forced_parallel_backfill_covers_empty_and_single_row_spaces() {
    let (empty, mvcc_empty) = make_mvcc_table().await;
    mvcc_empty.drain_to_history().await.unwrap();
    TEST_FORCE_PARALLEL_BACKFILL.store(true, Relaxed);
    let rows = collect_backfill(&empty).await;
    assert!(rows.is_empty(), "empty space must stream no rows");
    let (one, mvcc_one) = make_mvcc_table().await;
    let id = insert_with_value(&one, "tag", "only").await;
    mvcc_one.drain_to_history().await.unwrap();
    let rows = collect_backfill(&one).await;
    TEST_FORCE_PARALLEL_BACKFILL.store(false, Relaxed);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0, id);
}

#[tokio::test]
#[serial_test::serial]
async fn in_flight_write_during_parallel_build_is_excluded_then_visible_after() {
    let (tbl, mvcc) = make_mvcc_table().await;
    for i in 0..6 {
        insert_with_value(&tbl, "tag", &format!("pre{i}")).await;
    }
    mvcc.drain_to_history().await.unwrap();
    TEST_FORCE_PARALLEL_BACKFILL.store(true, Relaxed);
    TEST_SPLIT_OVER_CALLS.store(0, Relaxed);
    let mut stream = tbl.backfill_record_stream(2, None);
    // Pull the first batch, THEN commit the in-flight write: the pin was
    // already resolved, so the write must land after the scan's cut.
    let first = stream.next().await.unwrap().unwrap();
    assert!(!first.is_empty());
    let late = insert_with_value(&tbl, "tag", "late").await;
    mvcc.drain_to_history().await.unwrap();
    let mut seen = 0usize;
    let mut late_seen = false;
    while let Some(batch) = stream.next().await {
        for (id, _cow) in batch.unwrap() {
            seen += 1;
            late_seen |= id == late;
        }
    }
    drop(stream);
    TEST_FORCE_PARALLEL_BACKFILL.store(false, Relaxed);
    assert!(
        TEST_SPLIT_OVER_CALLS.load(Relaxed) >= 1,
        "the build must be running the parallel chunked branch (multi-chunk)"
    );
    assert!(
        !late_seen,
        "in-flight write must not appear in the build scan"
    );
    assert_eq!(seen + first.len(), 6, "exactly the pre-pin rows, once each");
    // Fresh scan (serial, post-build shape): the write is now visible —
    // nothing was lost.
    let after = collect_serial(&tbl).await;
    assert_eq!(after.len(), 7);
    assert!(after.iter().any(|r| r.0 == late));
}

#[tokio::test]
#[serial_test::serial]
async fn non_mvcc_table_backfill_uses_the_plain_table_stream() {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let tbl = TableManager::create("plain".into(), data, info)
        .await
        .unwrap();
    let id = insert_with_value(&tbl, "tag", "v0").await;
    TEST_FORCE_PARALLEL_BACKFILL.store(false, Relaxed);
    TEST_SPLIT_OVER_CALLS.store(0, Relaxed);
    let rows = collect_backfill(&tbl).await;
    assert_eq!(TEST_SPLIT_OVER_CALLS.load(Relaxed), 0);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0, id);
}
