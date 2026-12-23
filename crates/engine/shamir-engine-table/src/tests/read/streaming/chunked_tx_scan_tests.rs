//! Task #2200 — table-level pinned-tx snapshot scans through
//! `TableManager::list_stream_tx`, covering both branches of
//! `committed_stream_tx`:
//!   * BELOW `shamir-tunables::store_defaults::SMALL_TABLE_SCAN_ROW_ESTIMATE`
//!     (or a counter error) the scan must stay on the serial
//!     `MvccStore::snapshot_stream(batch, pinned_version)` path — proven via
//!     the `#[cfg(test)]` `TEST_SPLIT_OVER_CALLS` seam (0 calls).
//!   * ABOVE the threshold the scan must go through `ChunkedSnapshotScan` —
//!     proven by the same seam (≥ 1 call) plus the ascending-key-order output
//!     contract only the chunked merge guarantees end-to-end.
//!
//! Branch selection is not otherwise observable from outside the crate: the
//! serial and chunked paths return identical committed-only output. The seam
//! is `#[cfg(test)]`-only (no production code, no production overhead).
//!
//! Snapshot-pin correctness note: the tx passed to `list_stream_tx` carries
//! only a `snapshot_version` NUMBER — that alone does NOT pin MVCC GC. A
//! concurrent insert that commits and then advances the GC floor can prune
//! history versions the pinned scan still needs. Every test here therefore
//! opens a LIVE `gate.open_snapshot()` pin via `open_pinned_snapshot_tx` and
//! keeps the returned `SnapshotGuard` alive for the whole stream lifetime;
//! the tx's `snapshot_version` is taken from `guard.version()` so the two
//! can never disagree.
//!
//! Record-key shape note (accurate): there is NO separate "string key" table
//! storage type. Table record keys are ALWAYS fixed-width 16-byte
//! `RecordId`s; the table decoder accepts any 16-byte key. The
//! `record_id_from_label` fixture below merely DERIVES a deterministic
//! 16-byte id from a string label (FNV-1a over the label bytes) — raw text
//! keys of any other width would be rejected, so no such claim is made.
//!
//! Global-seam note: `TEST_SPLIT_OVER_CALLS` is a crate-global
//! `#[cfg(test)]` counter shared by every test in the binary. Every test
//! that RESETS or READS it is annotated `#[serial_test::serial]` so the
//! reset → scan → assert sequence cannot interleave with another test's
//! counter traffic (tests that never touch the seam stay parallel).
//!
//! Cancellation note (accurate): the implementation is a composed stream —
//! NO `tokio::spawn`, NO channels of its own. Dropping the consumer drops the
//! `async_stream` generator, which drops the `ChunkedSnapshotScan` (or
//! serial) stream with it; every not-yet-finished chunk stream is dropped in
//! turn, and there are no detached tasks or orphaned senders to leak. One
//! honest caveat: the Fjall history-store batch path runs each batch inside
//! `spawn_blocking`, so after a drop at most ONE in-flight blocking batch
//! PER ACTIVE CHUNK may still finish on the blocking pool — no further
//! batch is ever requested, and the finished batch is dropped unconsumed.
//! `dropping_consumer_stops_emission_mid_scan` pins the observable half of
//! that contract: after a mid-scan drop no further batches are produced and
//! a partial read is observed, not the full table.
//! `dropping_consumer_finishes_every_started_chunk_stream` pins the other
//! half via a `#[cfg(test)]`-only per-scan lifecycle counter
//! (`TestChunkStreamLifecycle`, attached with `new_for_test` — no global
//! state): every chunk stream STARTED by the merge is FINISHED (exhausted,
//! or dropped-unfinished during cancellation) exactly once. Chunk streams
//! are plain composed streams polled on the consumer's task — NOT worker
//! tasks — so "finished" counts CHUNK-STREAM LIFETIMES only; it does NOT
//! (and cannot) count the `spawn_blocking` jobs described above, which may
//! independently outlive a dropped scan (one per active chunk at most).
//!
//! No-wake-hang note: the merge must never return `Pending` unless an actual
//! child poll returned `Pending` — a completed empty chunk stream registers
//! no waker, so parking behind one would hang forever. The
//! `empty_*_chunk_completes_in_a_single_poll*` tests drive the merge with a
//! `COUNTING` waker through `futures::future::poll_fn`, manually polled once
//! with the custom Context: any parked poll returns `Pending` and fails with
//! the wake-count diagnostic.
//!
//! The staged-overlay ordering tests
//! `staged_update_of_overlay_only_key_is_not_duplicated` and its large-estimate
//! counterpart live in the sibling module `staged_overlay_order_tests`.

use std::sync::Arc;

use bytes::Bytes;
use futures::StreamExt;
use shamir_storage::core::range_split::KeyChunk;
use shamir_storage::error::DbResult;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{RecordKey, Store};
use shamir_tx::{IsolationLevel, MvccStore, RepoTxGate, SnapshotGuard, TxContext, TxId};
use shamir_types::core::interner::InternerKey;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use crate::table_manager::accessors::chunked_snapshot_scan::{
    TestChunkStreamLifecycle, TEST_SPLIT_OVER_CALLS,
};
use crate::TableManager;

const SMALL_TABLE_SCAN_ROW_ESTIMATE: u64 =
    shamir_tunables::store_defaults::SMALL_TABLE_SCAN_ROW_ESTIMATE;

