//! rv_index_7bb73da5 / rv_index_da21c946 — threshold-crossing upsert must
//! NOT await the background fit.
//!
//! `upsert`/`upsert_batch` trigger a DEFERRED fit (`schedule_fit`) once the
//! live count crosses [`FIT_THRESHOLD`] (256); the upsert caller must return
//! immediately while the fit runs in the background. A regression that made
//! the upsert path await the fit inline would stall ingest for the whole
//! (expensive) quantizer-fit + u8-graph build.
//!
//! Oracle: the fit-side test hook (`install_fit_test_hook`). The fit task
//! parks at the hook gate (`hook.entered` / `hook.release`) right after
//! snapshotting and BEFORE any fit work. The test parks the fit there and
//! JOINs the upsert task with a timeout: since the fit stays parked until
//! AFTER the join, any upsert that awaited the fit inline would keep the
//! join from completing and the timeout fires deterministically (no
//! racy `is_finished()` polling).

use crate::adapter::{SearchOpts, VectorAdapter};
use crate::hnsw_adapter::{
    clear_fit_test_hook, install_fit_test_hook, wait_for_fit, HnswAdapter, HnswConfig,
};
use shamir_index_core::kind::{VectorMetric, VectorQuantization};
use shamir_types::types::record_id::RecordId;
use std::sync::Arc;
use std::time::Duration;

fn rid(n: u64) -> RecordId {
    RecordId((n as u128).to_be_bytes())
}

fn vec8(seed: u64) -> Vec<f32> {
    let mut v = Vec::with_capacity(8);
    let mut s = seed;
    for _ in 0..8 {
        s = s
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        v.push(((s >> 33) as f32) / (u32::MAX as f32) - 0.5);
    }
    v
}

#[tokio::test]
async fn rv_index_7bb73da5_threshold_upsert_does_not_await_fit() {
    let dim = 8u32;
    // 300 > FIT_THRESHOLD (256) → the batch crosses the fit threshold.
    let n = 300u64;
    let adapter = Arc::new(HnswAdapter::new_with_quantization(
        dim,
        VectorMetric::L2,
        HnswConfig {
            max_elements: 5000,
            ..Default::default()
        },
        Some(VectorQuantization::Sq8),
    ));

    let hook = install_fit_test_hook(&adapter);
    // Register on `entered` BEFORE spawning so the fit task's `notify_one`
    // cannot race past an unregistered waiter (Notify permit semantics).
    let entered = hook.entered.notified();

    let upserts = {
        let adapter = Arc::clone(&adapter);
        tokio::spawn(async move {
            for i in 0..n {
                adapter
                    .upsert(rid(i), &vec8(i))
                    .await
                    .expect("threshold upsert");
            }
        })
    };

    // The fit task reached the hook gate (snapshot done, fit paused).
    tokio::time::timeout(Duration::from_secs(10), entered)
        .await
        .expect("fit task must reach the hook gate");

    // THE REGRESSION: the fit is still PARKED at the gate (released only
    // below), so the join below can only complete if every threshold-crossing
    // upsert already returned WITHOUT awaiting the fit. If the upsert path
    // awaited the fit inline, the join times out and the test fails
    // deterministically.
    tokio::time::timeout(Duration::from_secs(60), upserts)
        .await
        .expect(
            "upsert task must finish while the fit is parked at the gate — if the \
         upsert path awaited the fit inline, the fit would still be parked and \
         this join would time out",
        )
        .expect("upsert task ok");
    assert!(
        !adapter.is_quantized(),
        "fit is still parked at the hook gate — nothing may be published yet"
    );

    // Release the fit; it must complete and publish the quantized graph.
    hook.release.notify_one();
    tokio::time::timeout(Duration::from_secs(30), wait_for_fit(&adapter))
        .await
        .expect("fit must complete after release");
    assert!(adapter.is_quantized(), "adapter must be quantized post-fit");

    clear_fit_test_hook(&adapter);
}

