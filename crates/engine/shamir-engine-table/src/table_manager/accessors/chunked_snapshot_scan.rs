//! Task #2200 — ordered, bounded-concurrency merge of the contiguous chunk
//! streams produced by `MvccStore::snapshot_stream_range`, backing the
//! parallel snapshot chunk scan in
//! `table_manager_streaming::committed_stream_tx`.
//!
//! A plain `StreamExt::buffered` cannot be used here: it requires its input
//! stream's items to be `Future`s, and a chunk stream is a `Stream`, not a
//! `Future` (turning a chunk stream into one future would mean buffering the
//! ENTIRE chunk — a whole-table chunk in the worst case — in memory). This
//! merge instead keeps at most `SCAN_CHUNK_CONCURRENCY` chunk streams
//! active and emits STRICTLY in chunk order (chunk streams are contiguous
//! non-overlapping ranges in increasing key order, and each chunk's own
//! output is ascending by `snapshot_stream_range`'s contract), while non-head
//! chunks prefetch at most `SCAN_CHUNK_PREFETCH_BATCHES` batches ahead of
//! the emission point.
//!
//! Cancellation: this is a plain composed stream — NO `tokio::spawn`, NO
//! channels of its own. Dropping the merged stream drops every active chunk
//! stream with it; there are no detached tasks or orphaned senders. One
//! honest caveat: the Fjall `Store::iter_range_stream` implementation under
//! each chunk stream runs every batch inside `spawn_blocking`, so if the
//! merge is dropped while a chunk stream is suspended awaiting a batch, that
//! ONE in-flight blocking batch PER ACTIVE CHUNK may still run to completion
//! on the blocking pool — no FURTHER batch is ever requested (the chunk
//! stream is gone, so the pagination stops), and the finished batch's result
//! is dropped unconsumed. Boundedness: the only buffered state is
//! `cap * prefetch` batches plus the not-yet-started chunk key-bound
//! descriptors (plain key bounds, no data).
//!
//! Errors: preserved in chunk order. An error inside a chunk is buffered and
//! surfaces when that chunk reaches the emission head, exactly like the
//! serial stream's fail-fast (rows before the error still stream first).

use std::sync::Arc;

use bytes::Bytes;
use futures::StreamExt;
use shamir_storage::error::DbResult;

/// Physical-history probe batch size: each endpoint probe below fetches
/// EXACTLY ONE element — a single-key range seek at the structural
/// metadata cutoff (see `probe_history_bounds`) and nothing more.
const HISTORY_PROBE_BATCH: usize = 1;

/// Task #2200 — how many chunk streams may be polled CONCURRENTLY inside
/// `committed_stream_tx`'s chunked snapshot branch.
const SCAN_CHUNK_CONCURRENCY: usize = 4;

/// Test-only seam (#2200): counts `split_over` calls, so engine-table tests
/// can prove WHICH committed-stream branch ran (serial fallback → 0 calls,
/// chunked branch → ≥ 1) without any production-path change: the static
/// exists only in test builds and the increment is behind `#[cfg(test)]`.
#[cfg(test)]
pub(crate) static TEST_SPLIT_OVER_CALLS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// Test-only lifecycle counters (#2200): how many chunk streams the merge
/// STARTED and how many have FINISHED. "Finished" counts CHUNK-STREAM
/// LIFETIMES only: a stream either reached `Ready(None)` or was dropped
/// unfinished together with the merge. It deliberately says NOTHING about
/// blocking jobs — the Fjall batch path runs each batch in `spawn_blocking`,
/// and after a drop at most one in-flight blocking batch per active chunk
/// may still finish on the blocking pool; those jobs are neither counted nor
/// joinable here (see the module cancellation note). After the merge is
/// dropped, `started == finished` must hold exactly (no leaked/detached
/// stream lifetime). Per-scan `Arc` supplied by a `#[cfg(test)]`-only
/// constructor — no global state, no cross-test races.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct TestChunkStreamLifecycle {
    pub(crate) started: std::sync::atomic::AtomicUsize,
    pub(crate) finished: std::sync::atomic::AtomicUsize,
}