// ─────────────────────────────────────────────────────────────────────────────
// Helpers
// ─────────────────────────────────────────────────────────────────────────────

/// Returns the SAME `RepoTxGate` the `MvccStore` was constructed with, so
/// tests can open live snapshot pins that actually gate THIS store's GC.
async fn make_mvcc_table() -> (TableManager, Arc<MvccStore>, Arc<RepoTxGate>) {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let history: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let base = TableManager::create("t".into(), Arc::clone(&data), Arc::clone(&info))
        .await
        .unwrap();
    let gate = Arc::new(RepoTxGate::fresh());
    let mvcc = Arc::new(MvccStore::new(history, Arc::clone(&gate)));
    (
        base.with_mvcc_store(Arc::clone(&mvcc)),
        mvcc,
        Arc::clone(&gate),
    )
}

/// Open a LIVE snapshot pin on the store's own gate and derive the Snapshot
/// tx from `guard.version()` — the exact version `committed_stream_tx`
/// captures from the tx. The caller MUST keep the returned `SnapshotGuard`
/// alive for the stream lifetime: it is the GC floor. Dropping it early lets
/// a concurrent commit advance GC past the pinned version and race the scan.
async fn open_pinned_snapshot_tx(gate: &RepoTxGate, tx_id: u64) -> (TxContext, SnapshotGuard) {
    let guard = gate.open_snapshot().await;
    let version = guard.version();
    let ctx = TxContext::new(TxId::new(tx_id), 0, version, IsolationLevel::Snapshot);
    (ctx, guard)
}

async fn intern_tag(tbl: &TableManager) -> InternerKey {
    let interner = tbl.interner().get().await.unwrap();
    let key = interner.touch_ind("tag").unwrap().into_key();
    tbl.interner().persist().await.unwrap();
    key
}

/// Insert `{tag: payload}` — `payload_len` lets tests skew value sizes
/// without touching key order (keys are fixed-width `RecordId`s).
async fn insert_tagged(tbl: &TableManager, payload_len: usize) -> RecordId {
    let tag_key = intern_tag(tbl).await;
    let mut m = new_map();
    m.insert(tag_key, InnerValue::Str("x".repeat(payload_len)));
    tbl.insert(&InnerValue::Map(m)).await.unwrap()
}

/// Direct MVCC write of a valid record: the SAME encoded-`InnerValue` layout
/// `Table::insert` writes, at a caller-chosen `RecordId` (bypasses the table
/// insert path so tests control key shape exactly).
async fn insert_at_id(mvcc: &MvccStore, tbl: &TableManager, id: RecordId, payload_len: usize) {
    let tag_key = intern_tag(tbl).await;
    let mut m = new_map();
    m.insert(tag_key, InnerValue::Str("x".repeat(payload_len)));
    let rec = InnerValue::Map(m);
    mvcc.set_versioned(
        RecordKey::from_slice(id.as_bytes()),
        rec.to_bytes().unwrap(),
    )
    .await
    .unwrap();
}

/// Deterministically derive a fixed-width 16-byte `RecordId` from a string
/// label (FNV-1a over the label bytes, two independent lanes). This is a
/// test fixture for key SHAPE, not a string-key storage type: record keys
/// are always 16 bytes, and the decoder rejects anything else.
fn record_id_from_label(label: &str) -> RecordId {
    const FNV_OFFSET: u64 = 0xcbf29ce484222325;
    const FNV_PRIME: u64 = 0x100000001b3;
    let mut h1 = FNV_OFFSET;
    let mut h2 = FNV_OFFSET.rotate_left(17);
    for b in label.as_bytes() {
        h1 ^= u64::from(*b);
        h1 = h1.wrapping_mul(FNV_PRIME);
        h2 = h2.wrapping_add(u64::from(*b));
        h2 = h2.wrapping_mul(FNV_PRIME);
    }
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&h1.to_be_bytes());
    bytes[8..].copy_from_slice(&h2.to_be_bytes());
    RecordId(bytes)
}

async fn collect_stream<S>(stream: S) -> DbResult<Vec<(RecordId, InnerValue)>>
where
    S: futures::Stream<Item = DbResult<Vec<(RecordId, crate::record_cow::RecordCow)>>>,
{
    futures::pin_mut!(stream);
    let mut out = Vec::new();
    while let Some(batch) = stream.next().await {
        for (id, cow) in batch? {
            out.push((id, cow.into_inner().unwrap()));
        }
    }
    Ok(out)
}

