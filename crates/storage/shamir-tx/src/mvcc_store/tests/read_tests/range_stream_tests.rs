//! Task #2200 — regression tests for `MvccStore::snapshot_stream_range`, the
//! range-bounded twin of `snapshot_stream`. They pin the snapshot-equivalence
//! contract the engine's parallel full scan (#2200) and task #2202's parallel
//! index backfill rely on: concatenating the per-chunk streams of a
//! contiguous key split — all read at the SAME pinned version — yields the
//! same key/value sequence as the unbounded stream.

use crate::mvcc_store::tests::gc::helpers::{make_gate, make_mvcc_with_gate};
use bytes::Bytes;
use futures::StreamExt;
use shamir_storage::core::range_split::{split_key_space, KeyChunk};
use shamir_storage::error::DbResult;
use shamir_storage::types::RecordKey;
use std::sync::Arc;

/// A fixed-length 16-byte record-id-shaped key: 8-byte big-endian timestamp
/// prefix + tail. Fixed length is REQUIRED for chunked scans (see
/// `snapshot_stream_range`'s key-space note) — record keys always are.
fn key(ts: u64, tail: u8) -> Bytes {
    let mut b = ts.to_be_bytes().to_vec();
    b.push(tail);
    b.resize(16, tail);
    Bytes::from(b)
}

/// Collect a stream into a Vec in emission order WITHOUT asserting key order.
async fn collect_unordered(
    stream: impl futures::Stream<Item = DbResult<Vec<(Bytes, Bytes)>>>,
) -> Vec<(Bytes, Bytes)> {
    let mut out = Vec::new();
    futures::pin_mut!(stream);
    while let Some(batch) = stream.next().await {
        out.extend(batch.unwrap());
    }
    out
}

/// Same collection as [`collect_ordered`], but additionally asserts the rows
/// are ascending in key order.
async fn collect_ordered(
    stream: impl futures::Stream<Item = DbResult<Vec<(Bytes, Bytes)>>>,
) -> Vec<(Bytes, Bytes)> {
    let out = collect_unordered(stream).await;
    for w in out.windows(2) {
        assert!(
            w[0].0.as_ref() < w[1].0.as_ref(),
            "stream must ascend: {:?} then {:?}",
            w[0].0,
            w[1].0
        );
    }
    out
}

/// Fixture: 6 keys across 3 timestamps, one key updated post-write (history
/// has multiple versions), plus an overlay-only key (never drained to
/// history) — exercising both scan sources.
struct Fixture {
    gate: Arc<crate::repo_tx_gate::RepoTxGate>,
    mvcc: crate::mvcc_store::MvccStore,
    pin: u64,
}

fn ts(tail: u8) -> u64 {
    // Timestamps ascending in tail; several keys share one instant (skew).
    match tail {
        0..=1 => 100,
        2..=3 => 200,
        _ => 300,
    }
}

async fn fixture() -> Fixture {
    fixture_with_overlay_only_keys(&[(300, 9, "overlay_only")]).await
}

/// Fixture variant: same 6 history keys and update as [`fixture`], but the
/// overlay-only (never drained to history) keys are placed at ARBITRARY key
/// positions — including MIDDLE and FIRST of the key space — exposing the
/// P1b emission shape where overlay-only leftovers come after ALL history.
/// `spec` entries are `(ts, tail, value)`; each is inserted as a raw overlay
/// entry at version ≤ pin.
async fn fixture_with_overlay_only_keys(spec: &[(u64, u8, &str)]) -> Fixture {
    let gate = make_gate();
    let mvcc = make_mvcc_with_gate(gate.clone());
    let mut version = 1u64;
    for tail in 0..6u8 {
        let k = key(ts(tail), tail);
        mvcc.set_versioned(
            RecordKey::from(k.clone()),
            Bytes::from(format!("v{tail}_a")),
        )
        .await
        .unwrap();
        gate.publish_committed_max(version);
        version += 1;
    }
    // Update one key (second version in history).
    mvcc.set_versioned(RecordKey::from(key(100, 0)), Bytes::from("v0_b"))
        .await
        .unwrap();
    gate.publish_committed_max(version);
    // Overlay-only keys (never drained to history): raw overlay entries at a
    // version ≤ pin (the update above published version 7) so they are
    // visible at the pin but absent from the history log.
    for (t, tail, val) in spec {
        mvcc.overlay().insert(
            RecordKey::from(key(*t, *tail)),
            7,
            Bytes::copy_from_slice(val.as_bytes()),
        );
    }
    let pin = gate.last_committed();
    Fixture { gate, mvcc, pin }
}

