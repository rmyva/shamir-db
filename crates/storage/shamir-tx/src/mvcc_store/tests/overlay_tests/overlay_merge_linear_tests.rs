//! ORDER ORACLE + complexity guard for the overlay-winner merge
//! (`current_stream` / `current_stream_with_tombstones` / `snapshot_stream`).
//!
//! The reference model below is written independently from the DOCUMENTED
//! behaviour (not by calling the stream): history keys ascending (key-major,
//! one version per key in these cases), overlay winners ascending, a key on
//! both sides replaced by the newer survivor, tombstones suppressed unless
//! `include_tombstones`, overlay-only keys emitted afterwards in REVERSE
//! ascending key order (the drain stack pops), full batches of `batch` during
//! each phase with one short batch at the end of the history phase. The
//! history-phase batch boundaries depend on the RAW (pre-floor-filter) inner
//! chunks of `batch` entries, so the model chunks the raw history list.
//!
//! All oracle inputs use one history version per key so history groups map
//! one-to-one onto visible entries and the boundaries stay deterministic.

use bytes::Bytes;
use futures::StreamExt;
use std::sync::Arc;
use std::time::Duration;

use crate::mvcc_store::tests::gc::helpers::make_mvcc_with_gate;
use crate::mvcc_store::MvccStore;
use crate::repo_tx_gate::RepoTxGate;
use crate::version_codec::encode_version_key;
use shamir_storage::error::DbResult;
use shamir_storage::types::RecordKey;

fn make_gate() -> Arc<RepoTxGate> {
    Arc::new(RepoTxGate::fresh())
}

async fn put_history(mvcc: &MvccStore, key: &[u8], version: u64, val: &[u8]) {
    mvcc.history_store()
        .set(
            encode_version_key(key, version).into(),
            Bytes::copy_from_slice(val),
        )
        .await
        .unwrap();
}

fn insert_overlay(mvcc: &MvccStore, key: &[u8], version: u64, val: &[u8]) {
    mvcc.overlay().insert(
        RecordKey::from(Bytes::copy_from_slice(key)),
        version,
        Bytes::copy_from_slice(val),
    );
}

async fn collect_batches(
    stream: impl futures::Stream<Item = DbResult<Vec<(Bytes, Bytes)>>>,
) -> Vec<Vec<(Bytes, Bytes)>> {
    let mut out = Vec::new();
    futures::pin_mut!(stream);
    while let Some(b) = stream.next().await {
        out.push(b.unwrap());
    }
    out
}

/// Deterministic LCG for the seeded reference-model cases.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 33
    }
}

/// Independent reference model of the documented merge (see module docs).
fn reference_batches(
    history: &[(Vec<u8>, u64, Vec<u8>)],
    overlay: &[(Vec<u8>, u64, Vec<u8>)],
    floor: u64,
    include_tombstones: bool,
    batch: usize,
) -> Vec<Vec<(Bytes, Bytes)>> {
    let b = batch.max(1);
    // Visible overlay winners: ascending key order as `snapshot_le` yields.
    let vis: Vec<(Bytes, u64, Bytes)> = overlay
        .iter()
        .filter(|(_, v, _)| *v <= floor)
        .map(|(k, v, val)| (Bytes::copy_from_slice(k), *v, Bytes::copy_from_slice(val)))
        .collect();
    let mut batches: Vec<Vec<(Bytes, Bytes)>> = Vec::new();
    // Overlay-only keys: reverse of the ascending winner order (drain pop),
    // filtered by the same tombstone rule.
    let mut drain_items: Vec<(Bytes, Bytes)> = Vec::new();
    for (wk, _, wv) in vis.iter().rev() {
        let in_history = history
            .iter()
            .any(|(hk, hv, _)| *hv <= floor && hk[..] == wk[..]);
        if !in_history && (include_tombstones || !wv.is_empty()) {
            drain_items.push((wk.clone(), wv.clone()));
        }
    }
    // History phase: the last visible key stays PENDING in the current
    // group until the next visible key (or EOF) flushes it — one version
    // per key, so a flush moves exactly one item into `out`. Emission
    // checks happen after each RAW inner chunk of `b` entries (the whole
    // accumulated out-batch is emitted once it has reached `b`), then the
    // final group flush emits whatever is left. Floor-skipped entries
    // neither flush the pending group nor join it.
    // Pick the winner value FIRST (overlay wins iff strictly newer),
    // then suppress the row only when tombstones are excluded and the
    // winner is empty — mirroring `flush_group`'s push-time suppression.
    let survivor_of = |k: &[u8], v: u64, val: &[u8]| -> Option<(Bytes, Bytes)> {
        let kb = Bytes::copy_from_slice(k);
        let winner = match vis.iter().rev().find(|(wk, _, _)| wk == &kb) {
            Some((_, ov_ver, ov_val)) if *ov_ver > v => ov_val.clone(),
            _ => Bytes::copy_from_slice(val),
        };
        if include_tombstones || !winner.is_empty() {
            Some((kb, winner))
        } else {
            None
        }
    };
    let mut out: Vec<(Bytes, Bytes)> = Vec::new();
    let mut pending: Option<(Bytes, Bytes)> = None;
    let mut idx = 0usize;
    while idx < history.len() {
        let end = (idx + b).min(history.len());
        for (k, v, val) in &history[idx..end] {
            if *v > floor {
                continue;
            }
            if let Some(p) = pending.take() {
                out.push(p);
            }
            pending = survivor_of(k, *v, val);
        }
        if out.len() >= b {
            batches.push(std::mem::take(&mut out));
        }
        idx = end;
    }
    // EOF: flush the pending final group, then emit the remainder.
    if let Some(p) = pending.take() {
        out.push(p);
    }
    if !out.is_empty() {
        batches.push(std::mem::take(&mut out));
    }
    // Drain phase: per-item checks → exact `b`-chunks of emitted items.
    let mut i = 0;
    while i < drain_items.len() {
        let end = (i + b).min(drain_items.len());
        batches.push(drain_items[i..end].to_vec());
        i = end;
    }
    batches
}