/// Task #2200 — per-chunk prefetch cap (in batches) of the ordered chunk
/// merge below. This bounds the merge's buffer memory at
/// `SCAN_CHUNK_CONCURRENCY * SCAN_CHUNK_PREFETCH_BATCHES` batches: chunks
/// behind the head may run ahead (that is the parallelism) but never
/// unboundedly.
const SCAN_CHUNK_PREFETCH_BATCHES: usize = 2;

/// Ordered, bounded-concurrency merge of contiguous key-range chunk streams.
/// See the module docs for the ordering / cancellation / boundedness /
/// error contract.
pub(crate) struct ChunkedSnapshotScan {
    mvcc: Arc<shamir_tx::MvccStore>,
    batch: usize,
    version: u64,
    /// Key bounds of chunks not yet started, handed out in key order via
    /// the shared `shamir_storage::core::range_split::ChunkQueue`.
    pending: shamir_storage::core::range_split::ChunkQueue,
    /// Currently-advancing chunk streams, head first.
    active: std::collections::VecDeque<ChunkSlot>,
    cap: usize,
    /// Test-only per-scan lifecycle counters (never set in production).
    #[cfg(test)]
    lifecycle: Option<std::sync::Arc<TestChunkStreamLifecycle>>,
}

impl ChunkedSnapshotScan {
    /// Split the WHOLE key space with
    /// `shamir_storage::core::range_split::split_key_space` and build the
    /// merge over the resulting contiguous, non-overlapping, increasing
    /// chunk bounds. Each chunk is scanned by
    /// `MvccStore::snapshot_stream_range` at the pinned `version`.
    ///
    /// BOUNDS come from `probe_history_bounds`: ONE element read from an
    /// ascending `Store::iter_range_stream(Some(floor), None, 1)` seek and
    /// one from a reverse `Store::iter_range_stream_reverse(Some(floor),
    /// None, 1)` over the MVCC history store, decoded with
    /// `shamir_tx::decode_version_key`. Each probe reads at most ONE physical
    /// item — no retry loop over the timestamp namespace.
    /// These are the CURRENT PHYSICAL-HISTORY endpoints, NOT the precise
    /// at-`version` visible-record endpoints (history keys are
    /// `original_record_key || 0xFF || version_be` and also include 9-byte
    /// timestamp keys; a non-version key AT the structural floor makes that
    /// single-endpoint probe unavailable, i.e. one `None` bound):
    /// the first record key ever written and the last one currently in
    /// history may differ from the pinned snapshot's visible bounds, and the probed
    /// result can VARY if concurrent writes or a history drain happen during
    /// the probes. Correctness is unaffected either way — the split's outer
    /// edges are unbounded, so chunks always cover the whole key space — and
    /// determinism holds only for identical sampled bounds and identical
    /// table content without concurrent mutation. When EITHER probe is
    /// unavailable (empty or erroring stream → `None` bound), the scan keeps
    /// ONE whole-space chunk (serial-equivalent shape) instead of guessing a
    /// bound: coverage is trivially complete and no uniform grid is built.
    /// Only when BOTH bounds are known does the split proceed via
    /// `split_key_space` (a sub-16-byte bound still degrades it to the
    /// deterministic whole-key-space uniform grid there).
    ///
    /// `estimated_rows` is a cheap estimate (record counter — never a full
    /// count); `0` yields one whole-space chunk (serial-equivalent shape).
    /// The worker count is `max_workers` clamped to `available_parallelism`
    /// (`1` floor); the merge's active width is additionally capped at
    /// `SCAN_CHUNK_CONCURRENCY.min(max_workers)`.
    /// The bound probe runs inside the caller's async stream body, so this
    /// is `async`.
    pub(crate) async fn split_over(
        mvcc: Arc<shamir_tx::MvccStore>,
        batch: usize,
        version: u64,
        estimated_rows: u64,
        max_workers: usize,
    ) -> Self {
        #[cfg(test)]
        TEST_SPLIT_OVER_CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let workers = max_workers
            .max(1)
            .min(std::thread::available_parallelism().map_or(1, |n| n.get()));
        let (first, last) = probe_history_bounds(&mvcc).await;
        let chunks = chunks_for(first.as_deref(), last.as_deref(), estimated_rows, workers);
        Self::new(mvcc, batch, version, chunks, max_workers.max(1))
    }