/// Chunk-concat equivalence: splitting the key space on the timestamp prefix
/// and concatenating `snapshot_stream_range` per chunk (same pinned version)
/// yields EXACTLY the unbounded `snapshot_stream` sequence — same rows, same
/// order, same values — including updated keys and the overlay-only key.
#[tokio::test]
async fn chunk_concat_equivalent_to_unbounded_snapshot_stream() {
    let f = fixture().await;
    let first = key(100, 0);
    let last = key(300, 9);
    let chunks = split_key_space(Some(&first), Some(&last), 6, 2);

    let mut concat: Vec<(Bytes, Bytes)> = Vec::new();
    for chunk in &chunks {
        let s = f.mvcc.snapshot_stream_range(
            2,
            f.pin,
            chunk.lo.clone().map(Bytes::from),
            chunk.hi.clone().map(Bytes::from),
        );
        concat.extend(collect_ordered(s).await);
    }

    let whole = collect_ordered(f.mvcc.snapshot_stream(2, f.pin)).await;
    assert_eq!(
        concat, whole,
        "chunk-concat must equal the unbounded stream"
    );
    assert_eq!(concat.len(), 7, "6 written keys + 1 overlay-only key");
    // The updated key shows the post-update value (winner at the pin).
    assert!(
        concat.contains(&(key(100, 0), Bytes::from("v0_b"))),
        "updated key resolved at the pin"
    );
    assert!(
        concat.contains(&(key(300, 9), Bytes::from("overlay_only"))),
        "overlay-only key present"
    );
}

/// Boundary keys land on exactly one side: a key EQUAL to a chunk's `lo`
/// bound is included by that chunk, a key EQUAL to its `hi` bound is
/// excluded (and picked up by the next chunk — no gap, no overlap).
#[tokio::test]
async fn range_bounds_are_half_open_on_exact_boundary_keys() {
    let f = fixture().await;
    let lo = key(100, 0);
    let hi = key(200, 2);
    // Both bounds are real keys of the fixture.
    let in_range = collect_ordered(f.mvcc.snapshot_stream_range(
        64,
        f.pin,
        Some(lo.clone()),
        Some(hi.clone()),
    ))
    .await;
    let whole = collect_ordered(f.mvcc.snapshot_stream(64, f.pin)).await;
    let expected: Vec<_> = whole
        .iter()
        .filter(|(k, _)| k.as_ref() >= lo.as_ref() && k.as_ref() < hi.as_ref())
        .cloned()
        .collect();
    assert_eq!(in_range, expected, "half-open [lo, hi) filtering");
    assert!(
        in_range.contains(&(lo, Bytes::from("v0_b"))),
        "lo inclusive"
    );
    assert!(
        !in_range.iter().any(|(k, _)| k.as_ref() >= hi.as_ref()),
        "hi exclusive"
    );
}

