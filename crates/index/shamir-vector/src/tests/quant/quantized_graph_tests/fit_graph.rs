//! V5.2 (#411) quantized HNSW adapter tests: unconditional u8-code eviction
//! on delete (pre- and post-fit), upsert replace, #418 f32-graph drop
//! regression, and the #423 (Б-1) fit-window graph-path no-loss invariant.
//! Shared runner/RNG helpers live in `runner.rs`.

use super::{clustered, rid, run_graph_test};
use crate::adapter::{SearchOpts, VectorAdapter};
use crate::hnsw_adapter::{HnswAdapter, HnswConfig};
use shamir_index_core::kind::{VectorMetric, VectorQuantization};
use shamir_types::types::record_id::RecordId;
use std::sync::Arc;

#[test]
fn delete_unconditionally_evicts_u8_codes_post_fit() {
    run_graph_test(
        "delete_unconditionally_evicts_u8_codes_post_fit",
        delete_unconditionally_evicts_u8_codes_post_fit_body(),
    );
}

async fn delete_unconditionally_evicts_u8_codes_post_fit_body() {
    let dim = 16u32;
    let adapter = HnswAdapter::new_with_quantization(
        dim,
        VectorMetric::L2,
        HnswConfig {
            max_elements: 10_000,
            m: 16,
            max_layer: 16,
            ef_construction: 200,
            ef_search: 64,
        },
        Some(VectorQuantization::Sq8),
    );

    let data = clustered(300, dim as usize, 12, 0.2, 0xB6_C0_43_0F);
    let items: Vec<(RecordId, Vec<f32>)> = data
        .iter()
        .enumerate()
        .map(|(i, v)| (rid(i as u64), v.clone()))
        .collect();
    adapter.upsert_batch(&items).await.unwrap();
    crate::hnsw_adapter::await_fitted(&adapter).await;
    assert!(
        adapter.is_quantized(),
        "test setup: adapter must be fitted so codes are resident in vectors_u8"
    );

    // Capture the internal id that rid(7) currently maps to — `delete`
    // removes the rid_to_internal entry, so we must read it BEFORE the
    // delete to know which internal's codes to look for afterwards.
    let target_rid = rid(7);
    let target_internal = {
        let mut found: Option<usize> = None;
        adapter.for_each_rid_to_internal(|r, internal| {
            if r == target_rid {
                found = Some(internal);
            }
        });
        found.expect("rid(7) must be present before delete")
    };

    // Sanity: codes for target_internal ARE resident pre-delete.
    let has_pre = {
        let mut hit = false;
        adapter.for_each_vector_u8(|internal, _| {
            if internal == target_internal {
                hit = true;
            }
        });
        hit
    };
    assert!(
        has_pre,
        "test setup: target_internal's u8 codes must be in vectors_u8 before delete"
    );

    // The act under test.
    adapter.delete(target_rid).await.unwrap();

    // The contract: target_internal's codes must be GONE from vectors_u8,
    // unconditionally — not merely hidden by the tombstone. If a future
    // change re-introduces a `quantized_active()` gate (or any other
    // condition) around the eviction, this assertion fires.
    let still_present = {
        let mut hit = false;
        adapter.for_each_vector_u8(|internal, _| {
            if internal == target_internal {
                hit = true;
            }
        });
        hit
    };
    assert!(
        !still_present,
        "VR-8 (Б-6): after delete(rid(7)) the deleted internal's u8 codes \
         are still resident in vectors_u8 — `delete()` must evict them \
         UNCONDITIONALLY (not gated on quantized_active()). This leaks \
         memory until the next compaction."
    );
}

// =========================================================================
// VR-8 (#430, Б-6) — regression, PRE-FIT path: this is the actual race the
// fix targets. Pre-VR-8 the `vectors_u8.remove_async` in `delete()` was gated
// on a single `quantized_active()` read. Consider this interleaving:
//
//   T1 (fitter)   : snapshot/delta pass calls `claim_and_publish_u8(internal)`
//                   → `vectors_u8.insert(internal, codes)` succeeds (code now
//                   resident) — BUT `is_fitted` is still `false` (the flip
//                   happens later, after the graph build).
//   T2 (delete)   : reads `quantized_active()` → `false` (pre-flip) → SKIPS
//                   `vectors_u8.remove_async`. Tombstone is set, so the code
//                   is invisible to search, but it LEAKS in memory until the
//                   next compaction.
//
// We cannot deterministically interleave two threads into this nanosecond
// window without heroic orchestration, but the CONTRACT the fix establishes
// is directly testable: with the adapter PRE-flip, force a code into
// `vectors_u8` (mimicking the fitter's claim), then `delete()` the rid — the
// code MUST be evicted even though `quantized_active() == false`. Pre-VR-8
// this assertion fails (the code stays resident).
// =========================================================================

