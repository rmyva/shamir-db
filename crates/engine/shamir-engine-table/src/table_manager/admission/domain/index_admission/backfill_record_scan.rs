//! Task #2202 — bounded, tunable parallel record scan for index backfills.
//!
//! Every CREATE INDEX family (regular, unique, sorted, index2, the online
//! RFC-v3 Phase A scan) backfills by streaming the table's records. Before
//! this module each family drove its own serial `list_stream` /
//! `snapshot_stream` cursor. This module centralizes the scan source:
//! [`TableManager::backfill_record_stream`] returns the SAME
//! `DbResult<Vec<(RecordId, RecordCow)>>` batches the serial seam yields, but
//! for a large MVCC-backed table it scans the pinned snapshot through the
//! task-#2200 parallel machinery — `MvccStore::snapshot_stream_range` over
//! contiguous key-range chunks from `shamir_storage::core::range_split`,
//! merged in strict key order by `ChunkedSnapshotScan` (shared chunk queue,
//! bounded active width, drop cancels everything).
//!
//! # Serial fallback (small estimates — same policy as task #2200)
//!
//! The chunked scan is used ONLY when ALL of the following hold:
//!   * an `MvccStore` is attached (non-MVCC tables keep the plain table
//!     stream — there is nothing to range-split);
//!   * the row estimate is at or above
//!     `shamir_tunables::store_defaults::SMALL_TABLE_SCAN_ROW_ESTIMATE`
//!     (the estimate is the cheap record counter, never a full count);
//!   * the history backend scans ranges NATIVELY (a default-range backend
//!     would make every chunk re-read all earlier keys);
//!   * the MVCC overlay is empty (`snapshot_stream_range` resolves overlay
//!     winners correctly, but the #2200 scan keeps the same conservative
//!     gate as `committed_stream_tx`).
//!
//! Otherwise the output is the serial `snapshot_stream` at the same pinned
//! version — byte-identical batches to the pre-#2202 shape.
//!
//! # Version pinning and the in-flight write window
//!
//! `pinned_version == None` pins the scan at `allocated_version()`, as the
//! online build does. The callers (regular fallback, unique, sorted, index2,
//! repair) hold the write barrier + `unique_write_lock`: every row of the
//! table is applied and at or below that version. The committed floor would
//! not do: a pending version of another table holds it back, and a row above
//! it would stay out of the finished index for good.
//! `pinned_version == Some(v)` (the online Phase A scan) keeps the caller's
//! `SnapshotGuard` pin. A row committed AFTER the pin does not appear in the
//! scan; it is accounted by the existing mechanisms — the live write-hook /
//! dirty-set (online path, Phase C catch-up) or the held barrier (all other
//! paths).
//!
//! # Failure and cancellation semantics (unchanged, structurally guaranteed)
//!
//! The chunked merge is a composed stream: NO `tokio::spawn`, no channels of
//! its own. An error inside any chunk surfaces as an `Err` batch; the
//! consuming build loop's `?` stops BEFORE the state flip to `Ready`, and
//! dropping the consumer drops every not-yet-finished chunk stream with it —
//! no spawned async worker survives a failed or cancelled build, and a
//! failed build leaves no Ready index. (The #2200 caveat applies verbatim:
//! after a drop at most one already-running blocking range-read per active
//! chunk may finish after the drop, unconsumed.)
//!
//! # Strict online decode (reviewer finding #3)
//!
//! [`TableManager::backfill_record_stream_strict`] is the twin used by the
//! online Phase B+A backfill: a physical key that is not a 16-byte record id
//! fails the stream with EXACTLY the old error text
//! `Failed to parse RecordId from key` — the fail-closed behavior the old
//! `phase_b_a_backfill` had via `RecordId::try_from_bytes`, which the shared
//! relaxed `Table::decode_raw_batch` decode silently skips past. Every other
//! caller keeps the relaxed decode.
//!
//! # Residual blocking-pool work on cancellation (reviewer finding #4)
//!
//! On a dropped consumer at most one already-running `spawn_blocking`
//! range-read per active chunk can outlive the dropped stream. That closure
//! is provably read-only: Fjall's `spawn_blocking` read closure (Fjall
//! source lines 218–240) only reads `keyspace.range`, constructs a `Vec`,
//! and returns — no mutation of the keyspace or any other state — so a
//! late, unconsumed batch is dropped memory with no persistent effect.