// ============================================================================
// Hand cases — explicit literal expected lists (implementation-independent)
// ============================================================================

#[tokio::test]
async fn oracle_empty_overlay_history_only() {
    let gate = make_gate();
    let mvcc = make_mvcc_with_gate(gate.clone());
    put_history(&mvcc, b"k1", 2, b"a").await;
    put_history(&mvcc, b"k2", 3, b"b").await;
    put_history(&mvcc, b"k3", 4, b"c").await;
    gate.publish_committed_max(4);
    let got = collect_batches(mvcc.current_stream(2)).await;
    let k = |s: &str| Bytes::copy_from_slice(s.as_bytes());
    assert_eq!(
        got,
        vec![
            vec![(k("k1"), k("a")), (k("k2"), k("b"))],
            vec![(k("k3"), k("c"))],
        ]
    );
}

#[tokio::test]
async fn oracle_empty_history_overlay_only_tail_over_one_batch() {
    let gate = make_gate();
    let mvcc = make_mvcc_with_gate(gate.clone());
    // Ascending keys; k3 is a tombstone (suppressed); 5 winners → 4 emitted
    // in DESCENDING order across batches of 2.
    insert_overlay(&mvcc, b"k1", 2, b"v1");
    insert_overlay(&mvcc, b"k2", 3, b"v2");
    insert_overlay(&mvcc, b"k3", 4, b"");
    insert_overlay(&mvcc, b"k4", 5, b"v4");
    insert_overlay(&mvcc, b"k5", 6, b"v5");
    gate.publish_committed_max(6);
    let got = collect_batches(mvcc.current_stream(2)).await;
    let k = |s: &str| Bytes::copy_from_slice(s.as_bytes());
    assert_eq!(
        got,
        vec![
            vec![(k("k5"), k("v5")), (k("k4"), k("v4"))],
            vec![(k("k2"), k("v2")), (k("k1"), k("v1"))],
        ]
    );
}

