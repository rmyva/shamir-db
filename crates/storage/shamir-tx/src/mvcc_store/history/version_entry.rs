use super::super::MvccStore;

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::version_codec::encode_version_key;
use bytes::Bytes;
use futures::{StreamExt, TryStreamExt};
use shamir_storage::error::DbError;
use shamir_storage::types::RecordKey;
use shamir_storage::types::Store;

use crate::repo_tx_gate::SnapshotGuard;
use crate::version_codec::decode_version_key;

/// T4-history: one row in a key's version timeline.
///
/// Returned by [`MvccStore::history_of`]. `version` is the monotonic
/// commit version assigned by `RepoTxGate`; `value` is the value at that
/// version, resolved from the version history log and production overlay;
/// `ts_millis` is the per-version commit timestamp, or `None` if it is missing
/// or malformed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionEntry {
    /// Monotonic commit version assigned by `RepoTxGate::assign_next_version`.
    pub version: u64,
    /// The value bytes current at `version` (MessagePack-encoded
    /// `InnerValue` for record keys, raw user bytes otherwise).
    pub value: Bytes,
    /// Commit timestamp in milliseconds since UNIX_EPOCH, or `None` when it
    /// is absent or malformed in the history store.
    pub ts_millis: Option<u64>,
}

/// One `current_stream` output batch (raw `(key, value)` pairs).
pub(crate) type LogBatch = DbResult<Vec<(Bytes, Bytes)>>;
/// A boxed, `Unpin`, `Send` stream of log batches — the inner stream the
/// group-by drains.
pub(crate) type BoxedLogStream = std::pin::Pin<Box<dyn futures::Stream<Item = LogBatch> + Send>>;

/// P1b: per-key overlay winner `≤ floor`, materialised at stream-open.
/// `key → (version, value)`; tombstone value is empty `Bytes`. The merge
/// consumes entries from this map as history keys are flushed, and emits the
/// leftover (overlay-only) keys at stream end. Key-ordered: removal by key
/// and removal of the smallest key are both O(log N), so a scan over a large
/// undrained overlay (a bulk load the drainer has not caught up with) stays
/// linear instead of paying an O(N) shift per history row.
pub(crate) type OverlayWinners = BTreeMap<Bytes, (u64, Bytes)>;

use shamir_storage::error::DbResult;

/// Task #2200 — half-open decoded-record-key range `[lo, hi)` bounding a
/// snapshot stream (`None` = unbounded on that side). See
/// [`MvccStore::snapshot_stream_range`](super::super::MvccStore::snapshot_stream_range).
#[derive(Debug, Clone)]
pub(crate) struct ChunkBounds {
    /// Inclusive lower bound on the decoded record key.
    pub(crate) lo: Option<Bytes>,
    /// Exclusive upper bound on the decoded record key.
    pub(crate) hi: Option<Bytes>,
    /// #2200 range-output ordering: when `true`, the stream MUST emit keys in
    /// ascending order — unmatched overlay winners are emitted before the
    /// history key they sort below (and the remainder at history end) instead
    /// of being deferred to a post-history drain. Set by every constructor:
    /// [`ChunkBounds::unbounded`](Self::unbounded) (the serial streams) and
    /// [`ChunkBounds::bounded`](Self::bounded) (`snapshot_stream_range`), so
    /// every snapshot stream is ascending in key order.
    pub(crate) range_order: bool,
}

impl ChunkBounds {
    /// The whole key space — the bound of every serial stream variant.
    /// `range_order` is `true`: overlay-only winners are interleaved at
    /// their key position, so the output is ascending (a table-level tx
    /// scan merges the staged overlay into it assuming ascending input).
    pub(crate) fn unbounded() -> Self {
        Self {
            lo: None,
            hi: None,
            range_order: true,
        }
    }

    /// A bounded range chunk (`snapshot_stream_range`). Sets `range_order`
    /// so each chunk's output is ascending in key order.
    pub(crate) fn bounded(lo: Option<Bytes>, hi: Option<Bytes>) -> Self {
        Self {
            lo,
            hi,
            range_order: true,
        }
    }

    /// Pure predicate: is `key` inside `[lo, hi)`?
    pub(super) fn contains(&self, key: &[u8]) -> bool {
        self.lo.as_deref().is_none_or(|lo| lo <= key)
            && self.hi.as_deref().is_none_or(|hi| key < hi)
    }
}