#[test]
fn delete_evicts_u8_codes_even_pre_fit_race_window() {
    run_graph_test(
        "delete_evicts_u8_codes_even_pre_fit_race_window",
        delete_evicts_u8_codes_even_pre_fit_race_window_body(),
    );
}

async fn delete_evicts_u8_codes_even_pre_fit_race_window_body() {
    let dim = 16u32;
    // Build a quantization-ENABLED adapter but stay WELL below FIT_THRESHOLD
    // (256) so no fit ever triggers — `quantized_active()` stays `false`.
    let adapter = HnswAdapter::new_with_quantization(
        dim,
        VectorMetric::L2,
        HnswConfig {
            max_elements: 10_000,
            m: 16,
            max_layer: 16,
            ef_construction: 200,
            ef_search: 64,
        },
        Some(VectorQuantization::Sq8),
    );

    // Insert a handful of vectors — nowhere near the fit threshold.
    let data = clustered(8, dim as usize, 4, 0.2, 0xB6_C0_DE_0F);
    let items: Vec<(RecordId, Vec<f32>)> = data
        .iter()
        .enumerate()
        .map(|(i, v)| (rid(i as u64), v.clone()))
        .collect();
    adapter.upsert_batch(&items).await.unwrap();
    assert!(
        !adapter.is_quantized(),
        "test setup: adapter must be PRE-flip (quantized_active == false)"
    );

    // Simulate the race: a concurrent fitter's claim has already landed a
    // code for rid(3)'s internal into `vectors_u8`, but the flip hasn't
    // happened yet. We must read the internal id BEFORE the delete (the
    // delete drops the rid_to_internal entry).
    let target_rid = rid(3);
    let target_internal = {
        let mut found: Option<usize> = None;
        adapter.for_each_rid_to_internal(|r, internal| {
            if r == target_rid {
                found = Some(internal);
            }
        });
        found.expect("rid(3) must be present before delete")
    };
    adapter.test_force_publish_u8(target_internal, vec![0u8; dim as usize]);

    // Sanity: the simulated race left a code resident while still pre-flip.
    // NOTE: we use `test_vectors_u8_contains` (NOT `for_each_vector_u8`):
    // the latter short-circuits on `!is_quantized()` and would hide the
    // resident code, making this regression vacuously pass.
    assert!(
        adapter.test_vectors_u8_contains(target_internal),
        "test setup: simulated fitter claim must have placed a code in vectors_u8"
    );

    // The act under test — `delete()` observes quantized_active() == false.
    adapter.delete(target_rid).await.unwrap();

    // VR-8 (Б-6): the code MUST be evicted unconditionally, NOT gated on
    // quantized_active(). Pre-VR-8 this leaks (remove skipped).
    assert!(
        !adapter.test_vectors_u8_contains(target_internal),
        "VR-8 (Б-6) pre-fit race: after delete(rid(3)) with quantized_active() \
         == false, the deleted internal's u8 codes are still resident in \
         vectors_u8. `delete()` must evict UNCONDITIONALLY — the tombstone is \
         the happens-before authority, not the quantized_active() snapshot."
    );
}

// =========================================================================
// upsert replace on a quantized index: old internal tombstoned
// =========================================================================

#[test]
fn upsert_replace_on_quantized_index() {
    run_graph_test(
        "upsert_replace_on_quantized_index",
        upsert_replace_on_quantized_index_body(),
    );
}