#[tokio::test]
async fn oracle_interleaved_all_batch_sizes_and_tombstone_variant() {
    let gate = make_gate();
    let mvcc = make_mvcc_with_gate(gate.clone());
    let names: [&[u8]; 5] = [b"h1", b"h2", b"h3", b"h4", b"h5"];
    for (i, name) in names.iter().enumerate() {
        put_history(&mvcc, name, (i as u64) + 2, name).await;
    }
    insert_overlay(&mvcc, b"h2", 5, b"ov2");
    insert_overlay(&mvcc, b"h3", 5, b"");
    insert_overlay(&mvcc, b"h4", 1, b"old");
    insert_overlay(&mvcc, b"o1", 3, b"x1");
    insert_overlay(&mvcc, b"o2", 3, b"x2");
    insert_overlay(&mvcc, b"o3", 3, b"x3");
    gate.publish_committed_max(10);
    let k = |s: &str| Bytes::copy_from_slice(s.as_bytes());
    // History phase: h1 (history), h2 (overlay newer), h3 (tombstone
    // suppressed), h4 (overlay older → history), h5 (history). All five
    // entries are visible, so raw chunking == visible chunking.
    let hist = vec![
        (k("h1"), k("h1")),
        (k("h2"), k("ov2")),
        (k("h4"), k("h4")),
        (k("h5"), k("h5")),
    ];
    let drain = vec![(k("o3"), k("x3")), (k("o2"), k("x2")), (k("o1"), k("x1"))];
    for batch in [1usize, 2, 3, 1000] {
        let got = collect_batches(mvcc.current_stream(batch)).await;
        let mut flat = got.concat();
        flat.sort_by(|a, b| a.0.cmp(&b.0));
        let mut want = [hist.clone(), drain.clone()].concat();
        want.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(flat, want, "flat order batch={batch}");
        // Explicit whole-batch literals traced from production: the emit
        // threshold is checked only after each RAW chunk of `batch` entries
        // while the last visible key stays pending, so a chunk can emit a
        // survivor flushed by a LATER key (e.g. b=3 → [h1,h2,h4] via h5's
        // group change), and the empty h3 winner is suppressed in this
        // stream (its flush pushes nothing).
        let expected: Vec<Vec<(Bytes, Bytes)>> = match batch {
            1 => vec![
                vec![(k("h1"), k("h1"))],
                vec![(k("h2"), k("ov2"))],
                vec![(k("h4"), k("h4"))],
                vec![(k("h5"), k("h5"))],
                vec![(k("o3"), k("x3"))],
                vec![(k("o2"), k("x2"))],
                vec![(k("o1"), k("x1"))],
            ],
            2 => vec![
                vec![(k("h1"), k("h1")), (k("h2"), k("ov2"))],
                vec![(k("h4"), k("h4")), (k("h5"), k("h5"))],
                vec![(k("o3"), k("x3")), (k("o2"), k("x2"))],
                vec![(k("o1"), k("x1"))],
            ],
            3 => vec![
                vec![(k("h1"), k("h1")), (k("h2"), k("ov2")), (k("h4"), k("h4"))],
                vec![(k("h5"), k("h5"))],
                vec![(k("o3"), k("x3")), (k("o2"), k("x2"))],
                vec![(k("o1"), k("x1"))],
            ],
            _ => vec![
                vec![
                    (k("h1"), k("h1")),
                    (k("h2"), k("ov2")),
                    (k("h4"), k("h4")),
                    (k("h5"), k("h5")),
                ],
                vec![(k("o3"), k("x3")), (k("o2"), k("x2")), (k("o1"), k("x1"))],
            ],
        };
        assert_eq!(got, expected, "batches batch={batch}");
    }
    // Tombstone-including variant, traced from production: raw chunk
    // [h1,h2] flushes only h1 (h2 pending, 1 < 2, no emit); chunk [h3,h4]
    // flushes h2 then the visible tombstone h3 → out reaches 3 ≥ 2 and
    // emits [h1,h2,h3("")]; chunk [h5] leaves [h4] pending-flushed at EOF
    // as [h4,h5]; tail descends in batches of 2.
    let got = collect_batches(mvcc.current_stream_with_tombstones(2)).await;
    assert_eq!(
        got,
        vec![
            vec![(k("h1"), k("h1")), (k("h2"), k("ov2")), (k("h3"), k("")),],
            vec![(k("h4"), k("h4")), (k("h5"), k("h5"))],
            vec![(k("o3"), k("x3")), (k("o2"), k("x2"))],
            vec![(k("o1"), k("x1"))],
        ]
    );
}

#[tokio::test]
async fn oracle_snapshot_cut_mid_overlay() {
    let mvcc = make_mvcc_with_gate(make_gate());
    put_history(&mvcc, b"h1", 1, b"h").await;
    insert_overlay(&mvcc, b"h1", 5, b"a");
    insert_overlay(&mvcc, b"h1", 9, b"b");
    insert_overlay(&mvcc, b"oo", 7, b"x");
    // Floor 6: h1's winner is v5; oo (v7) is above the cut → invisible.
    let got = collect_batches(mvcc.snapshot_stream(10, 6)).await;
    assert_eq!(
        got,
        vec![vec![(Bytes::from_static(b"h1"), Bytes::from_static(b"a"))]]
    );
    // Floor 10: h1's winner is v9; oo is an overlay-only tail entry.
    let got = collect_batches(mvcc.snapshot_stream(1, 10)).await;
    assert_eq!(
        got,
        vec![
            vec![(Bytes::from_static(b"h1"), Bytes::from_static(b"b"))],
            vec![(Bytes::from_static(b"oo"), Bytes::from_static(b"x"))],
        ]
    );
}