// =========================================================================
// Regression: the SQ8 fit-transition exact scorer (both routes — the
// ordinary post-filter `search` route and the co-filter route) must run
// its candidate collection + O(rows × dim) scoring on the BLOCKING POOL,
// not inline on an async worker. Pre-fix the scorer ran inline inside the
// awaited request: on a current_thread runtime that stalls the ONLY
// worker for the whole scan — every other task (including the one waiting
// on the scorer) is starved until it finishes.
//
// Oracle: an instance rendezvous gate fires from the START of the
// blocking closure. This `#[tokio::test]` runs on a current_thread
// runtime; awaiting the `started` oneshot can only complete while the
// search task is PARKED in `spawn_blocking`. Two failure modes are
// excluded deterministically: an INLINE scorer WITH the seam cannot be
// released until its blocking `recv_timeout` elapses (the worker is
// occupied, so the parked task cannot make progress and the no-finish
// assert fires), and the PRE-FIX code WITHOUT the hook never sends at
// all, so the rendezvous hits the async 5 s timeout. Neither hangs.
// =========================================================================
#[tokio::test]
async fn transition_scorer_runs_on_blocking_pool_not_inline() {
    let dim = 8u32;
    let n = 300u64; // > FIT_THRESHOLD → real fit publishes codes + quantizer
    let adapter = Arc::new(HnswAdapter::new_with_quantization(
        dim,
        VectorMetric::L2,
        HnswConfig {
            max_elements: 5000,
            ..Default::default()
        },
        Some(VectorQuantization::Sq8),
    ));

    // REAL fit: publish the quantizer and u8 codes for every row.
    for i in 0..n {
        adapter.upsert(rid(i), &vec8(i)).await.expect("populate");
    }
    tokio::time::timeout(Duration::from_secs(30), wait_for_fit(&adapter))
        .await
        .expect("fit must complete");
    assert!(adapter.is_quantized(), "adapter must be quantized post-fit");

    // Present the SQ8 transition window deterministically: fitted codes
    // resident AND `fit_in_flight` raised → `sq8_transition_active()` true.
    let _flight = adapter.test_force_fit_in_flight();

    let query = vec8(424242);
    let staged = vec![(rid(9999), vec8(424242))];

    // PUBLIC search route (allow = None → every live row) + staged row.
    let (rx_started, tx_release) = adapter.install_transition_gate();
    let adapter_search = Arc::clone(&adapter);
    let q = query.clone();
    let search_task = tokio::spawn(async move {
        adapter_search
            .search(&q, 301, SearchOpts::default(), Some(&staged))
            .await
    });

    // THE REGRESSION: the closure must START on the blocking pool while
    // this current_thread worker stays free to poll the rendezvous. An
    // inline scorer WITH the seam could not be released until its
    // blocking `recv_timeout` elapsed; the pre-fix code WITHOUT the hook
    // never sends, so this rendezvous hits the async 5 s timeout.
    tokio::time::timeout(Duration::from_secs(5), rx_started)
        .await
        .expect(
            "transition scorer must START on the blocking pool; an inline \
             scorer would stall the current_thread worker and this \
             rendezvous would time out",
        )
        .expect("transition scorer rendezvous cancelled");
    // Parked on the gate: the search task must NOT have finished.
    assert!(
        !search_task.is_finished(),
        "search finished while the transition scorer was parked on the gate"
    );
    tx_release.send(()).expect("release the transition scorer");

    let results = tokio::time::timeout(Duration::from_secs(30), search_task)
        .await
        .expect("search must finish after release")
        .expect("search task panicked")
        .expect("search returned an error");

    // Exactness incl. staged: committed rows equal the settled exact
    // baseline (`search_prefilter` over the live rows, same scorer);
    // quantized code distances are NOT assumed zero. Staged merges at
    // exact f32 distance 0.0.
    let live = VectorAdapter::live_ids(adapter.as_ref()).unwrap_or_default();
    let baseline = adapter
        .search_prefilter(&query, 301, &live)
        .await
        .expect("settled exact baseline");
    let committed: Vec<_> = results
        .iter()
        .filter(|(r, _)| *r != rid(9999))
        .copied()
        .collect();
    // Compare RID-sorted: the two routes may order tied distances
    // differently (allow-set enumeration vs live-ids enumeration).
    let rid_sorted = |mut v: Vec<(RecordId, f32)>| {
        v.sort_by_key(|(r, _)| *r);
        v
    };
    assert_eq!(
        committed.len(),
        n as usize,
        "all committed rows must return"
    );
    assert_eq!(
        rid_sorted(committed),
        rid_sorted(baseline),
        "the `search` transition route must return the EXACT committed rows"
    );
    assert!(
        results.contains(&(rid(9999), 0.0)),
        "staged row must merge at exact f32 distance 0.0; got {results:?}"
    );
    adapter.clear_transition_gate();

    // CO-FILTER route (allow = Some, moved in as an Arc — no large clone):
    // same rendezvous proof, then exactness against the same scorer over
    // the full candidate allow-set.
    let candidates: Vec<RecordId> = (0..n).map(rid).collect();
    let (rx_started2, tx_release2) = adapter.install_transition_gate();
    let adapter_cofilter = Arc::clone(&adapter);
    let q2 = query.clone();
    let cands = candidates.clone();
    let cofilter_task = tokio::spawn(async move {
        adapter_cofilter
            .search_cofilter(&q2, 301, None, &cands)
            .await
    });
    tokio::time::timeout(Duration::from_secs(5), rx_started2)
        .await
        .expect(
            "co-filter transition scorer must also run on the blocking pool; \
             an inline scorer would stall the current_thread worker and \
             this rendezvous would time out",
        )
        .expect("co-filter rendezvous cancelled");
    // Parked on the gate: the co-filter task must NOT have finished.
    assert!(
        !cofilter_task.is_finished(),
        "co-filter finished while the transition scorer was parked on the gate"
    );
    tx_release2
        .send(())
        .expect("release the co-filter transition scorer");
    let cofiltered = tokio::time::timeout(Duration::from_secs(30), cofilter_task)
        .await
        .expect("co-filter must finish after release")
        .expect("co-filter task panicked")
        .expect("co-filter returned an error");
    let cof_baseline = adapter
        .search_prefilter(&query, 301, &candidates)
        .await
        .expect("co-filter exact baseline");
    assert_eq!(
        rid_sorted(cofiltered),
        rid_sorted(cof_baseline),
        "the co-filter transition route must return the EXACT allowed rows"
    );
    adapter.clear_transition_gate();
    drop(_flight);
}
