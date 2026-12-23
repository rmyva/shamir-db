//! Task #2200 — regression tests for the contiguous key-range splitter
//! (`core::range_split`): full-key (16-byte) interpolation, coverage (no
//! gap, no overlap), boundary-key containment, determinism, the
//! `estimated_rows` chunk-count cap, the degenerate/unknown fallbacks, and
//! the shared [`ChunkQueue`] hand-out order.

use crate::core::range_split::{split_key_space, ChunkQueue, KeyChunk};

/// Synthetic 16-byte record-id-shaped key: 8-byte big-endian timestamp
/// prefix + 8-byte tail.
fn key(ts: u64, tail: u8) -> Vec<u8> {
    let mut k = ts.to_be_bytes().to_vec();
    k.push(tail);
    k.resize(16, tail);
    k
}

/// Full-key value of a 16-byte key as the big-endian u128 the splitter
/// interpolates over.
fn key_u128(k: &[u8]) -> u128 {
    u128::from_be_bytes(k[..16].try_into().expect("16-byte key"))
}

/// Coverage oracle: chunks are contiguous (each chunk's lo == previous hi),
/// the first/last chunks are unbounded below/above, and every key in the
/// synthetic space — including each chunk's exact boundary keys — falls in
/// EXACTLY one chunk.
fn assert_full_cover(chunks: &[KeyChunk]) {
    assert!(chunks.first().is_some_and(|c| c.lo.is_none()));
    assert!(chunks.last().is_some_and(|c| c.hi.is_none()));
    for pair in chunks.windows(2) {
        assert_eq!(pair[0].hi, pair[1].lo, "contiguity: hi must equal next lo");
    }
    for boundary in chunks.iter().filter_map(|c| c.hi.clone()) {
        let owners = chunks.iter().filter(|c| c.contains(&boundary)).count();
        assert_eq!(
            owners, 1,
            "exact boundary key {boundary:02x?} must land in exactly one chunk"
        );
    }
    for ts in [0u64, 1, 500, 9_999, u64::MAX / 2, u64::MAX] {
        for tail in [0u8, 7, 255] {
            let k = key(ts, tail);
            let owners = chunks.iter().filter(|c| c.contains(&k)).count();
            assert_eq!(owners, 1, "key {k:02x?} must land in exactly one chunk");
        }
    }
}

/// Adjacent full keys (identical timestamp prefix, tail differs by one
/// byte): interpolation over the FULL 16-byte key still yields the complete
/// `4 * workers` chunk set, covering, deterministic, boundaries within span.
#[test]
fn adjacent_full_keys_split_to_four_times_workers_chunks() {
    let first = key(1_000, 0);
    let last = key(1_000, 255);
    let chunks = split_key_space(Some(&first), Some(&last), 10_000, 4);
    assert_eq!(chunks.len(), 16, "want exactly 4*4 chunks");
    assert_full_cover(&chunks);
    assert_eq!(
        chunks,
        split_key_space(Some(&first), Some(&last), 10_000, 4),
        "splitting must be deterministic"
    );
    // All boundaries stay strictly between the two anchor keys.
    let lo = key_u128(&first);
    let hi = key_u128(&last);
    for c in chunks.iter().take(chunks.len() - 1) {
        let bound = c.hi.as_ref().expect("bound");
        let b = u128::from_be_bytes(bound[..16].try_into().unwrap());
        assert!(b > lo && b < hi, "boundary must sit inside the key span");
    }
}