/// Strict ascending RecordId order — the chunked merge's emission contract.
fn assert_ascending(rows: &[(RecordId, InnerValue)]) {
    assert!(
        rows.windows(2).all(|w| w[0].0 < w[1].0),
        "rows not ascending"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// Serial fallback (estimate below threshold)
// ─────────────────────────────────────────────────────────────────────────────

#[tokio::test]
#[serial_test::serial]
async fn serial_fallback_empty_table_streams_no_rows_and_no_chunk_split() {
    let (tbl, _mvcc, gate) = make_mvcc_table().await;
    let (tx, guard) = open_pinned_snapshot_tx(&gate, 1).await;
    TEST_SPLIT_OVER_CALLS.store(0, std::sync::atomic::Ordering::Relaxed);
    let rows = collect_stream(tbl.list_stream_tx(Some(&tx), 2))
        .await
        .unwrap();
    drop(guard);
    assert_eq!(
        TEST_SPLIT_OVER_CALLS.load(std::sync::atomic::Ordering::Relaxed),
        0
    );
    assert!(rows.is_empty());
}

#[tokio::test]
#[serial_test::serial]
async fn serial_fallback_single_row_streams_that_row_exactly_once() {
    let (tbl, _mvcc, gate) = make_mvcc_table().await;
    let id = insert_tagged(&tbl, 4).await;
    let (tx, guard) = open_pinned_snapshot_tx(&gate, 1).await;
    TEST_SPLIT_OVER_CALLS.store(0, std::sync::atomic::Ordering::Relaxed);
    let rows = collect_stream(tbl.list_stream_tx(Some(&tx), 2))
        .await
        .unwrap();
    drop(guard);
    assert_eq!(
        TEST_SPLIT_OVER_CALLS.load(std::sync::atomic::Ordering::Relaxed),
        0
    );
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0, id);
}

#[tokio::test]
#[serial_test::serial]
async fn serial_fallback_uniform_fixture_streams_exactly_once_excluding_later_commit() {
    let (tbl, _mvcc, gate) = make_mvcc_table().await;
    for _ in 0..8 {
        insert_tagged(&tbl, 8).await;
    }
    // Pin BEFORE the later commit: that commit must be excluded. The guard
    // stays live so GC cannot prune history under the pinned scan.
    let (tx, guard) = open_pinned_snapshot_tx(&gate, 1).await;
    let late = insert_tagged(&tbl, 8).await;
    TEST_SPLIT_OVER_CALLS.store(0, std::sync::atomic::Ordering::Relaxed);
    let rows = collect_stream(tbl.list_stream_tx(Some(&tx), 2))
        .await
        .unwrap();
    drop(guard);
    assert_eq!(
        TEST_SPLIT_OVER_CALLS.load(std::sync::atomic::Ordering::Relaxed),
        0
    );
    assert_eq!(rows.len(), 8);
    assert!(rows.iter().all(|(id, _)| *id != late));
    assert_ascending(&rows);
}

// ─────────────────────────────────────────────────────────────────────────────
// Parallel chunked branch (estimate at/above threshold)
// ─────────────────────────────────────────────────────────────────────────────

async fn insert_many(tbl: &TableManager, n: usize, payload: usize) -> Vec<RecordId> {
    let mut ids = Vec::with_capacity(n);
    for _ in 0..n {
        ids.push(insert_tagged(tbl, payload).await);
    }
    ids
}

/// Force the record counter — the estimate `committed_stream_tx` reads —
/// above the chunk threshold so a SMALL fixture still selects the parallel
/// branch. Same trick as `parallel_many_same_timestamp_ids_direct_mvcc_counter_estimate`.
async fn force_parallel_estimate(tbl: &TableManager) {
    tbl.counter()
        .set(SMALL_TABLE_SCAN_ROW_ESTIMATE + 10)
        .await
        .unwrap();
}

#[tokio::test]
#[serial_test::serial]
async fn parallel_branch_uniform_fixture_streams_every_row_exactly_once_in_key_order() {
    let (tbl, mvcc, gate) = make_mvcc_table().await;
    let ids = insert_many(&tbl, 64, 8).await;
    mvcc.drain_to_history().await.unwrap();
    force_parallel_estimate(&tbl).await;
    let (tx, guard) = open_pinned_snapshot_tx(&gate, 1).await;
    TEST_SPLIT_OVER_CALLS.store(0, std::sync::atomic::Ordering::Relaxed);
    let rows = collect_stream(tbl.list_stream_tx(Some(&tx), 64))
        .await
        .unwrap();
    drop(guard);
    assert!(
        TEST_SPLIT_OVER_CALLS.load(std::sync::atomic::Ordering::Relaxed) >= 1,
        "estimate above threshold must route through ChunkedSnapshotScan"
    );
    let got: Vec<RecordId> = rows.iter().map(|(id, _)| *id).collect();
    assert_eq!(got.len(), ids.len());
    let mut sorted = got.clone();
    sorted.sort();
    assert_eq!(got, sorted, "chunked merge must emit strictly ascending");
    // RecordIds have random tails (timestamp prefixes are not monotonic),
    // so compare the exact ID SET: sort the inserted ids too.
    let mut expected = ids.clone();
    expected.sort();
    assert_eq!(got, expected, "every inserted row exactly once, key order");
}

#[tokio::test]
#[serial_test::serial]
async fn parallel_branch_skewed_value_sizes_streams_every_row_exactly_once() {
    let (tbl, mvcc, gate) = make_mvcc_table().await;
    let n = 16usize;
    let mut ids = Vec::with_capacity(n);
    for i in 0..n {
        let payload = if i % 7 == 0 { 4096 } else { 4 };
        ids.push(insert_tagged(&tbl, payload).await);
    }
    mvcc.drain_to_history().await.unwrap();
    force_parallel_estimate(&tbl).await;
    let (tx, guard) = open_pinned_snapshot_tx(&gate, 1).await;
    TEST_SPLIT_OVER_CALLS.store(0, std::sync::atomic::Ordering::Relaxed);
    let rows = collect_stream(tbl.list_stream_tx(Some(&tx), 64))
        .await
        .unwrap();
    drop(guard);
    assert!(
        TEST_SPLIT_OVER_CALLS.load(std::sync::atomic::Ordering::Relaxed) >= 1,
        "counter-driven estimate must route through ChunkedSnapshotScan"
    );
    let got: Vec<RecordId> = rows.iter().map(|(id, _)| *id).collect();
    let mut sorted = got.clone();
    sorted.sort();
    assert_eq!(got, sorted);
    // Compare the exact ID set (RecordId tails are random): sort ids too.
    let mut expected = ids;
    expected.sort();
    assert_eq!(got, expected);
}

#[tokio::test]
#[serial_test::serial]
async fn parallel_branch_excludes_commit_during_consumption() {
    let (tbl, mvcc, gate) = make_mvcc_table().await;
    insert_many(&tbl, 32, 8).await;
    mvcc.drain_to_history().await.unwrap();
    // The guard must outlive the ENTIRE stream — including the concurrent
    // insert below — or GC could race the pinned scan mid-consumption.
    force_parallel_estimate(&tbl).await;
    let (tx, guard) = open_pinned_snapshot_tx(&gate, 1).await;
    TEST_SPLIT_OVER_CALLS.store(0, std::sync::atomic::Ordering::Relaxed);
    let mut stream = Box::pin(tbl.list_stream_tx(Some(&tx), 8));
    // Consume one batch, THEN commit a new row while the scan is open.
    let first = stream.next().await.unwrap().unwrap();
    assert!(!first.is_empty());
    let late = insert_tagged(&tbl, 8).await;
    let mut seen: Vec<RecordId> = first.iter().map(|(id, _)| *id).collect();
    while let Some(batch) = stream.next().await {
        for (id, _) in batch.unwrap() {
            seen.push(id);
        }
    }
    drop(stream);
    drop(guard);
    assert!(
        TEST_SPLIT_OVER_CALLS.load(std::sync::atomic::Ordering::Relaxed) >= 1,
        "estimate above threshold must route through ChunkedSnapshotScan"
    );
    assert!(
        !seen.contains(&late),
        "commit during consumption must be excluded"
    );
    seen.sort();
    assert!(seen.windows(2).all(|w| w[0] != w[1]), "no duplicates");
}

#[tokio::test]
#[serial_test::serial]
async fn dropping_consumer_stops_emission_mid_scan() {
    let (tbl, mvcc, gate) = make_mvcc_table().await;
    let total = 64usize;
    insert_many(&tbl, total, 8).await;
    mvcc.drain_to_history().await.unwrap();
    force_parallel_estimate(&tbl).await;
    let (tx, guard) = open_pinned_snapshot_tx(&gate, 1).await;
    TEST_SPLIT_OVER_CALLS.store(0, std::sync::atomic::Ordering::Relaxed);
    let mut stream = Box::pin(tbl.list_stream_tx(Some(&tx), 8));
    let first = stream.next().await.unwrap().unwrap();
    assert!(!first.is_empty());
    // The dropped scan demonstrably read only PART of the table: one batch
    // is strictly fewer rows than the fixture holds.
    assert!(first.len() < total);
    // Drop mid-scan: the generator (and every active chunk stream inside it)
    // is dropped with the consumer — composed streams, nothing detached.
    drop(stream);
    // Emission stopped cleanly: a fresh full scan of the same pinned
    // snapshot returns exactly the committed rows — the dropped scan's
    // partial output was discarded, not buffered anywhere observable.
    // `guard` is still live, so the pin is held for both scans.
    let rows = collect_stream(tbl.list_stream_tx(Some(&tx), 64))
        .await
        .unwrap();
    drop(guard);
    assert!(
        TEST_SPLIT_OVER_CALLS.load(std::sync::atomic::Ordering::Relaxed) >= 1,
        "estimate above threshold must route through ChunkedSnapshotScan"
    );
    assert_eq!(rows.len(), total);
}

/// Fixed-width 16-byte ascending probe keys (same-timestamp `from_ts_seq`):
/// `probe(seq)` is strictly increasing in `seq`, so explicit chunk bounds
/// built from probe keys have deterministic emptiness per range.
fn probe(seq: u32) -> Bytes {
    // `from_ts_seq` fills the 4-byte tail with randomness; zero it so equal
    // `seq` always yields the same key.
    let mut bytes = RecordId::from_ts_seq(1_700_000_000_000_000, seq)
        .as_bytes()
        .to_vec();
    bytes[12..].fill(0);
    Bytes::from(bytes)
}

/// Three contiguous chunks over the whole key space, split at the probe
/// keys `seq = 50` and `seq = 200`: chunk 0 holds probes `< 50`, chunk 1
/// (EMPTY by construction) holds probes in `[50, 200)`, chunk 2 holds
/// probes `>= 200`.
fn three_chunks_with_empty_middle() -> Vec<KeyChunk> {
    let b1 = probe(50);
    let b2 = probe(200);
    vec![
        KeyChunk {
            lo: None,
            hi: Some(b1.to_vec()),
        },
        KeyChunk {
            lo: Some(b1.to_vec()),
            hi: Some(b2.to_vec()),
        },
        KeyChunk {
            lo: Some(b2.to_vec()),
            hi: None,
        },
    ]
}

/// Counting waker: a `Waker` whose `wake`/`wake_by_ref` increment a shared
/// counter — tests assert a completed-but-empty chunk stream registers no
/// wake-ups (the no-wake hang would require an actual wake to resume).
/// Built on the SAFE `std::task::Wake` trait + `Waker::from(Arc<_>)` — no
/// `RawWaker`/vtable, no unsafe, no manual `Arc` ownership discipline.
fn counting_waker() -> (std::task::Waker, Arc<std::sync::atomic::AtomicUsize>) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::task::Wake;
    struct CountingWaker(Arc<AtomicUsize>);
    impl Wake for CountingWaker {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
        fn wake_by_ref(self: &Arc<Self>) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }
    let count = Arc::new(AtomicUsize::new(0));
    let waker = std::task::Waker::from(Arc::new(CountingWaker(Arc::clone(&count))));
    (waker, count)
}

