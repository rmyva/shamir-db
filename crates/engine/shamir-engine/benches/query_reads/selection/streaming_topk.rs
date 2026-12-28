//! F-53a (#874) — streaming top-K vs full-materialisation comparison.
//!
//! Compares two engine-level `tbl.read()` shapes against the same table:
//!
//!   - `streaming_topk/…` — `ORDER BY score ASC LIMIT k`: the F-53a inline
//!     bounded-heap path (final LIMIT admits the bounded heap in
//!     `read_collecting`).
//!   - `full_materialize/…` — `ORDER BY score ASC` with no LIMIT: full
//!     `rec_acc` accumulation + full sort, then truncated to the SAME first
//!     `k` rows before `black_box`, so both timed cells deliver the same
//!     answer volume and the delta isolates the bounding strategy, not the
//!     answer size.
//!
//! Per e6 finding #3 this bench claims no proof: it does not establish an
//! N/K memory ratio or an F-53a speedup. It (a) verifies answer parity
//! between the two paths before any timing or sampling, (b) samples peak
//! live bytes once per path, and (c) times both cells over (N, K) scales
//! `(1000, 10)`, `(2000, 10)`, `(2000, 100)`. Interpreting the deltas is
//! left to the reader.
//!
//! Answer parity uses one shared read helper for every consumer (parity
//! gate, peak sample, timed cells), so all six measurements drive the same
//! `mgr.read` call.
//!
//! Peak allocation is sampled once per path via `shamir_bench_utils::
//! peak_mem` (installed explicitly by this bench via `install_peak_alloc!`,
//! tracking the max live-byte watermark); the `Harness` owns the timed
//! latency sweep.
//!
//! Run (isolated bench target dir, per the workspace bench-cache rule):
//!   `CARGO_TARGET_DIR=../.cargo-target-bench cargo bench -p
//!    shamir-engine --bench streaming_topk`

use std::hint::black_box;
use std::sync::Arc;

use bench_scale_tool::Harness;
use shamir_engine::query::filter::eval_context::FilterContext;
use shamir_engine::query::read::{OrderBy, ReadQuery};
use shamir_engine::table::table_manager::TableManager;
use shamir_query_types::read::{FieldId, FieldTarget, IdPath, QueryRecord};
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_types::core::interner::{Interner, TouchInd};
use shamir_types::types::common::{new_map, new_map_wc};
use shamir_types::types::value::InnerValue;

// Opt in to the peak_mem tracking allocator for this binary (off by default).
shamir_bench_utils::install_peak_alloc!();

/// (table rows, LIMIT K) scales under test (e6 #2719: vary both axes, one
/// table per scale — a single N/K pair cannot establish any trend).
const SCALES: &[(usize, u64)] = &[(1000, 10), (2000, 10), (2000, 100)];

/// Build a plain (NO sorted index) in-memory table of N `{score, name}`
/// rows. `score = (i * 7919) % n` is deterministic and pairwise distinct
/// (7919 is coprime to 1000 and 2000) — no sort-tie ambiguity.
async fn build_table(n: usize) -> TableManager {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let mgr = TableManager::create("bench_table".into(), data, info)
        .await
        .unwrap();

    let interner = mgr.interner_for_test().get().await.unwrap();
    let touch = |s: &str| match interner.touch_ind(s).unwrap() {
        TouchInd::Exists(k) | TouchInd::New(k) => k,
    };
    let k_score = touch("score");
    let k_name = touch("name");

    let chunk_size = 1000;
    let mut batch = Vec::with_capacity(chunk_size);
    for i in 0..n {
        // Deterministic, unique (7919 is prime and coprime to both 1000 and
        // 2000), non-monotonic. Distinct `i` yield distinct scores.
        let score = ((i * 7919) % n) as i64;
        let mut m = new_map_wc(2);
        m.insert(k_score.clone(), InnerValue::Int(score));
        m.insert(k_name.clone(), InnerValue::Str(format!("rec_{i:06x}")));
        batch.push(InnerValue::Map(m));
        if batch.len() == chunk_size || i == n - 1 {
            mgr.insert_many(&batch).await.unwrap();
            batch.clear();
        }
    }
    mgr
}

fn score_target(interner: &Interner) -> FieldTarget {
    let id = FieldId::new(interner.touch_ind("score").unwrap().into_key().id())
        .expect("interner ids are nonzero");
    FieldTarget::Source(IdPath::new(vec![id]).expect("paths are nonempty"))
}

/// `ORDER BY score ASC LIMIT k` — the F-53a streaming bounded-heap path.
fn query_streaming_topk(interner: &Interner, k: u64) -> ReadQuery {
    ReadQuery::new("bench_table")
        .order_by(OrderBy::asc(score_target(interner)))
        .limit(k)
}

/// `ORDER BY score ASC` with NO limit — the full-materialisation shape the
/// pre-F-53a `ORDER BY + LIMIT` path took internally (full `rec_acc` Vec +
/// full sort). Callers truncate to `k` rows to match the streaming cell's
/// answer volume.
fn query_full_materialize(interner: &Interner) -> ReadQuery {
    ReadQuery::new("bench_table").order_by(OrderBy::asc(score_target(interner)))
}