use super::accessors::chunked_snapshot_scan::ChunkedSnapshotScan;
use crate::record_cow::RecordCow;
use crate::support::model::table::Table;
use crate::table_manager::TableManager;
use futures::StreamExt;
use shamir_storage::error::DbResult;
use shamir_types::types::record_id::RecordId;

/// Backfill record-batch stream: the item type every family's backfill loop
/// already consumes (`TableManager::list_stream`'s shape).
type BackfillStream<'a> = std::pin::Pin<
    Box<dyn futures::Stream<Item = DbResult<Vec<(RecordId, RecordCow)>>> + Send + 'a>,
>;

/// Test-only seam (#2202): when `true`, the small-estimate serial fallback is
/// skipped so tests can drive the parallel chunked branch with a handful of
/// rows (Windows CI budget: no fresh-store matrices with thousands of rows).
/// The native-range-scan and empty-overlay gates still apply — the seam only
/// lifts the SIZE gate. `#[cfg(test)]`-only, zero production cost; tests that
/// touch it are `#[serial_test::serial]` (crate-global state).
#[cfg(test)]
pub(crate) static TEST_FORCE_PARALLEL_BACKFILL: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

impl TableManager {
    /// The backfill record scan shared by every CREATE INDEX family.
    ///
    /// * `batch_size` — rows per batch (callers pass their existing value,
    ///   `1000`).
    /// * `pinned_version` — `Some(v)` pins the scan at that MVCC version
    ///   (the online Phase A build's `SnapshotGuard` pin); `None` reads every
    ///   applied row, visible yet or not, for a caller that holds writers
    ///   out. Non-MVCC tables ignore the pin and yield the plain table
    ///   stream.
    ///
    /// See the module docs for the fallback gates, pin semantics and the
    /// failure/cancellation contract.
    pub(crate) fn backfill_record_stream<'a>(
        &'a self,
        batch_size: usize,
        pinned_version: Option<u64>,
    ) -> BackfillStream<'a> {
        self.backfill_record_stream_decoded(batch_size, pinned_version, false, true)
    }

    /// Every applied row, visible yet or not, for a caller that makes no
    /// postings of them (a count, a check): the WAL is not synced on the way.
    pub(crate) fn applied_record_stream(&self, batch_size: usize) -> BackfillStream<'_> {
        self.backfill_record_stream_decoded(batch_size, None, false, false)
    }

    /// Strict twin ([`Self::backfill_record_stream`]) used ONLY by the
    /// online Phase B+A backfill: identical branch selection and batches,
    /// but a physical key that is not a 16-byte record id fails the stream
    /// with exactly `Failed to parse RecordId from key` (see the module
    /// docs). All other callers keep the relaxed decode.
    pub(crate) fn backfill_record_stream_strict<'a>(
        &'a self,
        batch_size: usize,
        pinned_version: Option<u64>,
    ) -> BackfillStream<'a> {
        self.backfill_record_stream_decoded(batch_size, pinned_version, true, true)
    }

    fn backfill_record_stream_decoded<'a>(
        &'a self,
        batch_size: usize,
        pinned_version: Option<u64>,
        strict_key_decode: bool,
        for_postings: bool,
    ) -> BackfillStream<'a> {
        if let Err(error) = self.ensure_repo_readable() {
            return Box::pin(futures::stream::once(async move { Err(error) }));
        }
        let Some(mvcc) = self.mvcc_store_ref() else {
            // Non-MVCC table: nothing to range-split — the plain serial
            // table stream, unchanged.
            let s: BackfillStream<'a> = Box::pin(self.table.list_stream(batch_size));
            return s;
        };
        let mvcc = std::sync::Arc::clone(mvcc);
        // ONE pin resolved lazily in the stream body (sync fn — the row-count
        // await must not run before `async_stream!`), exactly like
        // `committed_stream_tx`'s estimate/fallback selection.
        Box::pin(async_stream::stream! {
            // The raw counter: this runs under the write barrier.
            let estimate = self.counter.get().await.unwrap_or(0);
            let pin = pinned_version.unwrap_or_else(|| mvcc.allocated_version());
            #[cfg(test)]
            let force_parallel =
                TEST_FORCE_PARALLEL_BACKFILL.load(std::sync::atomic::Ordering::Relaxed);
            #[cfg(not(test))]
            let force_parallel = false;
            let small = estimate < shamir_tunables::store_defaults::SMALL_TABLE_SCAN_ROW_ESTIMATE;
            let chunkable =
                mvcc.supports_native_range_scan() && mvcc.overlay_len() == 0;
            let source: BackfillStream<'a> = if chunkable && (force_parallel || !small) {
                // Task #2202 — parallel chunked scan at the SAME pin the
                // serial scan uses; `split_over` reuses the #2200 splitter,
                // shared chunk queue and ordered bounded merge (drop cancels).
                Box::pin(decode_record_batches(
                    ChunkedSnapshotScan::split_over(
                        mvcc,
                        batch_size,
                        pin,
                        estimate,
                        shamir_tunables::store_defaults::MAX_SCAN_WORKERS,
                    )
                    .await,
                    strict_key_decode,
                ))
            } else {
                // Serial fallback: the pinned snapshot stream.
                Box::pin(decode_record_batches(
                    mvcc.snapshot_stream(batch_size, pin),
                    strict_key_decode,
                ))
            };
            futures::pin_mut!(source);
            while let Some(batch) = source.next().await {
                // A row may be only in the page cache yet: its WAL frame goes
                // to disk before postings are made of it.
                if for_postings {
                    if let Err(e) = self.write_domain.sync_wal().await {
                        yield Err(e);
                        return;
                    }
                }
                yield batch;
            }
        })
    }
}