    /// Build the merge over the given contiguous, non-overlapping, increasing
    /// chunk bounds; each chunk is scanned by
    /// `MvccStore::snapshot_stream_range` at the pinned `version`. The
    /// active width is capped at `SCAN_CHUNK_CONCURRENCY.min(max_workers)`.
    pub(super) fn new(
        mvcc: Arc<shamir_tx::MvccStore>,
        batch: usize,
        version: u64,
        chunks: Vec<shamir_storage::core::range_split::KeyChunk>,
        max_workers: usize,
    ) -> Self {
        Self {
            mvcc,
            batch,
            version,
            pending: shamir_storage::core::range_split::ChunkQueue::new(chunks),
            active: std::collections::VecDeque::new(),
            cap: SCAN_CHUNK_CONCURRENCY.min(max_workers.max(1)),
            #[cfg(test)]
            lifecycle: None,
        }
    }

    /// Test-only constructor (#2200): instantiate the merge over EXPLICIT
    /// chunk bounds (so tests can craft empty first/middle/last chunks), with
    /// per-scan lifecycle counters attached. Keeps the counters OUT of
    /// production code paths and avoids any global state (no cross-test
    /// races). Returns the private merge type; tests consume it through
    /// type inference (`Box::pin(...)`), so visibility stays narrow.
    #[cfg(test)]
    fn new_for_test(
        mvcc: Arc<shamir_tx::MvccStore>,
        batch: usize,
        version: u64,
        lifecycle: std::sync::Arc<TestChunkStreamLifecycle>,
        chunks: Vec<shamir_storage::core::range_split::KeyChunk>,
    ) -> Self {
        let mut scan = Self::new(mvcc, batch, version, chunks, SCAN_CHUNK_CONCURRENCY);
        scan.lifecycle = Some(lifecycle);
        scan
    }
}

/// Crate-test-only module-level wrapper (#2200): the merge type itself stays
/// `pub(super)` (NOT nameable from crate-root test modules), so the existing
/// `crate::table_manager::accessors::chunked_snapshot_scan::new_for_test(...)`
/// call sites resolve through THIS free function instead. It delegates to the
/// associated constructor and erases the implementation type behind
/// `impl Stream + Unpin`, which supports BOTH `StreamExt::next` and explicit
/// `Stream::poll_next` in the tests. No production API is widened.
#[cfg(test)]
pub(crate) fn new_for_test(
    mvcc: Arc<shamir_tx::MvccStore>,
    batch: usize,
    version: u64,
    lifecycle: std::sync::Arc<TestChunkStreamLifecycle>,
    chunks: Vec<shamir_storage::core::range_split::KeyChunk>,
) -> impl futures::Stream<Item = DbResult<Vec<(Bytes, Bytes)>>> + Unpin {
    ChunkedSnapshotScan::new_for_test(mvcc, batch, version, lifecycle, chunks)
}