/// THE one read helper (e6 #2719): parity gate, peak sample and timed cells
/// all go through this, so every measurement drives the identical
/// `mgr.read` call on the identical query.
async fn read_records(mgr: &TableManager, q: &ReadQuery) -> Vec<QueryRecord> {
    let interner = mgr.interner_for_test().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);
    mgr.read(q, &ctx).await.unwrap().records
}

/// Correctness gate (e6 #2719): the two cells must return the SAME answer,
/// in the same order, at the SAME answer volume (the full path is truncated
/// to `k` before this check). A regression that changes either path's
/// answer fails here instead of silently skewing the measured delta.
fn assert_same_answer(streaming: &[QueryRecord], full: &[QueryRecord], k: u64) {
    assert_eq!(
        streaming.len() as u64,
        k,
        "streaming_topk must return exactly LIMIT rows"
    );
    assert_eq!(
        full.len(),
        streaming.len(),
        "full path must be truncated to the same answer volume"
    );
    for (i, (s, f)) in streaming.iter().zip(full.iter()).enumerate() {
        // Presence check: absent fields fail here, never None==None.
        let (s_score, f_score) = (
            s.get_value_i64("score")
                .unwrap_or_else(|| panic!("row {i}: streaming record has no score")),
            f.get_value_i64("score")
                .unwrap_or_else(|| panic!("row {i}: full record has no score")),
        );
        let (s_name, f_name) = (
            s.get_value_str("name")
                .unwrap_or_else(|| panic!("row {i}: streaming record has no name")),
            f.get_value_str("name")
                .unwrap_or_else(|| panic!("row {i}: full record has no name")),
        );
        assert_eq!(
            s_score, f_score,
            "row {i}: ORDER BY answer diverged between paths (score)"
        );
        // Zero-based position pin: scores are `(i * 7919) % n`, distinct and
        // covering `0..n` (7919 coprime to 1000/2000), so ASC row `i` must
        // carry score `i` — in the streaming cell AND therefore the full one.
        assert_eq!(
            s_score, i as i64,
            "row {i}: ascending score must equal the zero-based row position, got {s_score}"
        );
        assert_eq!(
            s_name, f_name,
            "row {i}: ORDER BY answer diverged between paths (name)"
        );
    }
}

/// One-shot peak-allocation sample for a single read. Resets the
/// `peak_mem` watermark, runs the read through the shared helper, truncates
/// to `k` rows (same answer volume as the streaming cell), and returns the
/// peak live bytes observed during the window.
async fn peak_of_read(mgr: &TableManager, q: &ReadQuery, k: u64) -> usize {
    let mgr = mgr.clone();
    let q = q.clone();
    let (_, peak) = shamir_bench_utils::peak_mem::measure_async(async move {
        let mut records = read_records(&mgr, &q).await;
        records.truncate(k as usize);
        black_box(records);
    })
    .await
    .expect("exclusive peak-memory window");
    peak
}

fn main() {
    let mut h = Harness::new("streaming_topk", env!("CARGO_MANIFEST_DIR"));
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    for &(n, k) in SCALES {
        let mgr = rt.block_on(build_table(n));
        let tbl_interner = rt.block_on(mgr.interner_for_test().get()).unwrap();
        let q_streaming = query_streaming_topk(tbl_interner, k);
        let q_full = query_full_materialize(tbl_interner);
        let cell = format!("n{n}_k{k}");

        // ── Answer-parity gate (e6 #2719) ────────────────────────────────
        // Same table, same scale, same answer volume; abort on divergence
        // before any peak sample or timing.
        {
            let streaming = rt.block_on(read_records(&mgr, &q_streaming));
            let mut full = rt.block_on(read_records(&mgr, &q_full));
            full.truncate(k as usize);
            assert_same_answer(&streaming, &full, k);
        }

        // ── Peak-allocation sample (printed, not harness-timed) ──────────
        let peak_streaming = rt.block_on(peak_of_read(&mgr, &q_streaming, k));
        let peak_full = rt.block_on(peak_of_read(&mgr, &q_full, k));
        eprintln!(
            "peak allocation (N={n}, K={k}): \
             streaming_topk={peak_streaming} bytes, \
             full_materialize={peak_full} bytes (truncated to {k} rows)"
        );

        // ── Latency workloads (harness-timed) ────────────────────────────
        // Both cells run the shared read helper and truncate the full path
        // to the same first `k` rows before `black_box`, so the two cells
        // differ ONLY in the engine's bounding strategy.
        {
            let mgr = mgr.clone();
            let q = q_streaming.clone();
            h.bench_async(&format!("streaming_topk/{cell}"), move || {
                let mgr = mgr.clone();
                let q = q.clone();
                async move {
                    let records = read_records(&mgr, &q).await;
                    black_box(records);
                }
            });
        }

        {
            let mgr = mgr.clone();
            let q = q_full.clone();
            h.bench_async(&format!("full_materialize/{cell}"), move || {
                let mgr = mgr.clone();
                let q = q.clone();
                async move {
                    let mut records = read_records(&mgr, &q).await;
                    records.truncate(k as usize);
                    black_box(records);
                }
            });
        }
    }

    h.run();
}