/// Private finalization state bundle for [`StreamingGroupByState::finish_history`]:
/// the group-by fields (plus their outputs) that end-of-history finalization
/// consumes. Closely coupled with `StreamingGroupByState`.
struct FinishHistory {
    /// Overlay winners still unmatched (mutated by the flush/drain).
    overlay: OverlayWinners,
    /// The in-flight group being accumulated (already `take()`n by the
    /// caller when the history stream ended naturally).
    cur_key: Option<Bytes>,
    last_val: Option<Bytes>,
    /// Highest history version accumulated for `cur_key`.
    last_ver: u64,
    /// Output batch being built (flushed in place).
    out_batch: Vec<(Bytes, Bytes)>,
    batch_size: usize,
    /// CR-B1: see `Start::include_tombstones`.
    include_tombstones: bool,
    /// #2200: range-output ordering mode (see `ChunkBounds::range_order`).
    range_order: bool,
}

/// One step of the `unfold` driving `current_stream`: an emitted batch (or
/// error) paired with the next [`StreamingGroupByState`], or `None` when the
/// stream is exhausted.
type GroupByStep = Option<(Result<Vec<(Bytes, Bytes)>, DbError>, StreamingGroupByState)>;

/// Streaming group-by state for `current_stream`. The version history log is
/// key-major and version-ascending within each key; this state tracks the
/// last (highest) version per key and emits the current value once all
/// versions of a key have been seen.
/// `floor` caps visible versions. The overlay winner is merged with each key's
/// durable versions (newer wins; tombstones suppress); overlay-only keys are
/// interleaved at their key position (ascending output).
pub(crate) enum StreamingGroupByState {
    Start {
        history: Arc<dyn Store>,
        batch_size: usize,
        /// The reader-visible floor; versions above it are excluded.
        floor: u64,
        /// Overlay winners `≤ floor` to merge with durable history results.
        overlay: OverlayWinners,
        /// CR-B1: when `true`, a tombstoned winner is emitted (empty value)
        /// instead of being suppressed. Used ONLY by
        /// `current_stream_with_tombstones` — `current_stream` itself always
        /// passes `false`, preserving its existing CURRENT-state semantics
        /// for every other caller.
        include_tombstones: bool,
        /// Task #2200: half-open record-key range restriction. `lo` bounds
        /// the history scan's physical start; `hi` stops the scan at the
        /// first decoded key outside the range; overlay winners are
        /// pre-filtered at stream-open.
        bounds: ChunkBounds,
    },
    Streaming {
        stream: BoxedLogStream,
        batch_size: usize,
        /// The reader-visible floor; versions above it are excluded.
        floor: u64,
        /// Overlay winners that have not matched a durable history key.
        overlay: OverlayWinners,
        /// `(original_key_bytes, last_value)` — the group being accumulated.
        cur_key: Option<Bytes>,
        last_val: Option<Bytes>,
        /// Highest history version accumulated for `cur_key` (for the
        /// overlay-vs-history version comparison on flush).
        last_ver: u64,
        /// Output batch being built.
        out_batch: Vec<(Bytes, Bytes)>,
        /// CR-B1: see `Start::include_tombstones`.
        include_tombstones: bool,
        /// Task #2200: exclusive upper bound on decoded record keys — the
        /// scan finishes (like a natural stream end) at the first key
        /// outside the range. See `snapshot_stream_range`'s key-space
        /// note for the fixed-length ordering assumption this relies on.
        hi: Option<Bytes>,
        /// #2200: range-output ordering mode (see `ChunkBounds::range_order`)
        /// — emit unmatched overlay winners before the history key they sort
        /// below instead of deferring them to the end drain.
        range_order: bool,
    },
    /// P1b: history stream exhausted — drain the leftover overlay-only keys
    /// (those never matched by a history key) in batches.
    DrainOverlay {
        batch_size: usize,
        /// Leftover overlay winners as a stack (popped to emit).
        leftover: Vec<(Bytes, (u64, Bytes))>,
        /// CR-B1: see `Start::include_tombstones`.
        include_tombstones: bool,
    },
    Done,
}

impl StreamingGroupByState {
    /// P1b: merge a flushed history group `(key, hist_ver, hist_val)` with its
    /// overlay winner (if present), pushing the survivor onto `out_batch`.
    /// Removes the consumed key from `overlay`. Tombstone (empty) survivors
    /// are suppressed UNLESS `include_tombstones` is `true` (CR-B1:
    /// `current_stream_with_tombstones`'s enumeration — the winner is emitted
    /// regardless, so a caller like `read_as_of` still gets a `get_at`
    /// attempt for a since-deleted key).
    fn flush_group(
        overlay: &mut OverlayWinners,
        out_batch: &mut Vec<(Bytes, Bytes)>,
        key: Bytes,
        hist_ver: u64,
        hist_val: Bytes,
        include_tombstones: bool,
    ) {
        // Remaining keys stay (key-ordered) for the overlay-only drain.
        let winner = match overlay.remove(&key) {
            // Overlay version strictly newer than history → overlay wins.
            // Versions are globally unique so equality never occurs; if it did,
            // the values are identical (WAL determinism), so either is correct.
            Some((ov_ver, ov_val)) if ov_ver > hist_ver => ov_val,
            // History newer (or overlay absent for this key) → history wins.
            _ => hist_val,
        };
        if include_tombstones || !winner.is_empty() {
            out_batch.push((key, winner));
        }
    }