/// Probe the MVCC history store ONCE per endpoint for the first and last
/// RECORD-ID key bounds: one element from an ascending single-key range seek
/// and one from the reverse seek, decoding EXACTLY the first physical item
/// of each — no retry loop.
///
/// Why the seek floor (continuation 7): physical history keys are
/// `original_record_key || 0xFF || version_be` PLUS 9-byte
/// `[0x00][version_be]` timestamp metadata keys, one per commit. Those two
/// namespaces OVERLAP byte-range-wise for 16-byte record ids, so no fixed
/// constructor-domain floor can reliably exclude the metadata keys. Instead
/// the floor is STRUCTURAL and DYNAMIC: just past the highest SETTLED
/// metadata key `[0x00][be(current_committed_version() + 1)]`. A 9-byte
/// candidate metadata key for that version is built first, then ONE `0x00`
/// byte is appended to form a 10-byte lower bound: every timestamp metadata
/// key is exactly 9 bytes (`[TS_TAG][version_be:8]`), so the candidate
/// 9-byte key and every earlier timestamp key compare strictly below its
/// 10-byte extension, including the candidate metadata key of the next
/// version itself. Because `iter_range_stream` is inclusive, this length
/// extension is what prevents the next version's own metadata key from
/// being returned as the first physical item. Every timestamp key through
/// the current committed version (and the candidate `+1`) sorts strictly
/// below the floor, so the first physical item at/after the floor is a
/// record version key (or nothing). This is a BEST-EFFORT cutoff, not a
/// global exclusion of timestamp metadata: a concurrent commit that settles
/// a NEWER version before/during the probes places its metadata key ABOVE
/// the floor, and the single decoded item is then a non-version key — the
/// probe returns `None` for that endpoint.
///
/// GATING and CAVEATS: if the history backend does NOT advertise a NATIVE
/// reverse range cursor (`supports_native_reverse_range_scan()`), NO probe
/// runs at all — the default reverse implementation would drain the entire
/// forward range into memory. A `checked_add` overflow, a non-version item
/// at a probe, an empty/drained stream or a storage error each yields
/// `None` for that endpoint — the caller keeps ONE whole-space chunk (see
/// `chunks_for`) rather than retrying. The sampled endpoints are the
/// CURRENT physical-history bounds and can VARY under concurrent writes
/// or drains during the probes (see `split_over`'s doc); the split's outer
/// edges stay UNBOUNDED, so excluding record ids below the floor cannot
/// lose coverage.
async fn probe_history_bounds(mvcc: &shamir_tx::MvccStore) -> (Option<Vec<u8>>, Option<Vec<u8>>) {
    // Gate BEFORE any stream is built: a non-native reverse backend would
    // otherwise pay the default reverse path's whole-range drain per probe.
    if !mvcc.supports_native_range_scan() || !mvcc.supports_native_reverse_range_scan() {
        return (None, None);
    }
    // Structural metadata cutoff: build the 9-byte candidate metadata key
    // for `next_version` (`[0x00][version_be]`), then append one `0x00` to
    // form a 10-byte floor just past that key — timestamp metadata keys are
    // exactly 9 bytes, so all settled timestamp keys (through `next_version`)
    // compare strictly below the extension. A future/concurrent metadata key
    // at a higher version sorts above the floor and may still trigger the
    // fallback. Likewise, record ids whose relative timestamp is below about
    // `next_version / 256` (only possible with a system clock near the id
    // epoch) sort below the floor; they fall into the unbounded first chunk.
    // Both cases cost balance only, never coverage or order.
    let Some(next_version) = mvcc.current_committed_version().checked_add(1) else {
        return (None, None);
    };
    let mut floor = Vec::with_capacity(10);
    floor.push(0x00u8);
    floor.extend_from_slice(&next_version.to_be_bytes());
    floor.push(0x00u8);
    let floor = Bytes::from(floor);
    let history = mvcc.history_store();
    let mut ascending = history.iter_range_stream(Some(floor.clone()), None, HISTORY_PROBE_BATCH);
    let first = probe_endpoint(&mut ascending).await;
    let mut descending = history.iter_range_stream_reverse(Some(floor), None, HISTORY_PROBE_BATCH);
    let last = probe_endpoint(&mut descending).await;
    (first, last)
}

/// Decode EXACTLY the FIRST physical item of the stream (the stream yields
/// one single-item batch at `HISTORY_PROBE_BATCH = 1`): `Some(decoded
/// original key)` only for a nonempty record-version key; `None` on storage
/// error, exhaustion, or any non-version / empty-original key. NO retry
/// loop — one item per endpoint, full stop.
async fn probe_endpoint<S>(stream: &mut S) -> Option<Vec<u8>>
where
    S: futures::Stream<
            Item = Result<
                Vec<(shamir_storage::types::RecordKey, Bytes)>,
                shamir_storage::error::DbError,
            >,
        > + Unpin,
{
    let batch = stream.next().await?.ok()?; // Option ? then Result::ok then Option ? — errors become None
    let key = batch.first()?.0.as_slice();
    match shamir_tx::decode_version_key(key) {
        Some((original, _version)) if !original.is_empty() => Some(original.to_vec()),
        _ => None,
    }
}

