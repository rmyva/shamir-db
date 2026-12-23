//! Task #2200 — deterministic contiguous key-range splitter for parallel
//! ordered scans (Materialize "Parallelizing MySQL snapshots" lesson).
//!
//! Parallel reads of a key-ordered store must split the key space into
//! CONTIGUOUS, non-overlapping half-open ranges — one range scan per worker.
//! Each storage block is then read once (the block cache is not thrashed,
//! unlike hash partitioning, where every worker touches every block). Range
//! sizes are only estimates, so callers over-split into many small chunks and
//! hand them out from a shared [`ChunkQueue`]; ordered output concatenates the
//! per-chunk streams in key order — no merge step is needed because chunks
//! never overlap.
//!
//! The estimate is the cheapest honest one available: the caller supplies the
//! table's first and last record keys and an estimated row count (e.g. from a
//! record counter — never a full count), and the split interpolates linearly
//! over the FULL 16-byte BIG-ENDIAN key (each key read as a `u128`), so keys
//! that share a timestamp prefix still split on their tail bytes. User-
//! supplied string ids are not time-ordered, so the interpolation may
//! distribute rows unevenly — coverage and determinism are unaffected; only
//! balance suffers.
//!
//! Chunk count is capped by `estimated_rows`: a nonempty table with a
//! single estimated row gets ONE whole-space chunk; an empty or unknown
//! estimate (`0`) also gets one whole-space chunk. Otherwise the target is
//! `min(4 * workers, estimated_rows)`. Degenerate key spaces (unknown or
//! short bounds — under 16 bytes) fall back to a deterministic uniform grid
//! over the whole 16-byte key space, honoring the same count cap.
//!
//! Crate-internal helper intended for reuse by task #2202 (parallel index
//! backfill); it is pure and allocation-cheap, with no storage dependency.
//!
//! Task #2200 note: the chunked MVCC snapshot scan supplies `first`/`last`
//! from a BEST-EFFORT probe of the MVCC history store's current physical
//! endpoints (one element each from an ascending and a reverse stream) —
//! those are NOT the at-version visible-record bounds and may vary under
//! concurrent writes / history drains during the probe. That never affects
//! coverage or contiguity (outer edges are unbounded) or per-input
//! determinism; only which deterministic split is produced for a given
//! scan run.

/// A half-open key chunk `[lo, hi)` in lexicographic byte order.
/// `lo == None` means unbounded below; `hi == None` means unbounded above.
/// The FIRST chunk of a split is unbounded below and the LAST is unbounded
/// above, so a split always covers the whole key space with no gap.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyChunk {
    /// Inclusive lower bound; `None` = unbounded below.
    pub lo: Option<Vec<u8>>,
    /// Exclusive upper bound; `None` = unbounded above.
    pub hi: Option<Vec<u8>>,
}

impl KeyChunk {
    /// `true` when `key` falls in this chunk (`lo <= key < hi`).
    pub fn contains(&self, key: &[u8]) -> bool {
        self.lo.as_deref().is_none_or(|lo| lo <= key)
            && self.hi.as_deref().is_none_or(|hi| key < hi)
    }
}

/// Deterministically split a key space into contiguous, non-overlapping
/// half-open chunks covering it completely (first chunk unbounded below,
/// last unbounded above).
///
/// * `first` / `last` — the smallest and largest record keys of the table
///   (`None` when the table is empty or its bounds are unknown; unknown or
///   sub-16-byte bounds only degrade the balance, never coverage).
/// * `estimated_rows` — cheap estimate (counter / metadata), NEVER a full
///   count. It CAPS the chunk count: the split yields
///   `min(4 * workers, estimated_rows)` chunks — a single-row table yields
///   exactly one chunk, and an empty or unknown estimate (`0`) yields a
///   single whole-space chunk. When the estimate is at least the target,
///   the split produces the full `4 * workers` chunks (over-splitting
///   absorbs estimation error; extra chunks are simply empty).
/// * `workers` — worker count; `0` is treated as `1`.
///
/// Deterministic: the same inputs always produce the same chunk vector.
pub fn split_key_space(
    first: Option<&[u8]>,
    last: Option<&[u8]>,
    estimated_rows: u64,
    workers: usize,
) -> Vec<KeyChunk> {
    let workers = workers.max(1);
    let target = workers.saturating_mul(4).max(1);
    // The row estimate caps the chunk count; 0 (empty / unknown) means the
    // space cannot usefully be split — one whole-space chunk covers it.
    let estimate = usize::try_from(estimated_rows).unwrap_or(usize::MAX);
    if estimate == 0 {
        return vec![KeyChunk { lo: None, hi: None }];
    }
    let count = target.min(estimate).max(1);
    // Interpolation anchors: the full big-endian u128 read from each bound.
    // Missing or short (< 16-byte) bounds → whole-space grid fallback.
    let lo_key = first.and_then(full_key_u128);
    let hi_key = last.and_then(full_key_u128);
    let boundaries: Vec<Vec<u8>> = match (lo_key, hi_key) {
        (Some(lo), Some(hi)) if lo < hi => interpolate(lo, hi, count),
        // Degenerate: equal / inverted / unusable bounds — uniform grid over
        // the full key space (skew-safe: chunks stay disjoint and covering).
        _ => uniform_grid(count),
    };
    to_chunks(boundaries)
}