async fn upsert_replace_on_quantized_index_body() {
    let dim = 16u32;
    let adapter = Arc::new(HnswAdapter::new_with_quantization(
        dim,
        VectorMetric::L2,
        HnswConfig {
            max_elements: 10_000,
            m: 16,
            max_layer: 16,
            ef_construction: 200,
            ef_search: 64,
        },
        Some(VectorQuantization::Sq8),
    ));

    let data = clustered(300, dim as usize, 12, 0.2, 0xFEEDFACE);
    let items: Vec<(RecordId, Vec<f32>)> = data
        .iter()
        .enumerate()
        .map(|(i, v)| (rid(i as u64), v.clone()))
        .collect();
    adapter.upsert_batch(&items).await.unwrap();
    crate::hnsw_adapter::await_fitted(&adapter).await;
    assert!(adapter.is_quantized());

    // Replace rid(10) with a new vector.
    let new_vec: Vec<f32> = (0..dim).map(|i| (i as f32) * 0.1).collect();
    adapter.upsert(rid(10), &new_vec).await.unwrap();

    // Search for the NEW vector — rid(10) must be the top-1.
    // Query the NEW vector. On a lossy SQ8 index a strict top-1 self-query is
    // stochastic (hnsw_rs's unseedable RNG + quantization occasionally rank a
    // neighbour equal-or-closer to the *quantized* query), so we assert the
    // replace is RETRIEVABLE — rid(10) appears in a small top-k with generous
    // ef — rather than over-asserting an exact rank a compressed index cannot
    // guarantee. This still fails hard if the replace lost the new vector
    // (old code served / rid absent), which is what the test guards.
    let opts = SearchOpts {
        ef_search: Some(128),
        oversample: None,
    };
    let res = adapter.search(&new_vec, 5, opts, None).await.unwrap();
    assert!(!res.is_empty(), "search returned empty after replace");
    assert!(
        res.iter().any(|(r, _)| *r == rid(10)),
        "replaced rid(10) not retrievable for its new vector; got {:?}",
        res.iter().map(|(r, _)| *r).collect::<Vec<_>>()
    );
}

// =========================================================================
// #418 — memory regression: f32 graph is freed post-fit (SQ8 memory win)
// =========================================================================
//
// The #412 bench found SQ8 RSS > f32 RSS because the f32 graph stayed
// resident on top of the u8 graph. #418 drops the f32 graph post-fit. This
// test asserts the drop deterministically via `f32_graph_present()` — a
// stronger check than a flaky RSS sample — and covers three regimes:
//  1. non-quant adapter: f32 graph NEVER dropped (back-compat).
//  2. quant adapter pre-fit: f32 graph resident.
//  3. quant adapter post-fit: f32 graph DROPPED; search still works.

#[test]
fn f32_graph_present_non_quant_never_drops() {
    run_graph_test(
        "f32_graph_present_non_quant_never_drops",
        f32_graph_present_non_quant_never_drops_body(),
    );
}

async fn f32_graph_present_non_quant_never_drops_body() {
    // A non-quant adapter never drops its f32 graph — bit-for-bit back-compat
    // with the pre-#418 legacy path.
    let dim = 8u32;
    let adapter = HnswAdapter::new(dim, VectorMetric::L2, HnswConfig::default());
    for i in 0..10u64 {
        let v: Vec<f32> = (0..dim).map(|j| (i + j as u64) as f32).collect();
        adapter.upsert(rid(i), &v).await.unwrap();
    }
    assert!(
        adapter.f32_graph_present(),
        "non-quant adapter must retain its f32 graph forever"
    );
    // Search still works on the f32 path.
    let q: Vec<f32> = (0..dim).map(|j| j as f32).collect();
    let res = adapter
        .search(&q, 3, SearchOpts::default(), None)
        .await
        .unwrap();
    assert_eq!(res.len(), 3);
}

#[test]
fn f32_graph_dropped_after_fit_and_search_survives() {
    run_graph_test(
        "f32_graph_dropped_after_fit_and_search_survives",
        f32_graph_dropped_after_fit_and_search_survives_body(),
    );
}

async fn f32_graph_dropped_after_fit_and_search_survives_body() {
    // Quant adapter: f32 graph dropped post-fit, but search/upsert/delete
    // continue to work through the u8 path. This is the core #418 regression:
    // the drop must NOT break the post-fit path, and must NOT cause UAF under
    // the in-flight readers that held a `load_full()` Arc.
    let dim = 24u32;
    let adapter = Arc::new(HnswAdapter::new_with_quantization(
        dim,
        VectorMetric::Cosine,
        HnswConfig {
            max_elements: 10_000,
            m: 16,
            max_layer: 16,
            ef_construction: 200,
            ef_search: 64,
        },
        Some(VectorQuantization::Sq8),
    ));

    // Cross the threshold → fit fires → f32 graph dropped.
    let data = clustered(300, dim as usize, 12, 0.2, 0x418418);
    let items: Vec<(RecordId, Vec<f32>)> = data
        .iter()
        .enumerate()
        .map(|(i, v)| (rid(i as u64), v.clone()))
        .collect();
    adapter.upsert_batch(&items).await.unwrap();
    crate::hnsw_adapter::await_fitted(&adapter).await;
    assert!(adapter.is_quantized(), "adapter did not fit");
    assert!(
        !adapter.f32_graph_present(),
        "f32 graph must be dropped post-fit"
    );

    // Post-fit search works (u8 graph + rescore path).
    let q = &data[0];
    let res = adapter
        .search(q, 5, SearchOpts::default(), None)
        .await
        .unwrap();
    assert_eq!(res.len(), 5);
    // Query's own rid (0) must be in the top-5.
    assert!(
        res.iter().any(|(r, _)| *r == rid(0)),
        "query's own rid missing from post-fit top-5"
    );

    // Post-fit upsert works (goes to the u8 path; f32 graph absent).
    let new_vec: Vec<f32> = (0..dim).map(|i| (i as f32) * 0.05).collect();
    adapter.upsert(rid(10_000), &new_vec).await.unwrap();
    // Post-fit delete works (drops codes from vectors_u8).
    adapter.delete(rid(0)).await.unwrap();

    // The f32 graph stays dropped across all these ops.
    assert!(
        !adapter.f32_graph_present(),
        "f32 graph must stay dropped across post-fit ops"
    );
}