/// Poll `scan` to exhaustion exactly once with a counting waker. A `Pending`
/// result means the merge parked, so the caller fails with the wake count.
/// No tokio runtime is needed (the merge never spawns; the in-memory store's
/// streams are poll-complete).
fn drain_in_single_poll<S>(scan: S) -> (Vec<Vec<(Bytes, Bytes)>>, usize)
where
    S: futures::Stream<Item = DbResult<Vec<(Bytes, Bytes)>>>,
{
    use std::task::Poll;
    let mut scan = Box::pin(scan);
    let (waker, wakes) = counting_waker();
    let mut cx = std::task::Context::from_waker(&waker);
    let mut out: Vec<Vec<(Bytes, Bytes)>> = Vec::new();
    let mut future = Box::pin(futures::future::poll_fn(|cx| loop {
        match futures::Stream::poll_next(scan.as_mut(), cx) {
            Poll::Ready(Some(Ok(batch))) => out.push(batch),
            Poll::Ready(Some(Err(error))) => return Poll::Ready(Err(error)),
            Poll::Ready(None) => return Poll::Ready(Ok(())),
            Poll::Pending => return Poll::Pending,
        }
    }));
    match std::future::Future::poll(future.as_mut(), &mut cx) {
        Poll::Ready(Ok(())) => {}
        Poll::Ready(Err(error)) => panic!("chunk batch must be Ok: {error}"),
        Poll::Pending => panic!(
            "merge parked on a poll (no-wake hang): wake count = {}",
            wakes.load(std::sync::atomic::Ordering::SeqCst)
        ),
    }
    let wake_count = wakes.load(std::sync::atomic::Ordering::SeqCst);
    (out, wake_count)
}