// ============================================================================
// Seeded reference-model cases
// ============================================================================

#[tokio::test]
async fn oracle_seeded_cases_match_reference_model() {
    for seed in 0u64..16 {
        let mut rng = Lcg(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0xD1B5_4A32_D192_ED03);
        let mut history: Vec<(Vec<u8>, u64, Vec<u8>)> = Vec::new();
        let mut overlay: Vec<(Vec<u8>, u64, Vec<u8>)> = Vec::new();
        for i in 0..40 {
            let key = format!("hk{i:03}").into_bytes();
            let hv = (rng.next() % 60) + 1;
            let hvv: &[u8] = if rng.next().is_multiple_of(4) {
                b""
            } else {
                b"h"
            };
            history.push((key.clone(), hv, hvv.to_vec()));
            let r = rng.next() % 3;
            if r != 0 {
                let (ov, ovv) = if r == 1 {
                    (hv + 1 + (rng.next() % 5), b"o".to_vec())
                } else {
                    (hv.saturating_sub(1), b"stale".to_vec())
                };
                overlay.push((key, ov, ovv));
            }
        }
        for i in 0..10 {
            let key = format!("ok{i:03}").into_bytes();
            let ov = (rng.next() % 60) + 1;
            let ovv: &[u8] = if rng.next().is_multiple_of(3) {
                b""
            } else {
                b"t"
            };
            overlay.push((key, ov, ovv.to_vec()));
        }
        overlay.sort_by(|a, b| a.0.cmp(&b.0));
        // Mid-overlay cut: drops late overlay winners and late history
        // versions (a history key visible only above the cut falls through to
        // the drain phase with its overlay winner).
        let floor = 30u64;
        let gate = make_gate();
        let mvcc = make_mvcc_with_gate(gate.clone());
        for (k, v, val) in &history {
            put_history(&mvcc, k, *v, val).await;
        }
        for (k, v, val) in &overlay {
            insert_overlay(&mvcc, k, *v, val);
        }
        // Publish exactly the model floor so the stream takes the planned
        // mid-overlay cut: overlay winners above 30 and history versions
        // above 30 are excluded on both sides.
        gate.publish_committed_max(floor);
        for batch in [1usize, 2, 3, 1000] {
            for include_tombstones in [false, true] {
                let expected =
                    reference_batches(&history, &overlay, floor, include_tombstones, batch);
                let got = if include_tombstones {
                    collect_batches(mvcc.current_stream_with_tombstones(batch)).await
                } else {
                    collect_batches(mvcc.current_stream(batch)).await
                };
                assert_eq!(
                    got, expected,
                    "seed={seed} batch={batch} tombs={include_tombstones}"
                );
            }
        }
    }
}

// ============================================================================
// Complexity guard
// ============================================================================

/// Every history key also has an overlay winner: the exact worst case of the
/// old O(m^2) `shift_remove` merge (measured exponent 2.14, 420 s at 400k,
/// which projects to roughly 230 s at 300k). The linear merge needs well under
/// a second; the 20 s cutoff is about 11x below the old projection and more
/// than 20x above the linear time, so it separates the two on a slow runner.
/// A ready in-memory batch never yields to the runtime, so a `tokio` timeout
/// could not interrupt the drain: the deadline is a monotonic clock checked
/// after every batch and at the end (the per-test kill of the runner is the
/// last resort for a drain that never returns a batch).
#[tokio::test]
async fn overlay_merge_is_linear_300k_winners() {
    let n = 300_000usize;
    let gate = make_gate();
    let mvcc = make_mvcc_with_gate(gate.clone());
    for i in 0..n {
        let key = format!("k{i:07}");
        let hist_v = (i as u64) * 2 + 1;
        put_history(&mvcc, key.as_bytes(), hist_v, b"h").await;
        insert_overlay(&mvcc, key.as_bytes(), hist_v + 1, b"o");
    }
    gate.publish_committed_max(n as u64 * 2 + 5);
    let deadline = Duration::from_secs(20);
    let started = std::time::Instant::now();
    let mut rows = 0usize;
    let stream = mvcc.current_stream(1024);
    futures::pin_mut!(stream);
    while let Some(b) = stream.next().await {
        let batch = b.unwrap();
        assert!(!batch.is_empty());
        rows += batch.len();
        assert!(
            started.elapsed() < deadline,
            "overlay merge exceeded {deadline:?} after {rows} rows (quadratic)"
        );
    }
    assert!(
        started.elapsed() < deadline,
        "overlay merge exceeded {deadline:?} (quadratic)"
    );
    assert_eq!(rows, n);
}