// =========================================================================
// #423 (Б-1) — regression: fit-window vectors ARE inserted into the u8
// graph. Dataset >512 so search takes the GRAPH path (not brute-force):
// QUANT_BRUTE_FORCE_MAX == FIT_THRESHOLD * 2 == 512.
// =========================================================================
//
// Before the fix, the fit catch-up loop and the upsert self-migration path
// populated `vectors_u8` WITHOUT inserting the corresponding u8 graph node.
// A vector that entered `vectors_u8` after the fitter's delta scan was
// invisible to graph-search forever (and rode into the v2 snapshot as a
// hole). Brute-force (len <= 512) masked the bug. This test forces the
// GRAPH path by exceeding 512 vectors, then self-queries every vector with
// a generous ef: a PRESENT vector self-retrieves within the top-k with
// overwhelming probability, while a genuinely LOST vector (no graph node)
// never appears at any k. `missing == 0` is the no-loss invariant.

#[test]
fn concurrent_upsert_across_fit_window_graph_path_no_loss() {
    run_graph_test(
        "concurrent_upsert_across_fit_window_graph_path_no_loss",
        concurrent_upsert_across_fit_window_graph_path_no_loss_body(),
    );
}

async fn concurrent_upsert_across_fit_window_graph_path_no_loss_body() {
    let dim = 24u32;
    let adapter = Arc::new(HnswAdapter::new_with_quantization(
        dim,
        VectorMetric::L2,
        HnswConfig {
            max_elements: 10_000,
            m: 16,
            max_layer: 16,
            ef_construction: 200,
            ef_search: 64,
        },
        Some(VectorQuantization::Sq8),
    ));

    // 600 vectors — crosses FIT_THRESHOLD (256) AND exceeds
    // QUANT_BRUTE_FORCE_MAX (512), so post-fit search MUST take the graph
    // path. 8 concurrent tasks race the fit transition.
    let n = 600usize;
    let data = clustered(n, dim as usize, 24, 0.2, 0x0BEE_F423);
    let n_tasks = 8usize;
    let per_task = data.len() / n_tasks;
    let adapter_for_tasks = Arc::clone(&adapter);

    let mut handles = Vec::new();
    for t in 0..n_tasks {
        let adapter = Arc::clone(&adapter_for_tasks);
        let chunk: Vec<(RecordId, Vec<f32>)> = data[t * per_task..(t + 1) * per_task]
            .iter()
            .enumerate()
            .map(|(j, v)| (rid((t * per_task + j) as u64), v.clone()))
            .collect();
        handles.push(tokio::spawn(async move {
            adapter.upsert_batch(&chunk).await.expect("upsert_batch");
        }));
    }
    for h in handles {
        h.await.unwrap();
    }

    // The adapter MUST have fitted (600 > 256).
    crate::hnsw_adapter::await_fitted(&adapter).await;
    assert!(adapter.is_quantized(), "adapter did not fit under load");

    // CRITICAL: confirm the test exercises the GRAPH path, not brute-force.
    // len() == next_id - deleted_count; with 600 upserts and no deletes,
    // len() == 600 > 512 == QUANT_BRUTE_FORCE_MAX → graph path. If this
    // ever flips to <= 512 the test would silently mask Б-1.
    let live = adapter.len();
    assert!(
        live > 512,
        "test must take the GRAPH path: len()={live} must be > 512 (QUANT_BRUTE_FORCE_MAX); \
         otherwise brute-force masks the bug"
    );

    // #423 (Б-1) DETERMINISTIC no-loss check: every upserted internal MUST
    // have a node in `hnsw_u8`. Before the fix, the fit catch-up loop and
    // the upsert self-migration path populated `vectors_u8` WITHOUT
    // inserting the u8 graph node — so `get_nb_point()` would be LESS than
    // the number of upserted vectors. We assert EXACT equality (no HNSW
    // approximation involved — this is a direct node-count check).
    //
    // `hnsw_rs::get_nb_point` returns the total number of inserted DataPoints
    // (every `parallel_insert`/`insert` call adds one). With 600 upserts and
    // no deletes, the graph MUST hold exactly `n` nodes.
    let graph_nodes = adapter.hnsw_u8_handle().expect("fitted").get_nb_point();
    assert_eq!(
        graph_nodes,
        n,
        "Б-1: u8 graph has {graph_nodes} nodes but {n} vectors were upserted — \
         {missing} vectors lost their graph node during the concurrent fit transition. \
         Graph path was exercised (len={live} > 512).",
        missing = n.saturating_sub(graph_nodes)
    );

    // Search sanity: the graph must return results (the path is exercised
    // since len > 512). We do NOT assert missing==0 here because hnsw_rs's
    // unseedable layer RNG can leave a handful of nodes unreachable at
    // search time even when ALL nodes are present in the graph (confirmed
    // via `get_nb_point()` above — the deterministic check). The
    // node-count assertion is the Б-1 invariant; this is a recall smoke.
    let opts = SearchOpts {
        ef_search: Some(512),
        oversample: None,
    };
    let res = adapter.search(&data[0], 10, opts, None).await.unwrap();
    assert!(
        !res.is_empty(),
        "graph search returned empty on a 600-node graph"
    );
}