    fn emit_overlay_below(
        overlay: &mut OverlayWinners,
        out_batch: &mut Vec<(Bytes, Bytes)>,
        bound: Option<&[u8]>,
        include_tombstones: bool,
    ) {
        // `overlay` is key-ordered: the entries below `bound` are exactly a
        // leading run, popped one by one in O(log N) each.
        while let Some(first) = overlay.first_entry() {
            if bound.is_some_and(|b| first.key().as_ref() >= b) {
                return;
            }
            let (key, (_ver, val)) = first.remove_entry();
            if include_tombstones || !val.is_empty() {
                out_batch.push((key, val));
            }
        }
    }

    /// Drain log batches through the group-by, emitting whenever the
    /// output batch reaches `batch_size`, the stream ends, or the scan hits
    /// the chunk's exclusive `hi` bound (task #2200).
    /// Returns `Option<(Item, NextState)>` for `futures::stream::unfold`.
    pub(crate) async fn drain_and_emit(self) -> GroupByStep {
        // Pull the streaming fields out; re-pack on return.
        let (
            stream,
            batch_size,
            floor,
            mut overlay,
            mut cur_key,
            mut last_val,
            mut last_ver,
            mut out_batch,
            include_tombstones,
            hi,
            range_order,
        ) = match self {
            StreamingGroupByState::Streaming {
                stream,
                batch_size,
                floor,
                overlay,
                cur_key,
                last_val,
                last_ver,
                out_batch,
                include_tombstones,
                hi,
                range_order,
            } => (
                stream,
                batch_size,
                floor,
                overlay,
                cur_key,
                last_val,
                last_ver,
                out_batch,
                include_tombstones,
                hi,
                range_order,
            ),
            // P1b: overlay-only drain phase.
            StreamingGroupByState::DrainOverlay {
                batch_size,
                leftover,
                include_tombstones,
            } => return Self::drain_overlay(batch_size, leftover, include_tombstones),
            _ => return None,
        };
        let mut stream = stream;
        loop {
            match stream.next().await {
                Some(Ok(batch)) => {
                    for (phys_key, val) in batch {
                        if let Some((orig, v)) = decode_version_key(&phys_key) {
                            // Task #2200: exclusive upper chunk bound. For
                            // fixed-length keys, keys arrive in ascending
                            // decoded order (see `snapshot_stream_range`'s
                            // key-space note), so the FIRST
                            // key at/after `hi` ends the history scan exactly
                            // like a natural stream end; everything after it
                            // in this physical batch is outside the range too.
                            if hi.as_deref().is_some_and(|h| orig >= h) {
                                return Self::finish_history(FinishHistory {
                                    overlay,
                                    cur_key,
                                    last_val,
                                    last_ver,
                                    out_batch,
                                    batch_size,
                                    include_tombstones,
                                    range_order,
                                });
                            }
                            // R3 + I3: skip versions above the committed floor.
                            // No floor==0 exemption: versions start at 1, so a
                            // floor of 0 means nothing is published yet —
                            // materialized-but-unpublished rows (follower
                            // receipt materialize→publish window) must stay
                            // invisible to the stream.
                            if v > floor {
                                continue;
                            }
                            let orig_bytes = Bytes::copy_from_slice(orig);
                            if cur_key.as_deref() != Some(orig) {
                                // Flush previous group (overlay-merged).
                                if let (Some(ck), Some(lv)) = (cur_key.take(), last_val.take()) {
                                    Self::flush_group(
                                        &mut overlay,
                                        &mut out_batch,
                                        ck,
                                        last_ver,
                                        lv,
                                        include_tombstones,
                                    );
                                }
                                // #2200 range-order: overlay-only keys sorting
                                // strictly below the group now starting are
                                // emitted HERE, between the previous history
                                // group and this one, so per-chunk output is
                                // globally ascending (across batch cutoffs
                                // too — the unemitted winners stay in
                                // `overlay` and are retried on the next
                                // flush point).
                                if range_order {
                                    Self::emit_overlay_below(
                                        &mut overlay,
                                        &mut out_batch,
                                        Some(orig),
                                        include_tombstones,
                                    );
                                }
                                cur_key = Some(orig_bytes);
                            }
                            last_val = Some(val);
                            last_ver = v;
                        }
                        // ts-keys and non-version keys are silently skipped.
                    }
                    if out_batch.len() >= batch_size {
                        let emit = std::mem::take(&mut out_batch);
                        return Some((
                            Ok(emit),
                            StreamingGroupByState::Streaming {
                                stream,
                                batch_size,
                                floor,
                                overlay,
                                cur_key,
                                last_val,
                                last_ver,
                                out_batch,
                                include_tombstones,
                                hi,
                                range_order,
                            },
                        ));
                    }
                }
                Some(Err(e)) => {
                    return Some((
                        Err(e),
                        StreamingGroupByState::Streaming {
                            stream,
                            batch_size,
                            floor,
                            overlay,
                            cur_key,
                            last_val,
                            last_ver,
                            out_batch,
                            include_tombstones,
                            hi,
                            range_order,
                        },
                    ))
                }
                None => {
                    // History stream ended — flush the final group and drain
                    // the overlay-only leftovers (shared with the #2200 `hi`
                    // early stop).
                    return Self::finish_history(FinishHistory {
                        overlay,
                        cur_key: cur_key.take(),
                        last_val: last_val.take(),
                        last_ver,
                        out_batch,
                        batch_size,
                        include_tombstones,
                        range_order,
                    });
                }
            }
        }
    }