/// Linearly interpolate `count - 1` strictly increasing 16-byte boundaries
/// between the two full-key values (exclusive of both endpoints — the chunk
/// vector adds unbounded outer edges).
///
/// Overflow-safe: `span * i` never computes a raw u128 product; the step is
/// decomposed into quotient/remainder terms so every multiplication stays
/// below `u128::MAX` and the result is clamped to `[0, span)`.
fn interpolate(lo: u128, hi: u128, count: usize) -> Vec<Vec<u8>> {
    debug_assert!(lo < hi);
    if count <= 1 {
        return Vec::new();
    }
    let cnt = u128::try_from(count).unwrap_or(u128::MAX);
    let span = hi - lo;
    let q = span / cnt;
    let r = span % cnt;
    (1..count)
        .map(|i| {
            let iv = u128::try_from(i).unwrap_or(u128::MAX);
            // q * i < span <= u128::MAX, but stay checked regardless.
            let step = q
                .saturating_mul(iv)
                .saturating_add(r.saturating_mul(iv) / cnt)
                .min(span - 1);
            let v = lo.saturating_add(step);
            v.to_be_bytes().to_vec()
        })
        .collect()
}

/// `count - 1` evenly spaced boundaries over the FULL 16-byte key space.
fn uniform_grid(count: usize) -> Vec<Vec<u8>> {
    if count <= 1 {
        return Vec::new();
    }
    let cnt = u128::try_from(count).unwrap_or(u128::MAX);
    let step = u128::MAX / cnt;
    (1..count)
        .map(|i| {
            let v = step
                .saturating_mul(u128::try_from(i).unwrap_or(u128::MAX))
                .min(u128::MAX - 1);
            v.to_be_bytes().to_vec()
        })
        .collect()
}

/// Wrap ascending boundaries into half-open chunks with unbounded outer
/// edges. Filters non-increasing boundaries defensively (the producers above
/// never emit them).
fn to_chunks(boundaries: Vec<Vec<u8>>) -> Vec<KeyChunk> {
    let mut bounds = boundaries;
    bounds.dedup();
    let mut chunks = Vec::with_capacity(bounds.len() + 1);
    let mut lo: Option<Vec<u8>> = None;
    for hi in bounds {
        chunks.push(KeyChunk {
            lo: lo.take(),
            hi: Some(hi.clone()),
        });
        lo = Some(hi);
    }
    chunks.push(KeyChunk { lo, hi: None });
    chunks
}

/// Big-endian u128 from the first 16 bytes of a key. Record keys are 16-byte
/// `RecordId`s, so this is the full lex-order projection; shorter keys
/// cannot be projected losslessly and return `None` (caller falls back to
/// the uniform grid).
fn full_key_u128(key: &[u8]) -> Option<u128> {
    if key.len() < 16 {
        return None;
    }
    let arr: [u8; 16] = key[..16].try_into().ok()?;
    Some(u128::from_be_bytes(arr))
}

/// Shared hand-out queue of chunks: parallel workers pop the next chunk
/// (in key order — the pop sequence equals the split order) until exhausted.
/// A `std::sync::Mutex` is fine: the critical section is a few pointer ops,
/// and the lock is never held across an `.await`.
#[derive(Debug, Default)]
pub struct ChunkQueue {
    inner: std::sync::Mutex<QueueState>,
}

#[derive(Debug, Default)]
struct QueueState {
    chunks: std::collections::VecDeque<KeyChunk>,
    next_index: usize,
}

impl ChunkQueue {
    /// Build a queue from a split's chunks (popped in key order).
    pub fn new(chunks: Vec<KeyChunk>) -> Self {
        Self {
            inner: std::sync::Mutex::new(QueueState {
                chunks: chunks.into(),
                next_index: 0,
            }),
        }
    }

    /// Pop the next chunk with its key-order index (`0` = first chunk).
    /// `None` when every chunk has been handed out.
    pub fn next_chunk(&self) -> Option<(usize, KeyChunk)> {
        let mut state = self.inner.lock().ok()?;
        let chunk = state.chunks.pop_front()?;
        let index = state.next_index;
        state.next_index += 1;
        Some((index, chunk))
    }

    /// Chunks not yet handed out (diagnostics / tests).
    pub fn remaining(&self) -> usize {
        self.inner.lock().map(|s| s.chunks.len()).unwrap_or(0)
    }
}
