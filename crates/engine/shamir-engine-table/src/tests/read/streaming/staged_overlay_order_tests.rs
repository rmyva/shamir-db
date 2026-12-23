//! Task #2200 — staged-overlay ordering tests split out of
//! `chunked_tx_scan_tests.rs`:
//!
//! * `staged_update_of_overlay_only_key_is_not_duplicated`: its fixture
//!   commits A OVERLAY-ONLY (no history entry) via the public MVCC ack-path
//!   `apply_committed_visible`, so a correct serial scan must emit the staged
//!   A + history B exactly once each, ascending (the committed stream is
//!   ascending, so the staged merge replaces the committed A).
//! * `chunked_staged_update_interleaves_overlay_before_history_exactly_once`:
//!   the same fixture with the estimate forced above the chunk threshold; a
//!   non-empty MVCC overlay bypasses `ChunkedSnapshotScan`, so the serial
//!   stream must interleave staged A before committed B, consume the staged
//!   overlay entry exactly once, emit rows strictly ascending, and yield
//!   exactly one A whose value is the staged one and one B whose value is
//!   the committed one.

use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
use std::sync::Arc;
use std::task::Wake;

use bytes::Bytes;
use futures::StreamExt;
use shamir_storage::core::range_split::KeyChunk;
use shamir_storage::error::DbResult;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{KvOp, RecordKey, Store};
use shamir_tx::{IsolationLevel, MvccStore, RepoTxGate, SnapshotGuard, TxContext, TxId};
use shamir_types::core::interner::InternerKey;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use crate::table_manager::accessors::chunked_snapshot_scan::{
    split_over_chunks_for_test, TestChunkStreamLifecycle, TEST_SPLIT_OVER_CALLS,
};
use crate::TableManager;

const SMALL_TABLE_SCAN_ROW_ESTIMATE: u64 =
    shamir_tunables::store_defaults::SMALL_TABLE_SCAN_ROW_ESTIMATE;

// ─────────────────────────────────────────────────────────────────────────────
// Helpers (duplicated from `chunked_tx_scan_tests.rs` — only what these
// tests need)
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