/// Shared chunk computation for `split_over` (and the test seam below):
/// when EITHER probed bound is `None` (probe unavailable — empty, drained,
/// or erroring history stream), keep ONE whole-space chunk rather than
/// handing a missing bound to `split_key_space` and getting its uniform-grid
/// fallback. With both bounds present, delegate to `split_key_space` (a
/// sub-16-byte bound still degrades to the uniform grid inside it).
fn chunks_for(
    first: Option<&[u8]>,
    last: Option<&[u8]>,
    estimated_rows: u64,
    workers: usize,
) -> Vec<shamir_storage::core::range_split::KeyChunk> {
    if first.is_none() || last.is_none() {
        // A missing endpoint means the probe could not see ANY record side;
        // guessing a bound would only produce the uniform grid. One
        // whole-space chunk keeps the scan correct (and serial-shaped).
        return vec![shamir_storage::core::range_split::KeyChunk { lo: None, hi: None }];
    }
    shamir_storage::core::range_split::split_key_space(first, last, estimated_rows, workers)
}

/// Test-only seam (#2200 continuation 7): call the REAL `split_over`
/// (batch = 1, version = the store's current committed version) and capture
/// the ACTUAL pending chunk list from the returned scan's `pending` queue
/// before any poll has started chunks. This exercises the exact production
/// probe + split wiring (including the `TEST_SPLIT_OVER_CALLS` traffic and
/// the reverse-scan capability gate), so reverting the split to the
/// `None, None` fallback fails the distribution regression. Because it
/// increments the global `TEST_SPLIT_OVER_CALLS` counter, callers must be
/// `#[serial_test::serial]`. No production API is widened.
#[cfg(test)]
pub(crate) async fn split_over_chunks_for_test(
    mvcc: &std::sync::Arc<shamir_tx::MvccStore>,
    estimated_rows: u64,
    max_workers: usize,
) -> Vec<shamir_storage::core::range_split::KeyChunk> {
    let scan = ChunkedSnapshotScan::split_over(
        std::sync::Arc::clone(mvcc),
        1,
        mvcc.current_committed_version(),
        estimated_rows,
        max_workers,
    )
    .await;
    let mut chunks = Vec::new();
    while let Some((_index, chunk)) = scan.pending.next_chunk() {
        chunks.push(chunk);
    }
    chunks
}

/// One chunk's pinned row-batch stream: `MvccStore::snapshot_stream_range`
/// output boxed and pinned for the ordered merge below.
type ChunkRowStream =
    std::pin::Pin<Box<dyn futures::Stream<Item = DbResult<Vec<(Bytes, Bytes)>>> + Send>>;

/// One active chunk stream plus its bounded prefetch buffer.
struct ChunkSlot {
    stream: Option<ChunkRowStream>,
    buffer: std::collections::VecDeque<DbResult<Vec<(Bytes, Bytes)>>>,
    /// The chunk stream is exhausted (`Poll::Ready(None)` observed).
    done: bool,
}

impl futures::Stream for ChunkedSnapshotScan {
    type Item = DbResult<Vec<(Bytes, Bytes)>>;