/// Adjacent TIMESTAMP-PREFIX keys (8-byte big-endian timestamp prefixes `ts`
/// and `ts + 1` differ by exactly one in the timestamp field), four workers,
/// estimate >= 16: the full-key interpolation must yield at least
/// `4 * workers == 16` chunks (exactly 16 preferred) that are contiguous
/// (each chunk's lo == previous hi, first unbounded below, last unbounded
/// above — so no gaps and no overlaps), deterministic, with every interior
/// boundary an exact 16-byte key sitting strictly between the two anchor
/// keys. The adjacent prefixes make the anchor span tiny; the splitter must
/// still cover it fully.
#[test]
fn adjacent_timestamp_prefix_bounds_split_covering_sixteen_chunks() {
    let ts = 1_700_000_000_000_000u64;
    let first = key(ts, 0);
    let last = key(ts + 1, 0);
    // Precondition: the two anchors have ADJACENT 8-byte timestamp prefixes.
    assert_eq!(
        u64::from_be_bytes(last[..8].try_into().expect("8-byte ts prefix")),
        u64::from_be_bytes(first[..8].try_into().expect("8-byte ts prefix")) + 1,
        "anchors must have adjacent timestamp prefixes"
    );
    assert!(
        first < last,
        "adjacent prefixes with equal tails must still order first < last"
    );
    let chunks = split_key_space(Some(&first), Some(&last), 10_000, 4);
    assert!(
        chunks.len() >= 16,
        "estimate >= 16 must give at least the full 4*4 chunks, got {}",
        chunks.len()
    );
    assert_eq!(
        chunks.len(),
        16,
        "uniform adjacent-prefix space prefers exactly 4*4 chunks"
    );
    assert_full_cover(&chunks);
    // Exact boundaries: 15 interior bounds, each the EXACT 16-byte
    // big-endian encoding of an interpolated u128, contiguous with its
    // neighbours and strictly inside [first, last).
    let lo = key_u128(&first);
    let hi = key_u128(&last);
    let bounds: Vec<Vec<u8>> = chunks.iter().filter_map(|c| c.hi.clone()).collect();
    assert_eq!(bounds.len(), 15, "16 chunks have 15 interior bounds");
    let mut prev = lo;
    for b in &bounds {
        assert_eq!(b.len(), 16, "boundary must be a full 16-byte key");
        let v = u128::from_be_bytes(b[..16].try_into().expect("16 bytes"));
        assert!(v > prev, "boundaries must be strictly increasing");
        assert!(v > lo && v < hi, "boundary must sit inside the key span");
        prev = v;
    }
    assert_eq!(
        chunks,
        split_key_space(Some(&first), Some(&last), 10_000, 4),
        "splitting must be deterministic"
    );
}

/// Identical full-prefix keys that share ALL 16 bytes cannot be interpolated
/// (equal anchors) — the uniform-grid fallback still yields the target chunk
/// count, covering, with every real row landing in exactly one chunk.
#[test]
fn identical_prefix_keys_fall_back_to_grid() {
    let k = key(777, 42);
    let chunks = split_key_space(Some(&k), Some(&k), 50_000, 4);
    assert_eq!(chunks.len(), 16);
    assert_full_cover(&chunks);
    assert_eq!(chunks.iter().filter(|c| c.contains(&k)).count(), 1);
}

/// Boundary keys that share the entire 15-byte prefix and differ only in the
/// last byte: interpolation must still separate them into distinct chunks
/// because the split covers the complete 16-byte key.
#[test]
fn last_byte_adjacent_keys_produce_distinct_chunks() {
    let mut first = vec![0xff_u8; 16];
    let mut last = vec![0xff_u8; 16];
    first[15] = 0;
    last[15] = 255;
    let chunks = split_key_space(Some(&first), Some(&last), 10_000, 4);
    assert!(
        chunks.len() >= 16,
        "want >= 4*4 chunks, got {}",
        chunks.len()
    );
    assert_full_cover(&chunks);
    // The two anchors land in DIFFERENT chunks: first is the space's minimum
    // (chunk 0, unbounded below), last exceeds every interior boundary.
    assert!(chunks[0].contains(&first));
    assert!(
        !chunks[0].contains(&last),
        "16-byte interpolation must separate last-byte-adjacent keys"
    );
}

/// Single-row estimate: exactly ONE whole-space chunk, covering, and the row
/// lands in it — the estimate caps the chunk count.
#[test]
fn single_row_estimate_yields_one_chunk() {
    let first = key(42, 1);
    let chunks = split_key_space(Some(&first), Some(&first), 1, 8);
    assert_eq!(chunks.len(), 1, "one estimated row => one chunk");
    assert_eq!(chunks[0], KeyChunk { lo: None, hi: None });
    assert!(chunks[0].contains(&first));
}