    /// Shared end-of-history finisher behind the natural stream end and the
    /// task #2200 `hi`-bound early stop: flush the final in-flight group,
    /// collect overlay-only leftovers, and hand them to the drain phase.
    fn finish_history(
        FinishHistory {
            mut overlay,
            cur_key,
            last_val,
            last_ver,
            out_batch,
            batch_size,
            include_tombstones,
            range_order,
        }: FinishHistory,
    ) -> GroupByStep {
        let mut out_batch = out_batch;
        if let (Some(ck), Some(lv)) = (cur_key, last_val) {
            Self::flush_group(
                &mut overlay,
                &mut out_batch,
                ck,
                last_ver,
                lv,
                include_tombstones,
            );
        }
        // #2200 range-order: every remaining overlay winner sorts strictly
        // above the last flushed history key, so emitting them all here (in
        // ascending order) keeps the chunk output ascending. The drain phase
        // below then sees an empty `overlay` and yields `Done`.
        if range_order {
            Self::emit_overlay_below(&mut overlay, &mut out_batch, None, include_tombstones);
        }
        // P1b: leftover overlay keys never matched a history key →
        // overlay-only. Emit non-tombstone ones in the drain phase
        // (unless `include_tombstones`).
        //
        // #2200 ORDERING FIX: `drain_overlay` pops from the END of the
        // leftover stack, so the stack is REVERSED here to make the emitted
        // sequence ASCENDING in key order. Previously the leftovers were
        // emitted in DESCENDING key order — inconsistent with the documented
        // ascending-order guarantee of every stream (the history portion of
        // the SAME stream was ascending), and it made a chunk-split parallel
        // scan non-equivalent to the serial scan (per-chunk descending runs
        // concatenated by ascending chunk boundaries do not compose into the
        // serial global order). The overlay map is key-ordered, so
        // `leftover` is ascending; REVERSING it makes `pop()` emit ascending.
        let mut leftover: Vec<(Bytes, (u64, Bytes))> = overlay.into_iter().collect();
        leftover.reverse();
        if out_batch.is_empty() {
            // Nothing from history this round — go straight to the
            // overlay drain (which may itself yield None when empty).
            return Self::drain_overlay(batch_size, leftover, include_tombstones);
        }
        let emit: Vec<_> = out_batch;
        if leftover.is_empty() {
            return Some((Ok(emit), StreamingGroupByState::Done));
        }
        Some((
            Ok(emit),
            StreamingGroupByState::DrainOverlay {
                batch_size,
                leftover,
                include_tombstones,
            },
        ))
    }

    /// P1b: emit a batch of leftover overlay-only keys, returning the next
    /// `DrainOverlay`/`Done` state. Tombstone (empty) leftovers are skipped
    /// UNLESS `include_tombstones` is `true` (CR-B1). Yields `None` when no
    /// leftovers remain to emit. The leftover stack is passed REVERSED
    /// (descending) so `pop()` emits ASCENDING key order (#2200 fix — see
    /// `finish_history` for why the input is ascending before the reverse).
    fn drain_overlay(
        batch_size: usize,
        mut leftover: Vec<(Bytes, (u64, Bytes))>,
        include_tombstones: bool,
    ) -> GroupByStep {
        let mut out: Vec<(Bytes, Bytes)> = Vec::new();
        while let Some((key, (_ver, val))) = leftover.pop() {
            if include_tombstones || !val.is_empty() {
                out.push((key, val));
            }
            if out.len() >= batch_size.max(1) {
                return Some((
                    Ok(out),
                    StreamingGroupByState::DrainOverlay {
                        batch_size,
                        leftover,
                        include_tombstones,
                    },
                ));
            }
        }
        if out.is_empty() {
            None
        } else {
            Some((Ok(out), StreamingGroupByState::Done))
        }
    }
}