/// Pin semantics hold per chunk: rows committed AFTER the pinned version are
/// invisible to every chunk — writes concurrent with a running chunked scan
/// cannot leak in (the snapshot contract).
#[tokio::test]
async fn range_stream_excludes_post_pin_writes_in_every_chunk() {
    let f = fixture().await;
    let pin = f.pin;
    // Commit extra rows AFTER the pin (later timestamps).
    let mut version = pin;
    for tail in 10..12u8 {
        let k = key(400, tail);
        f.mvcc
            .set_versioned(
                RecordKey::from(k.clone()),
                Bytes::from(format!("late{tail}")),
            )
            .await
            .unwrap();
        version += 1;
        f.gate.publish_committed_max(version);
    }

    let chunks = split_key_space(Some(&key(100, 0)), Some(&key(400, 11)), 8, 2);
    let mut concat: Vec<(Bytes, Bytes)> = Vec::new();
    for chunk in &chunks {
        let s = f.mvcc.snapshot_stream_range(
            1,
            pin,
            chunk.lo.clone().map(Bytes::from),
            chunk.hi.clone().map(Bytes::from),
        );
        concat.extend(collect_ordered(s).await);
    }
    assert_eq!(concat.len(), 7, "post-pin rows invisible in every chunk");
    assert!(!concat.iter().any(|(_, v)| v.starts_with(b"late")));
}

/// Empty range and single-key range degenerate cleanly.
#[tokio::test]
async fn range_stream_degenerate_ranges() {
    let f = fixture().await;
    let empty = collect_ordered(f.mvcc.snapshot_stream_range(
        64,
        f.pin,
        Some(key(150, 0)),
        Some(key(160, 0)),
    ))
    .await;
    assert!(empty.is_empty(), "range between timestamps has no keys");

    let one = collect_ordered(f.mvcc.snapshot_stream_range(
        64,
        f.pin,
        Some(key(200, 2)),
        Some(key(200, 3)),
    ))
    .await;
    assert_eq!(one, vec![(key(200, 2), Bytes::from("v2_a"))]);
}

/// #2200 boundary-loss regression: a split boundary that IS a real full
/// 16-byte key. Current `split_key_space` interpolation emits full 16-byte
/// bounds (never a bare 8-byte timestamp prefix), and the MVCC physical
/// upper-bound logic expects a 16-byte `RecordId` boundary; a 16-byte
/// inclusive `hi` therefore physically INCLUDES the boundary key itself in
/// the second chunk (`lo` is inclusive). Concatenating the two chunks split
/// exactly on the real key `key(200, 2)` must retain `key(200, 2)` exactly
/// once — in the second chunk (`[boundary, None)`), not the first
/// (`[None, boundary)`, whose `hi` is exclusive) — with no duplication, and
/// the concatenation must equal the pinned whole snapshot restricted by the
/// chunks. (Historical note: an older encode version used an 8-byte prefix
/// bound with `encode_version_key(lo, 0)` start reconstruction, which
/// physically excluded keys sharing that raw prefix; that shape is gone —
/// the splitter and the physical bound are both full-16-byte now.)
#[tokio::test]
async fn split_boundary_on_timestamp_prefix_retains_shared_prefix_keys() {
    let f = fixture().await;
    // The split boundary: a real FULL 16-byte key — the shape of
    // `split_key_space`'s interpolated chunk bounds.
    let boundary = key(200, 2);
    let chunks = vec![
        KeyChunk {
            lo: Some(key(100, 0).to_vec()),
            hi: Some(boundary.to_vec()),
        },
        KeyChunk {
            lo: Some(boundary.to_vec()),
            hi: None,
        },
    ];

    let mut concat: Vec<(Bytes, Bytes)> = Vec::new();
    for chunk in &chunks {
        let s = f.mvcc.snapshot_stream_range(
            2,
            f.pin,
            chunk.lo.clone().map(Bytes::from),
            chunk.hi.clone().map(Bytes::from),
        );
        concat.extend(collect_ordered(s).await);
    }

    // The boundary key is included exactly ONCE, in the second chunk
    // (inclusive `lo`); the first chunk's inclusive-`hi`-as-physical-bound
    // scan must not also emit it (its `hi` side is exclusive in the chunk
    // contract).
    let boundary_hits = concat
        .iter()
        .filter(|(k, _)| k.as_ref() == &boundary[..])
        .count();
    assert_eq!(
        boundary_hits, 1,
        "boundary key key(200, 2) must appear exactly once in the concatenation"
    );
    assert!(
        concat.contains(&(key(200, 2), Bytes::from("v2_a"))),
        "chunk starting at the full-16-byte boundary must retain key(200, 2)"
    );

    let whole = collect_ordered(f.mvcc.snapshot_stream(2, f.pin)).await;
    let expected: Vec<_> = whole
        .iter()
        .filter(|(k, _)| chunks.iter().any(|c| c.contains(k)))
        .cloned()
        .collect();
    assert_eq!(concat, expected, "concat across the split boundary");
}