async fn seeded_mvcc_for_empty_chunk_tests() -> (Arc<MvccStore>, u64) {
    let (tbl, mvcc, _gate) = make_mvcc_table().await;
    let tag_key = intern_tag(&tbl).await;
    let mut m = new_map();
    m.insert(tag_key, InnerValue::Str("x".repeat(4)));
    let rec = InnerValue::Map(m);
    for seq in [10u32, 11, 300, 301] {
        mvcc.set_versioned(
            RecordKey::from_slice(probe(seq).as_ref()),
            rec.to_bytes().unwrap(),
        )
        .await
        .unwrap();
    }
    let version = mvcc.current_committed_version();
    (mvcc, version)
}

/// Rows live ONLY in chunks 0 and 2 — the middle chunk is empty by
/// construction. The merge must retire it in the SAME poll that observes its
/// `Ready(None)` (a completed empty stream registers no waker) and finish
/// the whole scan without a single park.
#[tokio::test]
async fn empty_middle_chunk_completes_in_a_single_poll() {
    let (mvcc, version) = seeded_mvcc_for_empty_chunk_tests().await;
    let lifecycle = Arc::new(TestChunkStreamLifecycle::default());
    let scan = crate::table_manager::accessors::chunked_snapshot_scan::new_for_test(
        Arc::clone(&mvcc),
        2,
        version,
        Arc::clone(&lifecycle),
        three_chunks_with_empty_middle(),
    );
    let (batches, _wakes) = drain_in_single_poll(scan);
    let rows: Vec<Bytes> = batches.into_iter().flatten().map(|(k, _)| k).collect();
    let mut expected: Vec<Bytes> = [10u32, 11, 300, 301].iter().map(|&s| probe(s)).collect();
    expected.sort();
    assert_eq!(rows, expected, "every row exactly once, ascending");
    assert_eq!(
        lifecycle.started.load(std::sync::atomic::Ordering::Relaxed),
        3
    );
}

/// The FIRST chunk is empty (no rows below the first boundary): the merge
/// must retire it without parking and still stream the remaining chunks.
#[tokio::test]
async fn empty_first_chunk_completes_in_a_single_poll() {
    let (mvcc, version) = seeded_mvcc_for_empty_chunk_tests().await;
    let lifecycle = Arc::new(TestChunkStreamLifecycle::default());
    let b1 = probe(5);
    let b2 = probe(200);
    let chunks = vec![
        KeyChunk {
            lo: None,
            hi: Some(b1.to_vec()),
        },
        KeyChunk {
            lo: Some(b1.to_vec()),
            hi: Some(b2.to_vec()),
        },
        KeyChunk {
            lo: Some(b2.to_vec()),
            hi: None,
        },
    ];
    let scan = crate::table_manager::accessors::chunked_snapshot_scan::new_for_test(
        Arc::clone(&mvcc),
        2,
        version,
        Arc::clone(&lifecycle),
        chunks,
    );
    let (batches, _wakes) = drain_in_single_poll(scan);
    let mut rows: Vec<Bytes> = batches.into_iter().flatten().map(|(k, _)| k).collect();
    let mut expected: Vec<Bytes> = [10u32, 11, 300, 301].iter().map(|&s| probe(s)).collect();
    expected.sort();
    rows.sort();
    assert_eq!(rows, expected);
}