impl MvccStore {
    /// C2: return the current value, or `None` for tombstones and absent keys.
    /// Cold-start: when the cell is absent (`current_version == 0`), scans the log for the latest version
    /// via `seek_latest_published`, bounded at the published floor ONLY while
    /// the receipt's materialize→publish window is open (see the cold-path
    /// comment in [`get_current_bytes`](Self::get_current_bytes)).
    ///
    /// R3 — MVCC pre-floor: reads are capped at the committed floor
    /// (`gate.last_committed()`). Versions above the floor are not yet
    /// visible. Under sequential commits this is always equal to the
    /// cell's latest version, so semantics are unchanged today; once P2b
    /// lands (out-of-order materialize) this prevents observing
    /// uncommitted versions.
    ///
    /// Accepts an owned [`RecordKey`] for the keyed call convention.
    /// Delegates to [`get_current_bytes`](Self::get_current_bytes) — prefer
    /// that borrowing method on hot paths where only a `&[u8]` is in hand.
    pub async fn get_current(&self, key: RecordKey) -> DbResult<Option<Bytes>> {
        self.get_current_bytes(&key).await
    }

    /// Zero-alloc point-read: identical semantics to [`get_current`] but
    /// accepts a borrowed `&[u8]` key, avoiding the 16-byte heap copy
    /// that `Bytes::copy_from_slice` would incur on every call.
    pub async fn get_current_bytes(&self, key: &[u8]) -> DbResult<Option<Bytes>> {
        let floor = self.inner.gate.last_committed();
        let cur_v = self.current_version(key);
        let v = if cur_v > 0 {
            cur_v
        } else {
            // Cold-start: the cell is absent. The history scan resolves the
            // key's latest version; an overlay-only key (committed but not
            // yet drained) is invisible to that scan. P1b: also consult the
            // overlay so an overlay-only key is found.
            //
            // Receipt-native mode caps history only while allocated versions
            // are ahead of the published floor; legacy mode keeps the
            // unbounded cold seek.
            let watermark = self.inner.gate.version_allocation_high_water_mark();
            let bounded = self.inner.gate.receipt_native_visibility_enabled() && watermark > floor;
            let hist_cap = if bounded { floor } else { u64::MAX };
            let ov_cap = if bounded || floor > 0 {
                floor
            } else {
                u64::MAX
            };
            let hist_v = self.seek_latest_published(key, hist_cap).await?;
            let ov_v = self
                .inner
                .overlay
                .newest_visible(key, ov_cap)
                .map(|(ver, _)| ver);
            // Cold path: `seed_version` takes an owned `RecordKey`. Build it
            // inline from the borrowed slice (alloc-free for the ≤23-byte
            // `RecordId` shape). This only happens on cold-start (cell absent),
            // rare on the hot read path.
            match (hist_v, ov_v) {
                (Some(h), Some(o)) => {
                    // The cell names the newest version: seeded with an older
                    // one it would hide the overlay from the next read.
                    if h >= o {
                        self.seed_version(RecordKey::from_slice(key), h).await;
                    }
                    h.max(o)
                }
                (Some(h), None) => {
                    self.seed_version(RecordKey::from_slice(key), h).await;
                    h
                }
                // Overlay-only key: no durable history yet. Do NOT seed the
                // cell (no durable version to anchor); resolve through the
                // overlay-aware floor read below.
                (None, Some(o)) => o,
                (None, None) => return Ok(None),
            }
        };
        // R3: if the committed floor is non-zero (gate initialized) and the
        // resolved version exceeds it, fall back to snapshot read at the
        // floor (range-scan for newest <= floor — overlay-aware via
        // resolve_read). Floor == 0 means bootstrap / recovery — no
        // visibility restriction applied (master semantics; in the bounded
        // receipt window the scan caps below the floor anyway, so the extra
        // conjunct never changes the outcome there).
        if floor > 0 && v > floor {
            return self.get_at(key, floor).await;
        }
        // P1b: overlay-probe BEFORE the durable log for the exact `(key, v)`.
        // A hit (tombstone → None, value → Some) short-circuits; a miss falls
        // through to history (always so in P1b — overlay is empty).
        if let Some(val) = self.inner.overlay.get(key, v) {
            return Ok(if val.is_empty() { None } else { Some(val) });
        }
        match self
            .inner
            .history
            .get(encode_version_key(key, v).into())
            .await
        {
            Ok(val) if val.is_empty() => Ok(None),
            Ok(val) => Ok(Some(val)),
            // RV-TX-2CB455A7: the cell version is an upper bound — an exact
            // miss means the version was attempted and aborted. Fall back
            // below it instead of masking the prior committed value.
            Err(DbError::NotFound(_)) if v > 0 => self.resolve_read(key, floor.min(v - 1), 0).await,
            Err(DbError::NotFound(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// C2: stream current values from the key-major history log and visible
    /// overlay. The group-by tracks the highest version per key. Tombstones
    /// are suppressed; rows are emitted in batches of `batch`.
    ///
    /// R3 — MVCC pre-floor: versions above `gate.last_committed()` are
    /// excluded from the group-by. The per-entry check is inlined into the
    /// existing scan loop (one comparison per decoded entry — no second pass).
    pub fn current_stream(
        &self,
        batch: usize,
    ) -> impl futures::Stream<Item = DbResult<Vec<(Bytes, Bytes)>>> + Send {
        self.current_stream_impl(batch, false)
    }

    /// CR-B1 (#767): like [`current_stream`](Self::current_stream), but a
    /// tombstoned CURRENT winner is emitted (with an empty value) instead of
    /// being suppressed.
    ///
    /// Used ONLY by `TableManager::list_stream_with_tombstones`, in turn used
    /// ONLY by `read_as_of`'s enumeration. Every other caller of the
    /// tombstone-suppressing `current_stream` (`table_manager_sorted_index.rs`,
    /// the normal
    /// `Latest` read path) is unaffected — they keep calling `current_stream`
    /// unchanged.
    ///
    /// Why this is needed: a cursor's / `AsOf` read's pinned MVCC snapshot
    /// version can be OLDER than a concurrent DELETE that has since made a
    /// key's CURRENT winner a tombstone. `current_stream`'s enumeration
    /// suppresses that key entirely, so `read_as_of` never even attempts a
    /// `get_at(id, pinned_version)` call for it — the pre-delete value the
    /// pinned snapshot should still see silently vanishes. Emitting the
    /// tombstone here just means more ids get a `get_at` attempt in
    /// `read_as_of`'s loop; `get_at` itself already correctly resolves each
    /// id at the pinned version regardless of the key's CURRENT state.
    pub fn current_stream_with_tombstones(
        &self,
        batch: usize,
    ) -> impl futures::Stream<Item = DbResult<Vec<(Bytes, Bytes)>>> + Send {
        self.current_stream_impl(batch, true)
    }

    /// Version-pinned stream: yield all `(key, value)` pairs visible at
    /// `at_version`. Tombstones (empty value) are suppressed — this is the
    /// correct default for Phase A backfill (online CREATE INDEX) where rows
    /// deleted at or before the pinned version must NOT produce a posting.
    ///
    /// Behaves like [`current_stream`](Self::current_stream) but pins the scan
    /// at an explicit version rather than `gate.last_committed()`. The pinned
    /// version is captured at stream-open time and used to filter both history
    /// and overlay entries (newest version ≤ at_version is visible).
    ///
    /// Emits in batches of `batch`.
    pub fn snapshot_stream(
        &self,
        batch: usize,
        at_version: u64,
    ) -> impl futures::Stream<Item = DbResult<Vec<(Bytes, Bytes)>>> + Send {
        let pin = self.inner.gate.pin_scan(|| at_version);
        self.snapshot_stream_impl(batch, pin, false, ChunkBounds::unbounded())
    }

    /// Task #2200 — range-bounded twin of
    /// [`snapshot_stream`](Self::snapshot_stream): the same version-pinned
    /// scan restricted to the half-open record-key range
    /// `[lo, hi)` (`None` = unbounded on that side).
    ///
    /// Snapshot-equivalence contract (proven by construction and pinned by
    /// `mvcc_store::tests::read_tests::range_stream_tests`): the winner of
    /// every key inside the range is resolved at the SAME `at_version` floor
    /// exactly as the unbounded scan resolves it, and the chunk streams of a
    /// contiguous split (`shamir_storage::core::range_split`) concatenated in
    /// key order yield the same key/value sequence as the unbounded stream —
    /// keys outside `[lo, hi)` are skipped, never re-resolved differently.
    /// The bound filter is a pure predicate on the DECODED record key, so it
    /// cannot change any key's winner.
    ///
    /// # Output ordering (#2200)
    ///
    /// Every chunk's output is in ASCENDING key order: overlay-only winners
    /// sorting before/between/after history keys are interleaved at their
    /// key position (see `ChunkBounds::range_order` / `emit_overlay_below`),
    /// so chunks of a contiguous split concatenated in increasing range
    /// order form an ascending sequence — the same ascending order the
    /// unbounded serial `snapshot_stream` emits.
    ///
    /// # Key-space assumption
    ///
    /// The history log is scanned from the inclusive physical start bound
    /// `encode_version_key(lo, 0)` and the scan STOPS at the first decoded
    /// key `>= hi`. Ascending physical order implies ascending decoded key
    /// order only for FIXED-LENGTH keys (record keys are 16-byte `RecordId`s
    /// — the documented grammar in `version_codec` allows variable-length
    /// keys to prefix-collide; record-key streams never do).
    pub fn snapshot_stream_range(
        &self,
        batch: usize,
        at_version: u64,
        lo: Option<Bytes>,
        hi: Option<Bytes>,
    ) -> impl futures::Stream<Item = DbResult<Vec<(Bytes, Bytes)>>> + Send {
        let pin = self.inner.gate.pin_scan(|| at_version);
        self.snapshot_stream_impl(batch, pin, false, ChunkBounds::bounded(lo, hi))
    }

    /// Shared implementation behind [`current_stream`](Self::current_stream)
    /// and
    /// [`current_stream_with_tombstones`](Self::current_stream_with_tombstones).
    /// `include_tombstones` selects which of the two semantics
    /// `StreamingGroupByState`'s flush points apply — see
    /// `version_entry.rs`'s `flush_group`/`drain_overlay`.
    fn current_stream_impl(
        &self,
        batch: usize,
        include_tombstones: bool,
    ) -> impl futures::Stream<Item = DbResult<Vec<(Bytes, Bytes)>>> + Send {
        let pin = self
            .inner
            .gate
            .pin_scan(|| self.inner.gate.last_committed());
        self.snapshot_stream_impl(batch, pin, include_tombstones, ChunkBounds::unbounded())
    }

    /// Look up the latest committed version for `key` in the in-memory cache.
    /// Returns 0 if the key is not cached (meaning "initial / no version tracked").
    ///
    /// III.2: probes the cache with the raw `&[u8]` — no `Bytes` allocation.
    /// `scc 2.x`'s `HashMap::read<Q>` is bounded by `Q: Equivalent<K> + Hash`
    /// (scc's vendored `equivalent` trait), and scc ships the blanket impl
    /// `impl<Q, K> Equivalent<K> for Q where Q: Eq, K: Borrow<Q>`. Since
    /// `bytes::Bytes: Borrow<[u8]>` and `[u8]: Eq`, `[u8]: Equivalent<Bytes>`
    /// holds, so `&[u8]` is an accepted probe key. The lookup hash matches
    /// because `<Bytes as Hash>` delegates to `self.as_slice().hash(..)`,
    /// i.e. it is byte-identical to `<[u8] as Hash>`. Net effect: the
    /// previous `Bytes::copy_from_slice(key)` heap-alloc+copy on every probe
    /// (one per `get_at`, one per `version_of` read-set entry) is gone.
    pub(crate) fn current_version(&self, key: &[u8]) -> u64 {
        self.inner
            .cells
            .read_sync(key, |_, c| c.version)
            .unwrap_or(0)
    }

    /// TEST-ONLY: evict the key's in-memory cell so the next point read
    /// takes the cold path (`seek_latest_published`). Used by the
    /// cold-branch regression test to force the bounded scan even after a
    /// publish (which seeds the cell). Synchronous `retain_sync` per the
    /// #589 deadlock note in `prune_version_cache`; no production behavior.
    #[cfg(test)]
    pub(crate) fn evict_current_cell_for_test(&self, key: &[u8]) {
        self.inner.cells.retain_sync(|k, _| k.as_slice() != key);
    }

    /// Public accessor: current committed version for `key`, or `0` if
    /// the key has never been written through this store.
    ///
    /// Used by SSI read-set validation (Stage 4.D.5+) — the caller
    /// captures this value when reading inside a tx, then commit re-
    /// queries it to detect "another tx wrote this key since I read".
    pub fn version_of(&self, key: &[u8]) -> u64 {
        self.current_version(key)
    }

    /// Keep the versions that a read beginning now can meet, for
    /// [`version_of_read`](Self::version_of_read).
    pub fn pin_current(&self) -> SnapshotGuard {
        let gate = &self.inner.gate;
        gate.pin_scan(|| gate.last_committed())
    }

    /// The version of the bytes a read returned for `key`: not
    /// [`version_of`](Self::version_of) it, which can be newer. The read began
    /// after `since` was the committed version and was pinned.
    ///
    /// `bytes`: what it returned, needed when the row had a version above
    /// `since` by then. Bytes that no version has are not stored yet: they
    /// count as the row at `since`.
    pub async fn version_of_read(
        &self,
        key: &[u8],
        since: u64,
        bytes: Option<&Bytes>,
    ) -> DbResult<u64> {
        if let Some(bytes) = bytes {
            let versions = self.history_of(key).await?;
            if let Some(read) = versions.iter().rfind(|entry| entry.value == *bytes) {
                return Ok(read.version);
            }
        } else {
            let known = self.current_version(key);
            if known > 0 && known <= since {
                return Ok(known);
            }
        }
        let (version, _) = self.get_at_versioned(key, since).await?;
        if version > 0 {
            // A write compares with the cell, which a row not written since the
            // open does not have.
            self.seed_version(RecordKey::from_slice(key), version).await;
        }
        Ok(version)
    }

    /// The latest version assigned to `key` — or `None` if no write has
    /// touched this key through this store in-process. Used by the index-only
    /// read path to validate a covering posting: a posting whose embedded
    /// version equals this value is fresh; `None` means "no in-process
    /// mutation" (the durable posting is consistent).
    pub fn live_version(&self, key: &[u8]) -> Option<u64> {
        self.inner.cells.read_sync(key, |_, c| c.version)
    }

    /// L3: batched current-version read for multiple keys.
    ///
    /// Semantically equivalent to calling [`get_current_bytes`] per key, but
    /// collapses the warm-path history lookups into a single
    /// `Store::get_many` call (one transactional read / one `spawn_blocking`
    /// on disk backends instead of N).
    ///
    /// Cold keys (cell absent — `current_version == 0`) fall back to the
    /// per-key [`get_current_bytes`] path (range-scan + seed); cold is the
    /// minority in steady state.
    ///
    /// Result order matches `keys` order.
    pub async fn get_current_many(&self, keys: &[Bytes]) -> DbResult<Vec<Option<Bytes>>> {
        if keys.is_empty() {
            return Ok(Vec::new());
        }

        let floor = self.inner.gate.last_committed();
        let len = keys.len();

        // Phase 1: classify each input key. For each slot we store the
        // resolution category so Phase 3 can assemble the output in order.
        enum Slot {
            /// Resolved from overlay — final answer already known.
            Resolved(Option<Bytes>),
            /// Warm miss — `miss_idx` is the position in the `miss_keys`
            /// vector that will be fed to `history.get_many`.
            HistoryMiss { miss_idx: usize, cur_v: u64 },
            /// Version > floor — fall back to snapshot read at floor.
            FloorExceeded,
            /// Cold cell — fall back to per-key `get_current_bytes`.
            Cold,
        }

        let mut slots: Vec<Slot> = Vec::with_capacity(len);
        // `RecordKey` (the store `get_many` key type); `encode_version_key`
        // produces `Bytes`, converted byte-identically at each push.
        let mut miss_keys: Vec<RecordKey> = Vec::new();

        for key in keys {
            let cur_v = self.current_version(key);
            if cur_v == 0 {
                slots.push(Slot::Cold);
                continue;
            }
            // R3 floor-cap: version above the committed floor is not yet
            // visible — same rule as the point read. S5c-X PR6b-2 (cold-
            // start restore): master's `floor > 0` bootstrap exemption is
            // restored UNLESS the receipt window is open (watermark > floor
            // — a materialized-but-unpublished version may exist), in which
            // case the cap applies even at floor 0.
            if cur_v > floor
                && (floor > 0
                    || (self.inner.gate.receipt_native_visibility_enabled()
                        && self.inner.gate.version_allocation_high_water_mark() > floor))
            {
                slots.push(Slot::FloorExceeded);
                continue;
            }
            // Overlay probe — same precedence as get_current_bytes.
            if let Some(val) = self.inner.overlay.get(key, cur_v) {
                let resolved = if val.is_empty() { None } else { Some(val) };
                slots.push(Slot::Resolved(resolved));
                continue;
            }
            // Warm miss — needs history lookup.
            let vk = encode_version_key(key, cur_v);
            let miss_idx = miss_keys.len();
            miss_keys.push(vk.into());
            slots.push(Slot::HistoryMiss { miss_idx, cur_v });
        }

        // Phase 2: single batched history read for all warm misses.
        let miss_results = if miss_keys.is_empty() {
            Vec::new()
        } else {
            self.inner.history.get_many(miss_keys).await?
        };

        // Ordered buffering preserves slot and error order. Cold reads re-probe
        // the cell and floor after the batch await to retain race semantics.
        futures::stream::iter(slots.into_iter().enumerate().map(|(i, slot)| {
            let miss_results = &miss_results;
            async move {
                match slot {
                    Slot::Resolved(val) => Ok(val),
                    Slot::HistoryMiss { miss_idx, cur_v } => match &miss_results[miss_idx] {
                        Some(val) if val.is_empty() => Ok(None),
                        Some(val) => Ok(Some(val.clone())),
                        None if cur_v > 0 => {
                            self.resolve_read(&keys[i], floor.min(cur_v - 1), 0).await
                        }
                        None => Ok(None),
                    },
                    Slot::FloorExceeded => self.get_at(&keys[i], floor).await,
                    Slot::Cold => self.get_current_bytes(&keys[i]).await,
                }
            }
        }))
        .buffered(16)
        .try_collect()
        .await
    }
}