/// Force the record counter — the estimate `committed_stream_tx` reads —
/// above the chunk threshold so a SMALL fixture selects the parallel branch.
async fn force_parallel_estimate(tbl: &TableManager) {
    tbl.counter()
        .set(SMALL_TABLE_SCAN_ROW_ESTIMATE + 10)
        .await
        .unwrap();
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

/// Commit B into HISTORY (`set_versioned` — history + overlay), then commit A
/// OVERLAY-ONLY via the public MVCC ack-path `apply_committed_visible` (the
/// production Phase-5a visible half: overlay + cell + published floor, NO
/// history write — history is the drainer's job). A therefore has NO history
/// entry. The gate is settled/published through A's version (public
/// `publish_committed_max` test seam) so the caller's `open_snapshot` pin
/// sits at a floor INCLUDING A. Returns A's committed value for assertions.
async fn commit_history_b_and_overlay_only_a(
    mvcc: &MvccStore,
    gate: &RepoTxGate,
    tbl: &TableManager,
    a: RecordId,
    b: RecordId,
    payload_len: usize,
) -> InnerValue {
    insert_at_id(mvcc, tbl, b, payload_len).await;
    let tag_key = intern_tag(tbl).await;
    let mut m = new_map();
    m.insert(tag_key, InnerValue::Str("x".repeat(payload_len)));
    let committed_a = InnerValue::Map(m);
    let v_a = mvcc.current_committed_version() + 1;
    mvcc.apply_committed_visible(
        &[KvOp::Set(
            RecordKey::from_slice(a.as_bytes()),
            committed_a.to_bytes().unwrap(),
        )],
        v_a,
    );
    // A's version was applied to overlay + published floor, but the
    // contiguous completion watermark W did NOT advance (no history write
    // settled it). Settle + publish through `v_a` so `open_snapshot()` pins
    // a version that sees A.
    gate.publish_committed_max(v_a);
    committed_a
}

// ─────────────────────────────────────────────────────────────────────────────
// Overlay-aware production branch selection
// ─────────────────────────────────────────────────────────────────────────────

/// A pinned snapshot with an overlay-only committed row must use the serial
/// MVCC stream even when its estimate selects chunking for an empty overlay.
/// Compare full rows to a serial scan at the same pin and prove the split seam
/// was not reached on the production table path.
#[tokio::test]
#[serial_test::serial]
async fn overlay_only_commit_falls_back_to_serial_snapshot_stream() {
    let (tbl, mvcc, gate) = make_mvcc_table().await;
    const TS: i64 = 1_700_000_000_000_003;
    let a = RecordId::from_ts_seq(TS, 1);
    let b = RecordId::from_ts_seq(TS, 2);
    let committed_a = commit_history_b_and_overlay_only_a(&mvcc, &gate, &tbl, a, b, 8).await;
    let mut committed_b_map = new_map();
    committed_b_map.insert(intern_tag(&tbl).await, InnerValue::Str("x".repeat(8)));
    let expected = vec![(a, committed_a), (b, InnerValue::Map(committed_b_map))];
    assert!(
        mvcc.overlay_len() > 0,
        "fixture must retain committed overlay"
    );

    let (tx, guard) = open_pinned_snapshot_tx(&gate, 1).await;
    tbl.counter().set(0).await.unwrap();
    let serial_rows = collect_stream(tbl.list_stream_tx(Some(&tx), 2))
        .await
        .unwrap();
    assert_eq!(serial_rows, expected, "serial same-pin full-row oracle");

    force_parallel_estimate(&tbl).await;
    TEST_SPLIT_OVER_CALLS.store(0, AtomicOrdering::Relaxed);
    let production_rows = collect_stream(tbl.list_stream_tx(Some(&tx), 2))
        .await
        .unwrap();
    drop(guard);

    assert_eq!(
        TEST_SPLIT_OVER_CALLS.load(AtomicOrdering::Relaxed),
        0,
        "non-empty MVCC overlay must bypass ChunkedSnapshotScan"
    );
    assert_eq!(
        production_rows, serial_rows,
        "full rows match serial same-pin output"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// The two staged-overlay ordering tests
// ─────────────────────────────────────────────────────────────────────────────

/// Table-level staged-update order regression (serial branch): committed rows
/// A < B (same-timestamp, ascending seq) where A is OVERLAY-ONLY (no history
/// entry, committed via `apply_committed_visible`) and B lives in history,
/// with a staged UPDATE `Set` for A in `tx.write_set` (real table token,
/// real `StagingStore`). The estimate stays BELOW the chunk threshold so the
/// scan rides the serial snapshot path. The committed stream is ascending
/// (A, B), so the staged merge replaces the committed A: exactly one A
/// carrying the staged value, followed by B. The global
/// `TEST_SPLIT_OVER_CALLS` seam is intentionally NOT touched, so the test
/// needs no `#[serial_test::serial]`; the `SnapshotGuard` stays live for the
/// whole stream lifetime at a floor including A.
#[tokio::test]
async fn staged_update_of_overlay_only_key_is_not_duplicated() {
    let (tbl, mvcc, gate) = make_mvcc_table().await;
    const TS: i64 = 1_700_000_000_000_000;
    let a = RecordId::from_ts_seq(TS, 1);
    let b = RecordId::from_ts_seq(TS, 2);
    let committed_a = commit_history_b_and_overlay_only_a(&mvcc, &gate, &tbl, a, b, 8).await;
    assert!(a < b, "fixture: A must sort before B");

    let tag_key = intern_tag(&tbl).await;
    let mut staged_map = new_map();
    staged_map.insert(tag_key, InnerValue::Str("staged-a".into()));
    let staged_value = InnerValue::Map(staged_map);

    // Pin AFTER A's overlay-only commit: the guard floor includes A.
    let (mut tx, guard) = open_pinned_snapshot_tx(&gate, 1).await;
    let staging = tx.ensure_table_staging(
        tbl.table_token(),
        "t",
        std::sync::Arc::new(InMemoryStore::new()),
    );
    staging.set(
        RecordKey::from_slice(a.as_bytes()),
        staged_value.to_bytes().unwrap(),
    );

    let rows = collect_stream(tbl.list_stream_tx(Some(&tx), 2))
        .await
        .unwrap();
    drop(guard);

    // EXPECTED (unique staged-A + B, ascending):
    let expected = vec![(a, staged_value.clone()), (b, committed_a)];
    let a_hits: Vec<&(RecordId, InnerValue)> = rows.iter().filter(|(id, _)| *id == a).collect();
    assert_eq!(
        a_hits.len(),
        1,
        "expected exactly one A; serial tx scan emitted {rows:?}"
    );
    assert_eq!(
        a_hits[0].1, staged_value,
        "A must carry the staged value, not the stale committed one"
    );
    let got_ids: Vec<RecordId> = rows.iter().map(|(id, _)| *id).collect();
    assert_eq!(
        got_ids,
        vec![a, b],
        "expected {expected:?}; serial emitted {rows:?}"
    );
}

/// Large-estimate counterpart: the SAME overlay-only A / history-B fixture — A
/// is committed via the `apply_committed_visible` ack-path with NO history
/// entry, B lives in history — with a staged `Set` for A and the estimate
/// forced above the chunk threshold. The non-empty overlay bypasses
/// `ChunkedSnapshotScan`, so the serial stream must interleave staged A
/// before committed B, consume the staged overlay entry exactly once, emit
/// rows strictly ascending, and yield exactly one A whose value is the
/// staged one and one B whose value is the committed one. Rows are compared
/// by full ID + decoded value. Touches the global `TEST_SPLIT_OVER_CALLS`
/// seam (forced above threshold), so the test is `#[serial_test::serial]`.
#[tokio::test]
#[serial_test::serial]
async fn chunked_staged_update_interleaves_overlay_before_history_exactly_once() {
    let (tbl, mvcc, gate) = make_mvcc_table().await;
    const TS: i64 = 1_700_000_000_000_001;
    let a = RecordId::from_ts_seq(TS, 1);
    let b = RecordId::from_ts_seq(TS, 2);
    let committed_a = commit_history_b_and_overlay_only_a(&mvcc, &gate, &tbl, a, b, 8).await;
    force_parallel_estimate(&tbl).await;
    assert_ne!(
        {
            let mut m = new_map();
            m.insert(intern_tag(&tbl).await, InnerValue::Str("staged-a".into()));
            InnerValue::Map(m)
        },
        committed_a,
        "fixture sanity: staged value must differ from committed value"
    );

    let tag_key = intern_tag(&tbl).await;
    let mut staged_map = new_map();
    staged_map.insert(tag_key, InnerValue::Str("staged-a".into()));
    let staged_value = InnerValue::Map(staged_map);

    let (mut tx, guard) = open_pinned_snapshot_tx(&gate, 1).await;
    let staging = tx.ensure_table_staging(
        tbl.table_token(),
        "t",
        std::sync::Arc::new(InMemoryStore::new()),
    );
    staging.set(
        RecordKey::from_slice(a.as_bytes()),
        staged_value.to_bytes().unwrap(),
    );

    let rows = collect_stream(tbl.list_stream_tx(Some(&tx), 2))
        .await
        .unwrap();
    drop(guard);

    assert_ascending(&rows);
    let got_ids: Vec<RecordId> = rows.iter().map(|(id, _)| *id).collect();
    assert_eq!(got_ids, vec![a, b], "staged A interleaved before B, once");
    let a_rows: Vec<&(RecordId, InnerValue)> = rows.iter().filter(|(id, _)| *id == a).collect();
    assert_eq!(a_rows.len(), 1, "exactly one A");
    assert_eq!(
        a_rows[0].1, staged_value,
        "staged value wins over committed"
    );
    // B was committed via `set_versioned` with the same 8-byte payload shape
    // as A's committed value; assert B carries its committed bytes (decoded).
    let mut expected_b = new_map();
    expected_b.insert(intern_tag(&tbl).await, InnerValue::Str("x".repeat(8)));
    let b_rows: Vec<&(RecordId, InnerValue)> = rows.iter().filter(|(id, _)| *id == b).collect();
    assert_eq!(b_rows.len(), 1, "exactly one B");
    assert_eq!(
        b_rows[0].1,
        InnerValue::Map(expected_b),
        "B carries its committed value"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// Cap-backlog regression tests (#2200 round-4 refill bug), extracted from the
// former inline `#[cfg(test)] mod tests` at the end of
// `chunked_snapshot_scan.rs`. With `cap` active slots all completing empty on
// their first poll and LATER chunks still pending (one holding rows), the old
// poll order (top-up → retire → poll → emit) skipped the refill
// (`active.len() == cap`), retired the dead heads, saw an empty `active` and
// returned `Ready(None)` — silently dropping every pending chunk. These tests
// drive the merge through a SAFE counting waker (`std::task::Wake` +
// `Waker::from(Arc<_>)` — no `RawWaker`, no unsafe) via `poll_fn` +
// `now_or_never`: a parked poll leaves the future unfinished, so completion in
// a single poll proves both no-wake-hang and full drain.
// ─────────────────────────────────────────────────────────────────────────────

/// Safe counting waker (no `RawWaker`, no unsafe): counts wake-ups so tests
/// can observe whether any child poll actually parked.
fn counting_waker() -> (std::task::Waker, Arc<AtomicUsize>) {
    struct CountingWaker(Arc<AtomicUsize>);
    impl Wake for CountingWaker {
        fn wake(self: Arc<Self>) {
            self.0.fetch_add(1, AtomicOrdering::SeqCst);
        }
        fn wake_by_ref(self: &Arc<Self>) {
            self.0.fetch_add(1, AtomicOrdering::SeqCst);
        }
    }
    let count = Arc::new(AtomicUsize::new(0));
    let waker = std::task::Waker::from(Arc::new(CountingWaker(Arc::clone(&count))));
    (waker, count)
}

/// Poll `scan` to exhaustion in ONE `poll_fn` future: returning `None` here
/// means the merge PARKED (potential no-wake hang), so callers assert on
/// `Some`. No tokio await, no runtime ticks.
fn drain_in_single_poll(
    scan: impl futures::Stream<Item = DbResult<Vec<(Bytes, Bytes)>>>,
) -> (Vec<Vec<(Bytes, Bytes)>>, usize) {
    let mut scan = Box::pin(scan);
    let (waker, wakes) = counting_waker();
    let mut cx = std::task::Context::from_waker(&waker);
    let mut out: Vec<Vec<(Bytes, Bytes)>> = Vec::new();
    // Poll through the COUNTING waker (not `now_or_never`'s no-op one), so a
    // parked child poll that registers a wake-up is observable in `wakes`.
    let mut drain = Box::pin(futures::future::poll_fn(|poll_cx| loop {
        match futures::Stream::poll_next(scan.as_mut(), poll_cx) {
            std::task::Poll::Ready(Some(batch)) => {
                out.push(batch.expect("chunk batch must be Ok"));
            }
            std::task::Poll::Ready(None) => return std::task::Poll::Ready(()),
            std::task::Poll::Pending => return std::task::Poll::Pending,
        }
    }));
    let result = match futures::Future::poll(drain.as_mut(), &mut cx) {
        std::task::Poll::Ready(()) => Some(()),
        std::task::Poll::Pending => None,
    };
    drop(drain);
    let Some(()) = result else {
        panic!(
            "merge parked on a poll (no-wake hang): wake count = {}",
            wakes.load(AtomicOrdering::SeqCst)
        );
    };
    (out, wakes.load(AtomicOrdering::SeqCst))
}

/// Strictly increasing 16-byte probe key from a `seq` (same fixture shape as
/// the table-level `chunked_tx_scan_tests`).
fn probe(seq: u32) -> Bytes {
    // `from_ts_seq` fills the 4-byte tail with randomness; zero it so equal
    // `seq` always yields the same key.
    let mut bytes = RecordId::from_ts_seq(1_700_000_000_000_000, seq)
        .as_bytes()
        .to_vec();
    bytes[12..].fill(0);
    Bytes::from(bytes)
}

/// SIX contiguous increasing chunks split at seq 10/20/30/40/50 — one MORE
/// than `SCAN_CHUNK_CONCURRENCY`, so the first four streams all complete
/// empty while chunks 5–6 are still pending (the old bug's exact shape).
fn six_chunks() -> Vec<KeyChunk> {
    let bounds = [probe(10), probe(20), probe(30), probe(40), probe(50)];
    let mut chunks = vec![KeyChunk {
        lo: None,
        hi: Some(bounds[0].to_vec()),
    }];
    for w in bounds.windows(2) {
        chunks.push(KeyChunk {
            lo: Some(w[0].to_vec()),
            hi: Some(w[1].to_vec()),
        });
    }
    chunks.push(KeyChunk {
        lo: Some(bounds[4].to_vec()),
        hi: None,
    });
    chunks
}

fn chunk(lo: Option<Bytes>, hi: Option<Bytes>) -> KeyChunk {
    KeyChunk {
        lo: lo.map(|bytes| bytes.to_vec()),
        hi: hi.map(|bytes| bytes.to_vec()),
    }
}

/// Fixed value bytes — the merge passes keys through opaquely.
const CAP_BACKLOG_VALUE: &[u8] = b"v";

async fn write_probe(mvcc: &MvccStore, seq: u32) {
    mvcc.set_versioned(
        RecordKey::from_slice(probe(seq).as_ref()),
        Bytes::from_static(CAP_BACKLOG_VALUE),
    )
    .await
    .unwrap();
}

fn fresh_mvcc_for_cap_backlog() -> (Arc<MvccStore>, u64) {
    let gate = Arc::new(RepoTxGate::fresh());
    let history: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let mvcc = Arc::new(MvccStore::new(history, gate));
    let version = mvcc.current_committed_version();
    (mvcc, version)
}

/// THE regression: >cap chunks, the first FIVE empty (first four are the
/// initial active set, the fifth replaces a retired one while the rows chunk
/// is STILL pending), rows only in the last chunk. The old order returned
/// `Ready(None)` after retiring the four dead heads; the merge must instead
/// refill from pending and emit every row.
#[tokio::test]
async fn empty_leading_chunks_before_cap_with_pending_rows_chunk_drain_fully() {
    let (mvcc, _) = fresh_mvcc_for_cap_backlog();
    for seq in [55u32, 60, 61] {
        write_probe(&mvcc, seq).await;
    }
    // The snapshot version must be taken AFTER the writes to see them.
    let version = mvcc.current_committed_version();
    // Rows live ONLY beyond seq 50 ⇒ chunks 0..=4 empty, chunk 5 has all
    // three rows; chunk 4 (empty) is the fifth pending chunk that the old
    // bug's refill-skipping also dropped silently.
    let chunks = vec![
        chunk(None, Some(probe(10))),
        chunk(Some(probe(10)), Some(probe(20))),
        chunk(Some(probe(20)), Some(probe(30))),
        chunk(Some(probe(30)), Some(probe(40))),
        chunk(Some(probe(40)), Some(probe(50))),
        chunk(Some(probe(50)), None),
    ];
    assert_eq!(chunks.len(), 6);
    let lifecycle = Arc::new(TestChunkStreamLifecycle::default());
    let scan = crate::table_manager::accessors::chunked_snapshot_scan::new_for_test(
        Arc::clone(&mvcc),
        2,
        version,
        Arc::clone(&lifecycle),
        chunks,
    );
    let (batches, _wakes) = drain_in_single_poll(scan);
    let rows: Vec<Bytes> = batches.into_iter().flatten().map(|(k, _)| k).collect();
    let expected: Vec<Bytes> = [55u32, 60, 61].iter().map(|&s| probe(s)).collect();
    assert_eq!(rows, expected, "pending rows chunk must still be emitted");
    assert_eq!(
        lifecycle.started.load(AtomicOrdering::Relaxed),
        6,
        "all six chunks must be started"
    );
    assert_eq!(
        lifecycle.finished.load(AtomicOrdering::Relaxed),
        6,
        "all six chunk lifetimes must finish"
    );
}

/// All six chunks empty (>cap pending empties): the merge must start all six,
/// retire them as they complete, and end with `Ready(None)` — never `Pending`
/// behind a waker-less completed stream, never early-`None` while empties are
/// pending.
#[tokio::test]
async fn all_empty_chunks_more_than_cap_complete_in_single_poll() {
    let (mvcc, version) = fresh_mvcc_for_cap_backlog(); // empty store
    let lifecycle = Arc::new(TestChunkStreamLifecycle::default());
    let scan = crate::table_manager::accessors::chunked_snapshot_scan::new_for_test(
        Arc::clone(&mvcc),
        2,
        version,
        Arc::clone(&lifecycle),
        six_chunks(),
    );
    let (batches, _wakes) = drain_in_single_poll(scan);
    assert!(batches.is_empty(), "empty table must stream no rows");
    assert_eq!(lifecycle.started.load(AtomicOrdering::Relaxed), 6);
    assert_eq!(lifecycle.finished.load(AtomicOrdering::Relaxed), 6);
}

// ─────────────────────────────────────────────────────────────────────────────
// History-endpoint probe → chunk distribution (continuation 6; moved here from
// `chunked_tx_scan_tests.rs`, reusing THIS module's `make_mvcc_table` /
// `insert_at_id` helpers)
// ─────────────────────────────────────────────────────────────────────────────

/// Regression for the continuation-7 bound probe: the REAL `split_over`
/// must read the FIRST/LAST record-key endpoints from the MVCC history store
/// (one element from an ascending single-key range seek at the structural
/// metadata cutoff just past the highest settled version + one from the
/// reverse seek, decoded via `decode_version_key` — at most ONE physical
/// item per endpoint) and interpolate chunks over them instead of falling
/// back to the `None, None` whole-space chunk.
///
/// Fixture: 160 `RecordId::from_ts_seq` ids at uniformly stepped timestamps
/// (1 day apart, i.e. 86_400_000_000 µs), written directly through the MVCC
/// store and flushed with `drain_to_history` so the history store holds one
/// version key (`id || 0xFF || version`) per row. With `estimated_rows = 160`
/// and `workers = 4` (clamped to `available_parallelism`, so effectively
/// `min(4, cores)`) the split targets `4 * workers` linearly spaced chunks
/// over the probed `[first, last]` span; uniform timestamps therefore give
/// ~10 rows per chunk (a generous max < N ceiling is asserted, plus > 1
/// populated chunk — reverting the split to the `None, None` fallback
/// yields exactly ONE whole-space chunk, failing both assertions).
///
/// The chunks are obtained through `split_over_chunks_for_test`, which runs
/// the REAL production `split_over` (probe + split wiring, including the
/// global `TEST_SPLIT_OVER_CALLS` traffic — hence the `#[serial_test::serial]`
/// coordination) and captures its actual pending chunk list; distribution is
/// counted with the public `KeyChunk::contains`.
#[tokio::test]
#[serial_test::serial]
async fn split_over_probed_history_bounds_yield_balanced_populated_chunks() {
    let (tbl, mvcc, _gate) = make_mvcc_table().await;
    // Post-epoch (custom RecordId epoch 1_769_817_600_000_000) and small
    // relative to it, so the big-endian timestamp prefixes are the realistic
    // small positive bytes the production probe sees.
    const TS_BASE: i64 = 1_800_000_000_000_000;
    const STEP_US: i64 = 86_400_000_000; // one day
    const N: u64 = 160;
    let mut ids: Vec<Vec<u8>> = Vec::with_capacity(N as usize);
    for i in 0..N {
        let id = RecordId::from_ts_seq(TS_BASE + i as i64 * STEP_US, 1);
        insert_at_id(&mvcc, &tbl, id, 4).await;
        ids.push(id.as_bytes().to_vec());
    }
    ids.sort();
    mvcc.drain_to_history().await.unwrap();

    let chunks = split_over_chunks_for_test(&mvcc, N, 4).await;
    // The production path clamps workers to `available_parallelism`, so no
    // fixed chunk count is assumed here; only that the split is NOT the
    // single `None, None` fallback chunk and covers fewer than all N rows
    // in the largest populated chunk.
    assert!(
        chunks.len() > 1,
        "probed bounds must produce a multi-chunk interpolated split (got {})",
        chunks.len()
    );
    let populated: Vec<&KeyChunk> = chunks
        .iter()
        .filter(|c| ids.iter().any(|k| c.contains(k)))
        .collect();
    assert!(
        populated.len() > 1,
        "probed bounds must spread rows over multiple chunks (got {} populated)",
        populated.len()
    );
    let max_chunk: usize = populated
        .iter()
        .map(|c| ids.iter().filter(|k| c.contains(k)).count())
        .max()
        .unwrap_or(0);
    assert!(
        max_chunk < N as usize,
        "largest populated chunk holds {max_chunk} of {N} rows; interpolated \
         split must be better balanced than the whole-N ceiling"
    );
}

/// Empty history store: BOTH probes come up `None`, so the fallback keeps ONE
/// whole-space chunk (`lo: None, hi: None`) — never an interpolated grid over
/// guessed bounds. Runs the REAL `split_over` through the seam, hence the
/// `#[serial_test::serial]` coordination on `TEST_SPLIT_OVER_CALLS`.
#[tokio::test]
#[serial_test::serial]
async fn split_over_empty_history_falls_back_to_single_whole_space_chunk() {
    let (_tbl, mvcc, _gate) = make_mvcc_table().await;
    let chunks = split_over_chunks_for_test(&mvcc, 160, 4).await;
    assert_eq!(
        chunks.len(),
        1,
        "empty history must yield exactly one chunk"
    );
    assert_eq!(chunks[0].lo, None);
    assert_eq!(chunks[0].hi, None);
}