/// The serial snapshot stream emits ascending key order over the whole
/// output: overlay-only (never-drained) keys are interleaved at their key
/// position, not appended after the history rows.
///
/// Expected ascending sequence for this fixture (history keys + overlay-only
/// keys `key(50, 7)` = FIRST, `key(250, 8)` = MIDDLE, `key(300, 9)` = LAST):
///   key(50,7), key(100,0), key(100,1), key(200,2), key(200,3),
///   key(250,8), key(300,4), key(300,5), key(300,9)
#[tokio::test]
async fn overlay_only_keys_are_streamed_in_key_order() {
    let f = fixture_with_overlay_only_keys(&[
        (50, 7, "overlay_first"),
        (250, 8, "overlay_middle"),
        (300, 9, "overlay_last"),
    ])
    .await;

    let got = collect_ordered(f.mvcc.snapshot_stream(4, f.pin)).await;
    let expected = vec![
        (key(50, 7), Bytes::from("overlay_first")),
        (key(100, 0), Bytes::from("v0_b")),
        (key(100, 1), Bytes::from("v1_a")),
        (key(200, 2), Bytes::from("v2_a")),
        (key(200, 3), Bytes::from("v3_a")),
        (key(250, 8), Bytes::from("overlay_middle")),
        (key(300, 4), Bytes::from("v4_a")),
        (key(300, 5), Bytes::from("v5_a")),
        (key(300, 9), Bytes::from("overlay_last")),
    ];
    assert_eq!(got, expected, "stream must emit keys in ascending order");
}

/// The first/middle overlay-only fixtures run through the chunked
/// (`snapshot_stream_range`) scan. Each chunk's output MUST be ascending,
/// and the concatenation across chunks in increasing range order MUST be
/// globally ascending. Chunk-concat equivalence with the serial stream is
/// asserted as the same SET of rows (sorted on both sides).
#[tokio::test]
async fn chunk_concat_set_equivalent_with_first_and_middle_overlay_keys() {
    let f = fixture_with_overlay_only_keys(&[(50, 7, "overlay_first"), (250, 8, "overlay_middle")])
        .await;

    let chunks = split_key_space(Some(&key(50, 7)), Some(&key(300, 9)), 8, 2);
    let mut concat: Vec<(Bytes, Bytes)> = Vec::new();
    for chunk in &chunks {
        let s = f.mvcc.snapshot_stream_range(
            2,
            f.pin,
            chunk.lo.clone().map(Bytes::from),
            chunk.hi.clone().map(Bytes::from),
        );
        // Each chunk must be ascending on its own (range-order mode).
        concat.extend(collect_ordered(s).await);
    }
    // And the concatenation across chunks (increasing range order) must be
    // globally ascending — overlay-only keys land at their key position,
    // before, between, and after history keys alike.
    for w in concat.windows(2) {
        assert!(
            w[0].0.as_ref() < w[1].0.as_ref(),
            "chunk-concat must ascend globally: {:?} then {:?}",
            w[0].0,
            w[1].0
        );
    }

    // The unbounded serial stream is ascending too: the chunk concatenation
    // equals it as a sequence.
    let whole = collect_ordered(f.mvcc.snapshot_stream(2, f.pin)).await;
    assert_eq!(
        concat, whole,
        "chunk-concat must equal the unbounded stream"
    );
    assert_eq!(whole.len(), 8, "6 written keys + 2 overlay-only keys");
    assert!(
        concat.contains(&(key(50, 7), Bytes::from("overlay_first"))),
        "first overlay-only key present in chunk output"
    );
    assert!(
        concat.contains(&(key(250, 8), Bytes::from("overlay_middle"))),
        "middle overlay-only key present in chunk output"
    );
}