// =========================================================================
// #423 (Б-3) — regression: a pre-flip upsert that completes its f32 insert
// AFTER the fitter's convergence check must NOT observe a dropped f32 graph.
// Before the fix, `vectors_u8.len()` (inflated by post-flip upserts) drove
// the convergence check, the loop exited early, the f32 graph was dropped
// (`hnsw.store(None)`) before the pre-flip upsert's `hnsw.load_full()` →
// `Internal("f32 graph absent on non-quantized path")` on a legit commit.
//
// This test reproduces the race statistically: many concurrent upserts
// across the fit boundary, asserting NONE of them returns an Internal
// error. Under the old convergence metric the race was reproducible; under
// the migrated_pre_flip metric the f32 graph is dropped ONLY after every
// pre-flip internal has landed, so no in-flight upsert can miss it.
// =========================================================================

#[test]
fn concurrent_upsert_across_fit_no_f32_graph_absent_error() {
    run_graph_test(
        "concurrent_upsert_across_fit_no_f32_graph_absent_error",
        concurrent_upsert_across_fit_no_f32_graph_absent_error_body(),
    );
}

async fn concurrent_upsert_across_fit_no_f32_graph_absent_error_body() {
    let dim = 16u32;
    let adapter = Arc::new(HnswAdapter::new_with_quantization(
        dim,
        VectorMetric::L2,
        HnswConfig {
            max_elements: 10_000,
            m: 16,
            max_layer: 16,
            ef_construction: 200,
            ef_search: 64,
        },
        Some(VectorQuantization::Sq8),
    ));

    // 16 tasks, each upserting ~40 vectors one-at-a-time (single `upsert`,
    // not batch) to maximize the window where a pre-flip upsert is in
    // flight between its initial `quantized_active()` check and its f32
    // `hnsw.load_full()`. 640 vectors total crosses the fit threshold.
    let n = 640usize;
    let data = Arc::new(clustered(n, dim as usize, 16, 0.2, 0x00B3_C423));
    let n_tasks = 16usize;
    let per_task = data.len() / n_tasks;

    let error_count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0usize));
    let mut handles = Vec::new();
    for t in 0..n_tasks {
        let adapter = Arc::clone(&adapter);
        let ec = Arc::clone(&error_count);
        let data = Arc::clone(&data);
        let chunk_start = t * per_task;
        let chunk_end = (t + 1) * per_task;
        handles.push(tokio::spawn(async move {
            for j in chunk_start..chunk_end {
                let v = &data[j];
                // Single upserts (not batch) widen the race window: each
                // upsert checks `quantized_active()`, then later does
                // `hnsw.load_full()` on the f32 path. If the fitter drops
                // the f32 graph in between (Б-3), this returns Internal.
                if adapter.upsert(rid(j as u64), v).await.is_err() {
                    ec.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
            }
        }));
    }
    for h in handles {
        h.await.unwrap();
    }

    let errors = error_count.load(std::sync::atomic::Ordering::Relaxed);
    crate::hnsw_adapter::await_fitted(&adapter).await;
    assert!(
        adapter.is_quantized(),
        "adapter did not fit under load (test setup failure)"
    );
    assert_eq!(
        errors, 0,
        "concurrent upserts across the fit boundary returned {errors} Internal error(s) \
         (Б-3 regression: the f32 graph was dropped before a pre-flip upsert's \
         `hnsw.load_full()` completed). migrated_pre_flip convergence metric must \
         guarantee the f32 graph stays until every pre-flip internal has landed."
    );
}