/// Decode raw `(key, value)` byte batches into the `RecordCow` batches the
/// backfill loops consume — the SAME `Table::decode_raw_batch` one-decode
/// implementation `TableManager::list_stream` uses (no copy-paste drift).
fn decode_record_batches(
    raw: impl futures::Stream<Item = DbResult<Vec<(bytes::Bytes, bytes::Bytes)>>> + Send,
    strict_key_decode: bool,
) -> impl futures::Stream<Item = DbResult<Vec<(RecordId, RecordCow)>>> + Send {
    async_stream::stream! {
        futures::pin_mut!(raw);
        while let Some(batch) = raw.next().await {
            match batch {
                Ok(bytes) => {
                    let decoded = if strict_key_decode {
                        decode_raw_batch_strict_keys(bytes)
                    } else {
                        // Relaxed: `Table::decode_raw_batch` yields zero or
                        // one decoded batch — take it as this batch's
                        // `DbResult<Vec<Row>>`, empty for a `None`.
                        match Table::decode_raw_batch(bytes).next() {
                            Some(decoded) => decoded,
                            None => Ok(Vec::new()),
                        }
                    };
                    if decoded.is_err() {
                        // A strict decode failure ends the stream: the
                        // online backfill consumer applies `?` and stops
                        // before any state flip.
                        yield decoded;
                        return;
                    }
                    yield decoded;
                }
                Err(e) => {
                    yield Err(e);
                    return;
                }
            }
        }
    }
}

/// Strict key decode for the online Phase B+A backfill: a physical key that
/// is not a 16-byte record id fails with EXACTLY the error text the old
/// `phase_b_a_backfill` produced via `RecordId::try_from_bytes` —
/// `Failed to parse RecordId from key` (never the key bytes). Valid rows in
/// one raw storage batch are collected and yielded TOGETHER as one decoded
/// batch (the old online Phase A shape); a malformed key yields the error
/// immediately so no partial batch reaches the posting writes. Value bytes
/// stay borrowed; the caller decodes them as before.
fn decode_raw_batch_strict_keys(
    batch_bytes: Vec<(bytes::Bytes, bytes::Bytes)>,
) -> DbResult<Vec<(RecordId, RecordCow)>> {
    batch_bytes
        .into_iter()
        .map(|(key_bytes, value_bytes)| {
            RecordId::try_from_bytes(&key_bytes)
                .map(|id| (id, RecordCow::Borrowed(value_bytes)))
                .ok_or_else(|| {
                    shamir_storage::error::DbError::Internal(
                        "Failed to parse RecordId from key".to_string(),
                    )
                })
        })
        .collect()
}