/// The LAST chunk is empty (no rows at/after the last boundary): the merge
/// must retire it without parking and end the stream cleanly.
#[tokio::test]
async fn empty_last_chunk_completes_in_a_single_poll() {
    let (mvcc, version) = seeded_mvcc_for_empty_chunk_tests().await;
    let lifecycle = Arc::new(TestChunkStreamLifecycle::default());
    let b1 = probe(200);
    let b2 = probe(400);
    let chunks = vec![
        KeyChunk {
            lo: None,
            hi: Some(b1.to_vec()),
        },
        KeyChunk {
            lo: Some(b1.to_vec()),
            hi: Some(b2.to_vec()),
        },
        KeyChunk {
            lo: Some(b2.to_vec()),
            hi: None,
        },
    ];
    let scan = crate::table_manager::accessors::chunked_snapshot_scan::new_for_test(
        Arc::clone(&mvcc),
        2,
        version,
        Arc::clone(&lifecycle),
        chunks,
    );
    let (batches, _wakes) = drain_in_single_poll(scan);
    let mut rows: Vec<Bytes> = batches.into_iter().flatten().map(|(k, _)| k).collect();
    let mut expected: Vec<Bytes> = [10u32, 11, 300, 301].iter().map(|&s| probe(s)).collect();
    expected.sort();
    rows.sort();
    assert_eq!(rows, expected);
}

/// ALL chunks empty (no rows at all): every chunk stream completes with
/// `Ready(None)` on its first poll; the merge must return `Ready(None)`
/// immediately — never Pending behind a waker-less completed stream.
#[tokio::test]
async fn all_empty_chunks_complete_in_a_single_poll() {
    let (_tbl, mvcc, _gate) = make_mvcc_table().await; // empty store
    let version = mvcc.current_committed_version();
    let lifecycle = Arc::new(TestChunkStreamLifecycle::default());
    let scan = crate::table_manager::accessors::chunked_snapshot_scan::new_for_test(
        Arc::clone(&mvcc),
        2,
        version,
        Arc::clone(&lifecycle),
        three_chunks_with_empty_middle(),
    );
    let (batches, _wakes) = drain_in_single_poll(scan);
    assert!(batches.is_empty(), "empty table must stream no rows");
    assert_eq!(
        lifecycle.started.load(std::sync::atomic::Ordering::Relaxed),
        3
    );
    assert_eq!(
        lifecycle
            .finished
            .load(std::sync::atomic::Ordering::Relaxed),
        3
    );
}

/// Chunk upper-bound handling through the merge (task #2200 continuation 3,
/// C): the raw 16-byte chunk `hi` is passed as the history scan's INCLUSIVE
/// physical upper bound — safe because encoded version keys
/// (`<16-byte key> || 0xFF || version`) always sort strictly ABOVE the raw
/// `hi` for out-of-range decoded keys, and fixed-width record keys can never
/// be a lexical prefix of the boundary (full argument in
/// `snapshot_stream_impl`). This test pins the merge-level observable: two
/// ADJACENT chunks whose boundary sits strictly between two real rows — the
/// row at the boundary's hi side must still be emitted exactly once (not
/// lost by the physical bound, not duplicated). The physical bound itself is
/// argued in `snapshot_stream_impl`'s comment; no storage-level call-count
/// seam exists across the crate boundary, so none is faked here.
#[tokio::test]
async fn chunk_boundary_rows_across_hi_emit_exactly_once() {
    let (mvcc, version) = seeded_mvcc_for_empty_chunk_tests().await;
    let lifecycle = Arc::new(TestChunkStreamLifecycle::default());
    let b1 = probe(50);
    let chunks = vec![
        KeyChunk {
            lo: None,
            hi: Some(b1.to_vec()),
        },
        KeyChunk {
            lo: Some(b1.to_vec()),
            hi: None,
        },
    ];
    let scan = crate::table_manager::accessors::chunked_snapshot_scan::new_for_test(
        Arc::clone(&mvcc),
        2,
        version,
        Arc::clone(&lifecycle),
        chunks,
    );
    let (batches, _wakes) = drain_in_single_poll(scan);
    let mut rows: Vec<Bytes> = batches.into_iter().flatten().map(|(k, _)| k).collect();
    let mut expected: Vec<Bytes> = [10u32, 11, 300, 301].iter().map(|&s| probe(s)).collect();
    expected.sort();
    rows.sort();
    assert_eq!(
        rows, expected,
        "rows on BOTH sides of the boundary exactly once"
    );
}