// =========================================================================
// #2637 — ordinary post-filter `search` during the SQ8 fit-transition
// window. The u8 graph/index is incomplete there: a pre-flip internal may
// have NO u8 code (the f32 row is still resident) and/or NO u8 graph node
// (code claimed, fitter's batch insert pending). Both the small exact
// brute-force route (len <= 512, scans ONLY vectors_u8) and the large u8
// graph route (len > 512) silently drop such rows. The fix routes `search`
// through one shared decision (`search_quantized_routed`): during the
// transition it scores every live RID exactly via the pre-filter scorer,
// on BOTH scales AND on the transient-None retry; staged merging and the
// sort/truncate tail run unchanged.
//
// Deterministic recreation of the window on a FULLY SETTLED adapter:
// `test_simulate_catchup_window` (code removed + f32 row re-inserted =
// the missing-code hole) and `test_publish_pending_graph_node` (code
// resident, graph node absent = the pending-node hole), with the
// `fit_in_flight` flag raised via the RAII seam. The live count AT SEARCH
// TIME sits exactly on the boundary: `clustered(n + 1, ...)` real live
// vectors minus the deletion edge leave `len() == n`, n = 512 (last
// brute-force row) or 513 (first graph row). The pending row is synthetic
// and does NOT increment `next_id`. k = 520 covers every live
// row, so the route must return ALL of them exactly.
// =========================================================================

#[test]
fn search_transition_exact_route_on_both_scales() {
    run_graph_test(
        "search_transition_exact_route_on_both_scales",
        search_transition_exact_route_on_both_scales_body(),
    );
}