    fn poll_next(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        // Unpin: every field is Unpin (`Pin<Box<dyn Stream>>`, `VecDeque`,
        // `Arc`, plain scalars).
        let this = self.get_mut();
        loop {
            // Retire EVERY fully drained empty head FIRST, BEFORE topping up:
            // a chunk stream that returned `Ready(None)` registered no waker,
            // so the merge must never park behind one — and it must never let
            // completed empty heads occupy `cap` slots and block refills from
            // `pending` (that was the #2200 round-4 bug: with cap slots all
            // empty-and-done and later chunks still pending, the old order
            // (top-up → retire → poll) saw `active.len() == cap`, skipped the
            // refill, retired the dead heads, observed an empty `active` and
            // returned `Ready(None)` while pending chunks still held rows).
            while this
                .active
                .front()
                .is_some_and(|head| head.done && head.buffer.is_empty())
            {
                this.active.pop_front();
            }
            // Top up the active set with the next (key-increasing) chunks.
            while this.active.len() < this.cap {
                let Some((_index, chunk)) = this.pending.next_chunk() else {
                    break;
                };
                let lo = chunk.lo.map(Bytes::from);
                let hi = chunk.hi.map(Bytes::from);
                let raw = this
                    .mvcc
                    .snapshot_stream_range(this.batch, this.version, lo, hi);
                #[cfg(test)]
                if let Some(lc) = &this.lifecycle {
                    lc.started
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
                this.active.push_back(ChunkSlot {
                    stream: Some(Box::pin(raw)),
                    buffer: std::collections::VecDeque::new(),
                    done: false,
                });
            }
            // Retire EVERY fully drained empty head IN THIS POLL — a child
            // stream that returned `Ready(None)` registered no waker, so the
            // merge must never park with a completed empty head in front
            // (that was the #2200 round-3 no-wake hang: the retirement check
            // used to run only BEFORE the prefetch loop, so a head completing
            // DURING the loop left the poll returning Pending with nobody
            // holding a waker).
            while let Some(head) = this.active.front() {
                if head.done && head.buffer.is_empty() {
                    this.active.pop_front();
                } else {
                    break;
                }
            }
            // If nothing is active here, the top-up above drained `pending`
            // too: the whole scan is genuinely complete. `pending` chunks are
            // ALWAYS started before this point (refill precedes the check),
            // so an empty `active` can no longer hide pending work.
            if this.active.is_empty() {
                return std::task::Poll::Ready(None);
            }
            // Bounded prefetch: advance every active chunk stream, but only
            // while its buffer has room (so a lagging head cannot be starved
            // of memory by a fast later chunk).
            let mut any_pending = false;
            for slot in this.active.iter_mut() {
                while !slot.done && slot.buffer.len() < SCAN_CHUNK_PREFETCH_BATCHES {
                    // `done == false` implies the stream is still present.
                    let stream = slot
                        .stream
                        .as_mut()
                        .expect("active chunk slot must hold its stream");
                    match stream.as_mut().poll_next(cx) {
                        std::task::Poll::Ready(Some(item)) => slot.buffer.push_back(item),
                        std::task::Poll::Ready(None) => {
                            slot.done = true;
                            slot.stream = None;
                            #[cfg(test)]
                            if let Some(lc) = &this.lifecycle {
                                lc.finished
                                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            }
                        }
                        std::task::Poll::Pending => {
                            any_pending = true;
                            break;
                        }
                    }
                }
            }
            // Retire again AFTER the child polls: a head that completed empty
            // DURING this batch of polls must be dropped in the SAME poll, so
            // the next loop turn can refill from `pending` instead of either
            // parking waker-less or ending the scan early.
            while this
                .active
                .front()
                .is_some_and(|head| head.done && head.buffer.is_empty())
            {
                this.active.pop_front();
            }
            // Emit strictly from the head chunk.
            if let Some(item) = this.active.front_mut().and_then(|h| h.buffer.pop_front()) {
                return std::task::Poll::Ready(Some(item));
            }
            // Park ONLY if an actual child poll returned Pending (that poll
            // registered the waker). Otherwise the loop just retired at least
            // one completed empty head (or emptied `active`), so continuing
            // here strictly progresses (retire / refill / emit) and can never
            // spin: completed empty heads are consumed before `pending` runs
            // out, and `Ready(None)` is deferred until `pending` is drained.
            if any_pending {
                return std::task::Poll::Pending;
            }
        }
    }
}

impl Drop for ChunkedSnapshotScan {
    fn drop(&mut self) {
        // Test-only lifecycle accounting: dropping the merge (cancellation or
        // natural end while some slot is still mid-chunk) finishes every
        // not-yet-exhausted chunk stream with it — composed streams, nothing
        // detached. After this runs, `started == finished` holds exactly.
        #[cfg(test)]
        if let Some(lc) = &self.lifecycle {
            let unfinished = self.active.iter().filter(|s| !s.done).count();
            lc.finished
                .fetch_add(unfinished, std::sync::atomic::Ordering::Relaxed);
        }
    }
}