/// Empty or unknown estimate (`0`): one whole-space chunk regardless of
/// workers or bounds.
#[test]
fn empty_or_unknown_estimate_yields_single_whole_space_chunk() {
    let (low, high) = (key(1, 0), key(9, 9));
    for (first, last) in [(None, None), (Some(&low[..]), Some(&high[..]))] {
        let chunks = split_key_space(first, last, 0, 4);
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0], KeyChunk { lo: None, hi: None });
    }
}

/// Healthy uniform space with a large estimate: at least `4 * workers`
/// chunks, contiguous, covering, deterministic, and boundary keys respect
/// the half-open sides.
#[test]
fn uniform_space_yields_four_times_workers_covering_chunks() {
    let first = key(1_000, 0);
    let last = key(900_000, 255);
    let chunks = split_key_space(Some(&first), Some(&last), 10_000, 4);
    assert!(
        chunks.len() >= 16,
        "want >= 4*4 chunks, got {}",
        chunks.len()
    );
    assert_full_cover(&chunks);
    let again = split_key_space(Some(&first), Some(&last), 10_000, 4);
    assert_eq!(chunks, again, "splitting must be deterministic");
    // `b` equals chunks[1].hi and chunks[2].lo, so it belongs to chunks[2].
    let b = chunks[1].hi.clone().expect("interior boundary");
    assert!(!chunks[0].contains(&b), "hi is exclusive");
    assert!(!chunks[1].contains(&b), "own hi bound is exclusive");
    assert!(chunks[2].contains(&b), "lo bound is inclusive");
}

/// The estimate caps the chunk count below the `4 * workers` target.
#[test]
fn estimate_caps_chunk_count_below_target() {
    let first = key(0, 0);
    let last = key(100, 255);
    let chunks = split_key_space(Some(&first), Some(&last), 3, 4);
    assert_eq!(chunks.len(), 3, "estimate 3 caps the 4*4 target");
    assert_full_cover(&chunks);
    assert_eq!(chunks, split_key_space(Some(&first), Some(&last), 3, 4));
}

/// Unknown bounds (None first/last) with a usable estimate degrade to the
/// deterministic whole-space grid without losing coverage or the chunk count.
#[test]
fn unknown_bounds_grid_fallback_deterministic() {
    let chunks = split_key_space(None, None, 10_000, 2);
    assert_eq!(chunks.len(), 8);
    assert_full_cover(&chunks);
    assert_eq!(chunks, split_key_space(None, None, 10_000, 2));
}

/// Short (< 16-byte) bounds cannot be projected onto the full key — same
/// whole-space grid fallback, still covering and deterministic.
#[test]
fn short_bounds_grid_fallback_deterministic() {
    let chunks = split_key_space(Some(b"abc"), Some(b"zzz"), 10_000, 2);
    assert_eq!(chunks.len(), 8);
    assert_full_cover(&chunks);
    assert_eq!(
        chunks,
        split_key_space(Some(b"abc"), Some(b"zzz"), 10_000, 2)
    );
}

/// workers == 0 is tolerated as 1: the documented mapping still yields the
/// full `4 * workers == 4` grid chunks for a splittable space, not one.
#[test]
fn zero_workers_treated_as_one() {
    let chunks = split_key_space(None, None, 10_000, 0);
    assert_eq!(chunks.len(), 4, "workers=0 maps to one worker: 4 chunks");
    assert_full_cover(&chunks);
    assert_eq!(chunks, split_key_space(None, None, 10_000, 0));
}

/// ChunkQueue hands chunks out in key order (pop sequence == split order),
/// tags them with their key-order index, and exhausts cleanly.
#[test]
fn chunk_queue_hands_out_in_key_order() {
    let first = key(0, 0);
    let last = key(100, 255);
    let chunks = split_key_space(Some(&first), Some(&last), 1_000, 2);
    let queue = ChunkQueue::new(chunks.clone());
    assert_eq!(queue.remaining(), chunks.len());
    for (i, expected) in chunks.iter().enumerate() {
        let (idx, chunk) = queue.next_chunk().expect("chunk available");
        assert_eq!(idx, i, "hand-out must follow key order");
        assert_eq!(&chunk, expected);
        assert_eq!(queue.remaining(), chunks.len() - i - 1);
    }
    assert!(queue.next_chunk().is_none(), "exhausted queue yields None");
    assert_eq!(queue.remaining(), 0);
}