async fn search_transition_exact_route_on_both_scales_body() {
    let dim = 8u32;
    // Boundary on the live count AT SEARCH TIME: n + 1 real live vectors,
    // minus the deleted one → len() == n, n = 512 (small exact route) or
    // 513 (first u8-graph route). One loop, same contract for both.
    for &n in &[512usize, 513usize] {
        let adapter = Arc::new(HnswAdapter::new_with_quantization(
            dim,
            VectorMetric::L2,
            HnswConfig {
                max_elements: 10_000,
                m: 16,
                max_layer: 16,
                ef_construction: 200,
                ef_search: 64,
            },
            Some(VectorQuantization::Sq8),
        ));

        let data = clustered(n + 1, dim as usize, 12, 0.2, 0x2637_5EED + n as u64);
        let items: Vec<(RecordId, Vec<f32>)> = data
            .iter()
            .enumerate()
            .map(|(i, v)| (rid(i as u64), v.clone()))
            .collect();
        adapter.upsert_batch(&items).await.unwrap();
        crate::hnsw_adapter::await_fitted(&adapter).await;
        assert!(adapter.is_quantized(), "n={n}: adapter did not fit");
        assert_eq!(
            adapter.len(),
            n + 1,
            "n={n}: test setup requires {} REAL live vectors",
            n + 1
        );

        // Deletion edge: a tombstoned rid must never surface, on any route.
        // The live count lands EXACTLY on the route boundary.
        adapter.delete(rid(3)).await.unwrap();
        assert_eq!(adapter.len(), n, "n={n}: deletion must drop live count");

        // Hole class 1 — missing code: rid(7)'s u8 code is gone, its f32
        // row is resident. Pre-fix: the small route scans only vectors_u8
        // (row dropped); the large route reaches its graph node but the
        // rescore finds no code (row dropped).
        let target_rid = rid(7);
        let target_internal = {
            let mut found: Option<usize> = None;
            adapter.for_each_rid_to_internal(|r, internal| {
                if r == target_rid {
                    found = Some(internal);
                }
            });
            found.expect("rid(7) must resolve to an internal id")
        };
        adapter.test_simulate_catchup_window(target_internal, data[7].clone());
        assert!(
            !adapter.test_vectors_u8_contains(target_internal),
            "n={n}: test setup: the u8 code must be absent"
        );

        // Hole class 2 — pending node: an EXTRA internal with a resident
        // code and rid mapping but NO u8 graph node. Synthetic: `next_id`
        // is NOT bumped, so `len()` stays n. Pre-fix the large route
        // drops the row (its node is unreachable); the small route would
        // return it — exactly the scale asymmetry the shared route
        // removes.
        let pending_internal = 10_000usize;
        let pending_rid = rid(9000);
        let pending_vec: Vec<f32> = (0..dim).map(|j| 9.0 + j as f32).collect();
        let codes = adapter
            .quantizer()
            .expect("n={n}: quantizer live")
            .quantize(&pending_vec);
        adapter.test_publish_pending_graph_node(pending_internal, pending_rid, codes);

        // The transition window: raise the fit flag (RAII clears it).
        let _fit_flag = adapter.test_force_fit_in_flight();

        // k = 0 edge: empty on every route.
        let res = adapter
            .search(&data[7], 0, SearchOpts::default(), None)
            .await
            .unwrap();
        assert!(res.is_empty(), "n={n}: k = 0 must yield an empty result");

        // k = 520 covers every live row: the exact route must return ALL
        // of them — n real live + 1 pending — with the missing-code row
        // scored EXACTLY (f32 distance 0.0 to itself) first.
        let opts = SearchOpts {
            ef_search: Some(128),
            oversample: None,
        };
        let res = adapter
            .search(&data[7], 520, opts, None)
            .await
            .expect("search in transition");
        assert_eq!(
            res.len(),
            n + 1,
            "n={n}: exact transition route must return every live row \
             (missing-code + pending-node holes closed), got {}",
            res.len()
        );
        assert_eq!(
            res[0],
            (target_rid, 0.0),
            "n={n}: the missing-code row must rank first with the true f32 \
             distance 0.0 (pre-fix the u8-only routes dropped it)"
        );
        assert!(
            res.iter().any(|(r, _)| *r == pending_rid),
            "n={n}: a code resident without a graph node must be scored"
        );
        assert!(
            !res.iter().any(|(r, _)| *r == rid(3)),
            "n={n}: tombstoned rid(3) surfaced in transition results"
        );
        let mut seen = shamir_collections::TFxSet::<RecordId>::with_hasher(
            shamir_types::types::common::THasher::default(),
        );
        for (r, _) in &res {
            assert!(seen.insert(*r), "n={n}: duplicate rid {r:?} in results");
        }
        for w in res.windows(2) {
            assert!(w[0].1 <= w[1].1, "n={n}: results must stay sorted");
        }

        // Staged edge: the caller's un-committed staged vectors merge with
        // the committed transition results (read-your-own-writes), and the
        // final sort/truncate keeps the staged self-hit at distance 0.0.
        let staged = vec![(rid(7777), data[7].clone())];
        let res2 = adapter
            .search(&data[7], 520, opts, Some(&staged))
            .await
            .expect("staged search in transition");
        assert_eq!(
            res2.len(),
            n + 2,
            "n={n}: staged rows must join the committed results"
        );
        assert!(
            res2.contains(&(rid(7777), 0.0)),
            "n={n}: the staged self-hit must be scored exactly"
        );
        assert_eq!(res2[0].1, 0.0, "n={n}: a zero-distance row must lead");

        // Settled control: drop the flag — the window closes, the route
        // boundary decides the scale. k = 520 covers every live row on the
        // small route (n = 512 ≤ QUANT_BRUTE_FORCE_MAX): the synthetic
        // pending row's code IS resident in vectors_u8, so it surfaces.
        // On the graph route (n = 513) its missing node keeps it out. The
        // missing-code row has NO code on either route, so it never
        // surfaces once the exact transition route is gone.
        drop(_fit_flag);
        let res3 = adapter
            .search(&data[0], 520, opts, None)
            .await
            .expect("settled search");
        assert_eq!(
            res3.iter().any(|(r, _)| *r == pending_rid),
            n == 512,
            "n={n}: settled route must surface the pending row iff the \
             small exact route runs (n == 512)"
        );
        assert!(
            !res3.iter().any(|(r, _)| *r == target_rid),
            "n={n}: settled route must not return a row with no u8 code"
        );
        assert!(!res3.is_empty(), "n={n}: settled route returned empty");
        assert!(
            !res3.iter().any(|(r, _)| *r == rid(3)),
            "n={n}: tombstoned rid(3) surfaced in settled results"
        );
    }
}

// =========================================================================
// Regression: a `search` request that committed to the SMALL f32
// brute-force branch on a stale `quantized_active() == false` must RE-CHECK
// the flag after its `vectors` scan. A concurrent fit can publish
// `is_fitted` (Release) and DRAIN the f32 `vectors` map between the
// dispatch check and the scan; pre-fix the resumed request scanned the
// drained map and silently returned only the staged rows. The recheck
// routes through `search_quantized_routed` (a VALUE, so the staged merge
// still runs). Fixture: the shared fit hook parks the fitter at snapshot,
// the instance gate parks the search before the scan; resuming the fitter
// forces a REAL publish + drain while the search waits.
// =========================================================================
#[test]
fn small_scan_fit_transition_recheck_routes_quantized() {
    run_graph_test(
        "small_scan_fit_transition_recheck_routes_quantized",
        small_scan_fit_transition_recheck_routes_quantized_body(),
    );
}