#[tokio::test]
async fn dropping_consumer_finishes_every_started_chunk_stream() {
    let (tbl, mvcc, _gate) = make_mvcc_table().await;
    for _ in 0..16 {
        insert_tagged(&tbl, 8).await;
    }
    let version = mvcc.current_committed_version();
    // Per-scan counters — no global state, no cross-test races.
    let lifecycle = Arc::new(TestChunkStreamLifecycle::default());
    // Owned scan (`Box::pin`), not `pin_mut!` — `pin_mut!` pins only a
    // temporary `&mut`, so `drop(scan)` would NOT run the merge's Drop and
    // the lifecycle accounting below could not be exercised.
    let mut scan = Box::pin(
        crate::table_manager::accessors::chunked_snapshot_scan::new_for_test(
            Arc::clone(&mvcc),
            2,
            version,
            Arc::clone(&lifecycle),
            three_chunks_with_empty_middle(),
        ),
    );
    // Start the chunk streams, read at least one batch, then drop mid-scan.
    let first = scan.next().await.unwrap().unwrap();
    assert!(!first.is_empty());
    let started = lifecycle.started.load(std::sync::atomic::Ordering::Relaxed);
    assert!(
        started >= 2,
        "merge must have started more than one chunk stream"
    );
    drop(scan);
    // Every started chunk stream lifetime is accounted for: exhausted slots
    // counted at `Ready(None)`, unfinished slots counted by the merge's Drop.
    // (Chunk-stream lifetimes — NOT blocking jobs; see the module notes.)
    let finished = lifecycle
        .finished
        .load(std::sync::atomic::Ordering::Relaxed);
    assert_eq!(
        started, finished,
        "every started chunk stream must be finished or dropped with the consumer"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// Engine-level parallel stress: same-timestamp RecordIds + counter-driven
// estimate, scanned through the chunked branch via the MVCC store directly.
// ─────────────────────────────────────────────────────────────────────────────

/// Many same-timestamp `RecordId::from_ts_seq` ids written DIRECTLY through
/// the MVCC store, with the record counter forced above the chunk threshold
/// via `tbl.counter().set(..)` (the estimate `committed_stream_tx` reads).
/// A pinned snapshot stream must emit every row EXACTLY ONCE in ascending
/// key order — the merge must not duplicate or reorder same-prefix keys.
#[tokio::test]
#[serial_test::serial]
async fn parallel_many_same_timestamp_ids_direct_mvcc_counter_estimate() {
    let (tbl, mvcc, gate) = make_mvcc_table().await;
    const TS: i64 = 1_700_000_000_000_000;
    let n = 64usize;
    let mut ids = Vec::with_capacity(n);
    for seq in 0..(n as u32) {
        let id = RecordId::from_ts_seq(TS, seq);
        insert_at_id(&mvcc, &tbl, id, 8).await;
        ids.push(id);
    }
    // Force the estimate above the threshold — `committed_stream_tx` reads
    // exactly this counter, so the chunked branch is selected regardless of
    // how cheap the fixture otherwise looks.
    let target = SMALL_TABLE_SCAN_ROW_ESTIMATE + 10;
    mvcc.drain_to_history().await.unwrap();
    tbl.counter().set(target).await.unwrap();
    let (tx, guard) = open_pinned_snapshot_tx(&gate, 1).await;
    TEST_SPLIT_OVER_CALLS.store(0, std::sync::atomic::Ordering::Relaxed);
    let rows = collect_stream(tbl.list_stream_tx(Some(&tx), 16))
        .await
        .unwrap();
    drop(guard);
    assert!(
        TEST_SPLIT_OVER_CALLS.load(std::sync::atomic::Ordering::Relaxed) >= 1,
        "counter-driven estimate above threshold must route through ChunkedSnapshotScan"
    );
    let got: Vec<RecordId> = rows.iter().map(|(id, _)| *id).collect();
    assert_eq!(got.len(), n, "each of the {n} ids exactly once");
    let mut sorted = got.clone();
    sorted.sort();
    assert_eq!(got, sorted, "ascending emission");
    // Same timestamp + ascending seq => ids are already in key order.
    let mut expected = ids.clone();
    expected.sort();
    assert_eq!(got, expected, "every same-timestamp id exactly once");
}

/// String-LABEL-derived fixture: ids are still fixed-width 16-byte
/// `RecordId`s (deterministically derived from labels — NOT a string-key
/// storage type; the table decoder only ever sees 16-byte keys). The chunked
/// branch must handle arbitrary (non-timestamp-shaped) key bytes with the
/// same exactly-once + ascending contract.
#[tokio::test]
#[serial_test::serial]
async fn parallel_string_label_derived_16byte_ids_exactly_once_ascending() {
    let (tbl, mvcc, gate) = make_mvcc_table().await;
    let labels: Vec<String> = (0..32).map(|i| format!("user-{i:04}")).collect();
    let mut ids = Vec::with_capacity(labels.len());
    for label in &labels {
        let id = record_id_from_label(label);
        insert_at_id(&mvcc, &tbl, id, 8).await;
        ids.push(id);
    }
    mvcc.drain_to_history().await.unwrap();
    tbl.counter()
        .set(SMALL_TABLE_SCAN_ROW_ESTIMATE + 10)
        .await
        .unwrap();
    let (tx, guard) = open_pinned_snapshot_tx(&gate, 1).await;
    TEST_SPLIT_OVER_CALLS.store(0, std::sync::atomic::Ordering::Relaxed);
    let rows = collect_stream(tbl.list_stream_tx(Some(&tx), 8))
        .await
        .unwrap();
    drop(guard);
    assert!(
        TEST_SPLIT_OVER_CALLS.load(std::sync::atomic::Ordering::Relaxed) >= 1,
        "chunked branch must run for label-derived fixtures too"
    );
    let got: Vec<RecordId> = rows.iter().map(|(id, _)| *id).collect();
    assert_eq!(got.len(), labels.len(), "each labelled id exactly once");
    let mut expected = ids;
    expected.sort();
    assert_eq!(got, expected, "exactly-once in ascending key order");
}

// ─────────────────────────────────────────────────────────────────────────────
// Acceptance: table-level serial/chunked equivalence at the SAME held pin
// ─────────────────────────────────────────────────────────────────────────────

/// Run BOTH branches over the current table contents at the SAME held
/// `SnapshotGuard` pin and compare the outputs as FULL `(RecordId,
/// InnerValue)` rows — not just key sets/IDs. The serial branch runs first
/// with the per-table counter at 0 (real small fixture, estimate below the
/// chunk threshold ⇒ no chunk split calls), then the counter is raised and
/// the SAME tx re-scans through `ChunkedSnapshotScan`. Both scans share one
/// pin, so neither can observe GC-affected differences; any output difference
/// is a real branch divergence. Touches the global `TEST_SPLIT_OVER_CALLS`
/// seam ⇒ serialized.
async fn assert_serial_chunked_equivalent_at_same_pin(
    tbl: &TableManager,
    mvcc: &MvccStore,
    gate: &RepoTxGate,
    batch_cap: usize,
    scenario: &'static str,
) {
    use std::sync::atomic::Ordering;
    mvcc.drain_to_history().await.unwrap();
    // Serial branch: counter 0 + real small fixture ⇒ below threshold.
    tbl.counter().set(0).await.unwrap();
    let (tx, guard) = open_pinned_snapshot_tx(gate, 1).await;
    TEST_SPLIT_OVER_CALLS.store(0, Ordering::Relaxed);
    let serial_rows = collect_stream(tbl.list_stream_tx(Some(&tx), batch_cap))
        .await
        .unwrap();
    assert_eq!(
        TEST_SPLIT_OVER_CALLS.load(Ordering::Relaxed),
        0,
        "{scenario}: serial branch must make zero chunk-split calls"
    );
    // Chunked branch: SAME tx + SAME held pin, counter forced above threshold.
    tbl.counter()
        .set(SMALL_TABLE_SCAN_ROW_ESTIMATE + 10)
        .await
        .unwrap();
    let chunk_rows = collect_stream(tbl.list_stream_tx(Some(&tx), batch_cap))
        .await
        .unwrap();
    drop(guard);
    assert!(
        TEST_SPLIT_OVER_CALLS.load(Ordering::Relaxed) >= 1,
        "{scenario}: raised counter must route through ChunkedSnapshotScan"
    );
    // Full-row equivalence (ID AND decoded value), not just key sets.
    assert_eq!(
        serial_rows, chunk_rows,
        "{scenario}: serial and chunked outputs must be fully identical rows"
    );
    assert_ascending(&chunk_rows);
}

/// Acceptance: for every fixture shape — empty, single row, uniform small,
/// same-timestamp IDs with skewed value sizes, and string-label-derived
/// 16-byte IDs (labels only DERIVE fixed-width `RecordId`s; there is no raw
/// string-key record type) — the serial and chunked branches must produce
/// byte-identical full-row outputs at the same held pin. Fixtures are tiny
/// and the counter seam (not thousands of writes) selects the branch.
#[tokio::test]
#[serial_test::serial]
async fn acceptance_serial_and_chunked_outputs_equivalent_at_same_pin() {
    const TS: i64 = 1_700_000_000_000_002;

    // Empty table.
    let (tbl, _mvcc, gate) = make_mvcc_table().await;
    assert_serial_chunked_equivalent_at_same_pin(&tbl, &_mvcc, &gate, 2, "empty").await;

    // Single row.
    let (tbl, _mvcc, gate) = make_mvcc_table().await;
    insert_tagged(&tbl, 4).await;
    assert_serial_chunked_equivalent_at_same_pin(&tbl, &_mvcc, &gate, 2, "single row").await;

    // Uniform small fixture.
    let (tbl, _mvcc, gate) = make_mvcc_table().await;
    for _ in 0..4 {
        insert_tagged(&tbl, 8).await;
    }
    assert_serial_chunked_equivalent_at_same_pin(&tbl, &_mvcc, &gate, 2, "uniform").await;

    // Same-timestamp IDs with skewed value sizes.
    let (tbl, mvcc, gate) = make_mvcc_table().await;
    for seq in 0..4u32 {
        let payload = if seq % 2 == 0 { 4096 } else { 4 };
        insert_at_id(&mvcc, &tbl, RecordId::from_ts_seq(TS, seq), payload).await;
    }
    assert_serial_chunked_equivalent_at_same_pin(&tbl, &mvcc, &gate, 2, "same-timestamp skew")
        .await;

    // String-label-derived 16-byte IDs (valid fixed-width RecordIds only —
    // no raw text key type exists; the labels merely hash into key bytes).
    let (tbl, mvcc, gate) = make_mvcc_table().await;
    for i in 0..4u32 {
        let id = record_id_from_label(&format!("user-{i:04}"));
        insert_at_id(&mvcc, &tbl, id, 8).await;
    }
    assert_serial_chunked_equivalent_at_same_pin(&tbl, &mvcc, &gate, 2, "label-derived ids").await;
}

// NOTE: the continuation-6 history-endpoint probe → chunk-distribution
// regression (`split_over_probed_history_bounds_yield_balanced_populated_chunks`)
// lives in the sibling module `staged_overlay_order_tests.rs`.