async fn small_scan_fit_transition_recheck_routes_quantized_body() {
    let dim = 16u32;
    let adapter = Arc::new(HnswAdapter::new_with_quantization(
        dim,
        VectorMetric::L2,
        HnswConfig {
            max_elements: 10_000,
            m: 16,
            max_layer: 16,
            ef_construction: 200,
            ef_search: 64,
        },
        Some(VectorQuantization::Sq8),
    ));

    // Park the fitter at its snapshot pass BEFORE inserting the 256-row
    // batch, so the batch's threshold-crossing fit cannot publish or drain
    // until we release it.
    let hook = crate::hnsw_adapter::install_fit_test_hook(&adapter);
    let data = clustered(256, dim as usize, 12, 0.2, 0x5EA1_0001);
    for (i, v) in data.iter().enumerate() {
        adapter.upsert(rid(i as u64), v).await.expect("populate");
    }
    assert_eq!(adapter.len(), 256, "exactly BRUTE_FORCE_MAX live rows");
    tokio::time::timeout(std::time::Duration::from_secs(5), hook.entered.notified())
        .await
        .expect("fitter never reached the snapshot pause");
    assert!(!adapter.is_quantized(), "fitter parked pre-flip");

    // BEFORE control: the un-raced small brute-force branch returns all
    // 256 committed rows (f32-exact scoring).
    let before = adapter
        .search(&data[0], 257, SearchOpts::default(), None)
        .await
        .expect("pre-fit search");
    assert_eq!(
        before.len(),
        256,
        "pre-fit small branch must return all committed rows"
    );

    // Park a staged request between the dispatch check and the `vectors`
    // scan (still pre-flip: the fitter holds at the snapshot pause).
    let gate = adapter.install_small_scan_gate();
    let staged = vec![(rid(9999), data[0].clone())];
    let adapter_search = Arc::clone(&adapter);
    let query = data[0].clone();
    let search_handle = tokio::spawn(async move {
        adapter_search
            .search(&query, 257, SearchOpts::default(), Some(&staged))
            .await
    });
    let reached = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !gate.arrived.load(std::sync::atomic::Ordering::SeqCst) {
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert!(
        reached.is_ok(),
        "search never reached the small-branch seam"
    );

    // Resume the fitter: REAL publication + catch-up drain of `vectors`
    // while the search sits parked past its dispatch check.
    hook.release.notify_one();
    crate::hnsw_adapter::await_fitted(&adapter).await;
    crate::hnsw_adapter::clear_fit_test_hook(&adapter);
    assert!(
        adapter.is_quantized(),
        "test setup: adapter should have fitted"
    );
    assert!(
        !adapter.f32_graph_present(),
        "test setup: f32 graph should be dropped post-fit"
    );
    // Drain observed: the f32 buffer must be empty after the fit settles.
    let mut f32_left = 0usize;
    adapter.for_each_vector(|_, _| f32_left += 1);
    assert_eq!(f32_left, 0, "fit must drain the f32 vectors buffer");

    gate.notify.notify_one();
    let results = tokio::time::timeout(std::time::Duration::from_secs(10), search_handle)
        .await
        .expect("search task hung past 10s after seam release")
        .expect("search task panicked")
        .expect("search returned an error");

    // The staged row merges with exact f32 distance 0.0.
    assert!(
        results.contains(&(rid(9999), 0.0)),
        "staged row must merge on the rechecked route; got {results:?}"
    );
    // Quantized code distances are NOT assumed zero: compare the committed
    // output (staged row stripped) against the settled post-fit baseline
    // (same query, same k), both in the route's stable output order.
    let settled = adapter
        .search(&data[0], 257, SearchOpts::default(), None)
        .await
        .expect("settled post-fit search");
    let committed: Vec<_> = results
        .iter()
        .filter(|(r, _)| *r != rid(9999))
        .copied()
        .collect();
    assert_eq!(
        committed, settled,
        "drained-scan recheck must return the SAME committed rows as the \
         settled post-fit route (pre-fix it returned only staged rows)"
    );
    assert_eq!(committed.len(), 256, "all committed rows must return");
    assert!(
        !settled.iter().any(|(r, _)| *r == rid(9999)),
        "staged rid must not leak into the staged-less baseline"
    );
    adapter.clear_small_scan_gate();
}
