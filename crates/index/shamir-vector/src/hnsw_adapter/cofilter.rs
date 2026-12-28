use super::adapter::HnswAdapter;
use super::config::{ShamirDist, MAX_EF_SEARCH, MAX_TOPK};
#[cfg(test)]
use super::search::TEST_SEARCH_F32_GATE;
use crate::adapter::{VectorAdapter, VectorError};
use crate::quantized_dist::RescoreCtx;
use hnsw_rs::anndists::dist::distances::Distance;
use shamir_types::types::common::THasher;
use shamir_types::types::record_id::RecordId;
use std::borrow::Cow;
use std::sync::atomic::Ordering;
use std::sync::Arc;

/// Co-filter ef-overscan multiplier. `search_filter` can return < knbn under
/// tight filters (layer-0-only application + post-hoc drop). We compensate by
/// requesting `ef = max(ef_base, k * CO_FILTER_EF_MULTIPLIER)` so the graph
/// traversal explores enough candidates to fill the result.
///
/// 8× empirically covers 90%+ of cases where the allow-set is 1–5% of the
/// dataset (validated in the overscan contract test). Combined with the retry
/// widening in the engine, this ensures recall is not catastrophically degraded.
pub const CO_FILTER_EF_MULTIPLIER: u32 = 8;

/// Threshold: if the candidate set (from secondary index) has at most this many
/// RIDs, the pre-filter path (exact SIMD brute-force over the candidates) is
/// chosen. Above this threshold, co-filter (HNSW search_filter) is preferred.
///
/// 4096 is the sweet spot: exact SIMD over 4096 128-d vectors takes ~0.5 ms
/// (AVX2), which is competitive with a single HNSW search_filter call. Above
/// 4096 the linear scan becomes the bottleneck; below it, the graph overhead
/// (per-hop distance computations, cache misses) outweighs the brute-force.
pub const PRE_FILTER_MAX_CANDIDATES: usize = 4096;

/// Upper selectivity bound for co-filter. If the allow-set exceeds this
/// fraction of the total dataset, post-filter (V3.1 oversample-retry) is
/// preferred — co-filter gains diminish when most points pass the filter
/// anyway, and the ef-overscan cost is wasted.
pub const CO_FILTER_MAX_SELECTIVITY: f64 = 0.20;

/// #2637 — test-only RAII guard clearing the `fit_in_flight` flag on drop
/// (mirrors the fitter's own `FitFlightGuard`, scoped to the test seam
/// [`HnswAdapter::test_force_fit_in_flight`]). Compiles away in release
/// builds.
#[cfg(test)]
pub(crate) struct TestFitInFlightGuard(Arc<std::sync::atomic::AtomicBool>);

#[cfg(test)]
impl Drop for TestFitInFlightGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl HnswAdapter {
    /// **Pre-filter path** (V3.2): exact SIMD top-k scoring over a small
    /// candidate set of RIDs known to pass the residual predicate.
    ///
    /// The caller provides RIDs that passed the secondary index lookup. This
    /// method resolves them to internal IDs, retrieves their vectors, scores
    /// each against `query` using the SIMD kernels, and returns the top-k by
    /// distance (ascending). Result is EXACT (no approximation).
    ///
    /// Returns `Ok(vec![])` if none of the candidate RIDs have vectors.
    ///
    /// #2693 — the O(candidates × dim) distance computation and the final
    /// sort are CPU-bound, so they run on the blocking pool
    /// (`spawn_blocking`), NOT inline on the polled async worker: inline
    /// execution stalls the polled task and, on a `current_thread` runtime,
    /// every other ready task and timer. The query and candidate RIDs are
    /// copied once into the blocking task; vector rows are read by shared
    /// reference from adapter state, never cloned here.
    pub async fn search_prefilter(
        &self,
        query: &[f32],
        k: u32,
        candidates: &[RecordId],
    ) -> Result<Vec<(RecordId, f32)>, VectorError> {
        // Cheap validation stays on the async thread.
        VectorError::validate_query(self.dim, query)?;
        if k == 0 {
            return Ok(vec![]);
        }
        let k = k.min(MAX_TOPK);
        let adapter = self.clone_for_fit();
        let query = query.to_vec();
        let candidates = candidates.to_vec();
        tokio::task::spawn_blocking(move || {
            adapter.search_prefilter_impl(&query, k, &candidates, |_| {})
        })
        .await
        .map_err(|e| VectorError::Internal(e.to_string()))?
    }

    /// Synchronous core of [`Self::search_prefilter`]. `on_typed_miss` is
    /// invoked ONCE per candidate immediately after the FIRST typed read
    /// misses — before the f32 fallback on a u8 miss, and before the
    /// `quantized_active()` re-check on an f32 miss — i.e. exactly at the
    /// two race points the retry arms below close. The production hook is
    /// a no-op; a test hook may mutate adapter state inside the window.
    fn search_prefilter_impl<F: FnMut(usize)>(
        &self,
        query: &[f32],
        k: u32,
        candidates: &[RecordId],
        mut on_typed_miss: F,
    ) -> Result<Vec<(RecordId, f32)>, VectorError> {
        VectorError::validate_query(self.dim, query)?;
        let k = if k == 0 {
            return Ok(vec![]);
        } else {
            k.min(MAX_TOPK)
        };

        let dist = ShamirDist {
            metric: self.metric,
        };

        // V5.2 (#411) — post-fit: candidate vectors are u8 codes; dequant +
        // exact f32 distance for scoring. Pre-fit/unquantized: f32 vectors
        // straight from the buffer.
        let quantized = self.quantized_active();
        let quantizer = if quantized {
            Some(
                self.state
                    .quantizer
                    .get()
                    .expect("quantized_active but quantizer unset"),
            )
        } else {
            None
        };

        // Audit finding 4.1 (task #530): when quantized, build the fused
        // rescore context ONCE per query so the per-candidate loop scores u8
        // codes with no per-candidate dequant allocation.
        let rescore_ctx = quantizer.map(|q| RescoreCtx::new(self.metric, q, query));

        let mut scored: Vec<(RecordId, f32)> = Vec::with_capacity(candidates.len());
        for &rid in candidates {
            // DEADLOCK FIX (#589 class, commit `7a4abf62`):
            // `read_sync`, NOT `read_async`. The `rid_to_internal` map is
            // scanned via `iter_sync` (snapshot serialisation,
            // `collect_live_vectors`) and probed via `contains_sync` on the
            // SAME worker threads.
            let internal = match self.state.rid_to_internal.read_sync(&rid, |_, v| *v) {
                Some(i) => i,
                None => continue,
            };
            // DEADLOCK FIX (#589 class): `contains_sync`, NOT
            // `contains_async` — `deleted` is mutated via `insert_sync`
            // and scanned via `iter_sync` on the SAME worker threads.
            if self.state.deleted.contains_sync(&internal) {
                continue;
            }
            // Fit catch-up window (post-flip, pre-claim): a pre-flip internal
            // has NO code in `vectors_u8` yet while its f32 vector is still
            // resident in `vectors` (the claim is what removes the f32 row).
            // The old code scored ONLY u8 and silently dropped the candidate
            // — a recall hole for every query that lands mid-catch-up. Fix:
            // u8 → f32 fallback → u8 retry (the retry covers the candidate
            // being claimed between the first two reads: the claim removes
            // the f32 row and inserts the code, so the third read wins).
            let distance = if let Some(ctx) = &rescore_ctx {
                self.state
                    .vectors_u8
                    .read_sync(&internal, |_, c| ctx.score(c))
                    .or_else(|| {
                        on_typed_miss(internal);
                        self.state
                            .vectors
                            .read_sync(&internal, |_, v| dist.eval(query, v))
                    })
                    .or_else(|| {
                        self.state
                            .vectors_u8
                            .read_sync(&internal, |_, c| ctx.score(c))
                    })
            } else {
                // Preflip race twin: we read `quantized_active() == false`
                // above, but a fit may flip and migrate THIS internal (claim
                // removes the f32 row) before our `vectors` read. Re-check
                // the flip and score the u8 code if it landed.
                self.state
                    .vectors
                    .read_sync(&internal, |_, v| dist.eval(query, v))
                    .or_else(|| {
                        on_typed_miss(internal);
                        if !self.quantized_active() {
                            return None;
                        }
                        let quantizer = self.state.quantizer.get()?;
                        let ctx = RescoreCtx::new(self.metric, quantizer, query);
                        self.state
                            .vectors_u8
                            .read_sync(&internal, |_, c| ctx.score(c))
                    })
            };
            if let Some(d) = distance {
                scored.push((rid, d));
            }
        }

        scored.sort_by(|a, b| a.1.total_cmp(&b.1));
        scored.truncate(k as usize);
        Ok(scored)
    }

    /// Test-only: finish a concurrent fit claim for `internal` — publish
    /// the u8 code into `vectors_u8` and remove the f32 row (exactly what
    /// a winning `claim_and_publish_u8` + drain does atomically). Used by
    /// the retry-arm regressions to mutate state inside the scorer's race
    /// window without touching crate-private maps from the tests module.
    /// Compiles away in release builds.
    #[cfg(test)]
    pub(crate) fn test_finish_claim(&self, internal: usize, codes: Vec<u8>) {
        let _ = self.state.vectors_u8.insert_sync(internal, codes);
        let _ = self.state.vectors.remove_sync(&internal);
    }

    /// Test-only delegate to [`Self::search_prefilter_impl`] with a
    /// controlled one-shot-per-miss hook. Release builds never see it.
    #[cfg(test)]
    pub(crate) fn test_search_prefilter_impl<F: FnMut(usize)>(
        &self,
        query: &[f32],
        k: u32,
        candidates: &[RecordId],
        on_typed_miss: F,
    ) -> Result<Vec<(RecordId, f32)>, VectorError> {
        self.search_prefilter_impl(query, k, candidates, on_typed_miss)
    }

    /// **Staged-vector scoring** (VR-5 / Б-5): exact brute-force top-k scoring
    /// over the caller's own un-committed staged vectors, for the pre-filter
    /// and co-filter paths of filtered ANN.
    ///
    /// Staged vectors live in `TxContext::staged_vectors` and are NOT in the
    /// committed HNSW graph, so `search_prefilter` / `search_cofilter` (which
    /// resolve RIDs against `rid_to_internal`) cannot see them. The bare
    /// `search` path already merges staged vectors brute-force
    /// (`Merge the caller's own un-committed staged vectors`); this method
    /// exposes the same scoring primitive so the filtered-ANN pre/co-filter
    /// paths can do an identical merge and preserve read-your-own-writes
    /// semantics across all three paths.
    ///
    /// The caller is responsible for applying the residual predicate to the
    /// staged records BEFORE calling this (so only residual-matching staged
    /// vectors are passed in). This method does pure distance scoring against
    /// `query`, exactly mirroring `ShamirDist::eval` used by `search`.
    ///
    /// Returns the scored pairs sorted by distance ascending, truncated to
    /// `k`. `Ok(vec![])` when `staged` is empty or `k == 0`.
    pub async fn score_staged_candidates(
        &self,
        query: &[f32],
        k: u32,
        staged: &[(RecordId, Vec<f32>)],
    ) -> Result<Vec<(RecordId, f32)>, VectorError> {
        self.score_staged_candidates_impl(query, k, Cow::Borrowed(staged))
            .await
    }

    /// #2693 — owned fast path for [`Self::score_staged_candidates`]: callers
    /// that already own the staged rows pass them by value and skip the
    /// matrix copy the borrowed signature needs for `spawn_blocking`.
    pub async fn score_staged_candidates_owned(
        &self,
        query: &[f32],
        k: u32,
        staged: Vec<(RecordId, Vec<f32>)>,
    ) -> Result<Vec<(RecordId, f32)>, VectorError> {
        self.score_staged_candidates_impl(query, k, Cow::Owned(staged))
            .await
    }

    /// #2693 — shared core of [`Self::score_staged_candidates`] and
    /// [`Self::score_staged_candidates_owned`]: validation and the early
    /// exits run once for both wrappers; the staged rows are converted to
    /// owned only after them, so the owned wrapper keeps its zero-copy fast
    /// path and the borrowed wrapper copies at most once.
    async fn score_staged_candidates_impl(
        &self,
        query: &[f32],
        k: u32,
        staged: Cow<'_, [(RecordId, Vec<f32>)]>,
    ) -> Result<Vec<(RecordId, f32)>, VectorError> {
        VectorError::validate_query(self.dim, query)?;
        if staged.is_empty() || k == 0 {
            return Ok(vec![]);
        }
        let k = k.min(MAX_TOPK);
        // #2693 — the O(staged × dim) scoring loop plus the final sort are
        // CPU-bound, so they run on the blocking pool, not inline on the
        // polled async worker (which would stall a current_thread runtime).
        let adapter = self.clone_for_fit();
        let query = query.to_vec();
        let staged = staged.into_owned();
        tokio::task::spawn_blocking(move || adapter.score_staged_sync(&query, k, &staged))
            .await
            .map_err(|e| VectorError::Internal(e.to_string()))?
    }

    /// Synchronous core of [`Self::score_staged_candidates_owned`].
    fn score_staged_sync(
        &self,
        query: &[f32],
        k: u32,
        staged: &[(RecordId, Vec<f32>)],
    ) -> Result<Vec<(RecordId, f32)>, VectorError> {
        let dist = ShamirDist {
            metric: self.metric,
        };
        let mut scored: Vec<(RecordId, f32)> = Vec::with_capacity(staged.len());
        for (rid, vec) in staged {
            // Guard against a malformed staged vector of the wrong dim — skip
            // rather than error so one bad row cannot poison the whole query.
            if vec.len() as u32 != self.dim {
                continue;
            }
            let d = dist.eval(query, vec);
            scored.push((*rid, d));
        }
        scored.sort_by(|a, b| a.1.total_cmp(&b.1));
        scored.truncate(k as usize);
        Ok(scored)
    }

    /// Test-only: simulate the fit catch-up window for `internal` — the fit
    /// has flipped (`quantized_active() == true`) but this pre-flip internal
    /// has not been claimed yet: its u8 code is absent from `vectors_u8`
    /// while its f32 vector is still resident in `vectors` (the claim is
    /// what removes the f32 row). Compiles away in release builds.
    #[cfg(test)]
    pub(crate) fn test_simulate_catchup_window(&self, internal: usize, vec: Vec<f32>) {
        let _ = self.state.vectors_u8.remove_sync(&internal);
        let _ = self.state.vectors.insert_sync(internal, vec);
    }

    /// Test-only: raise or clear the `is_fitted` publish flag so a test can
    /// present a fitted adapter as pre-flip (the snapshot a pre-flip search
    /// reads) and re-publish it mid-read. Compiles away in release builds.
    #[cfg(test)]
    pub(crate) fn test_set_is_fitted(&self, fitted: bool) {
        self.state.is_fitted.store(fitted, Ordering::Release);
    }

    /// Test-only: raise the `fit_in_flight` single-flight flag so the
    /// adapter presents as mid-fit (the SQ8 transition window) without a
    /// real fitter running. The RAII guard clears the flag on drop.
    /// Compiles away in release builds.
    #[cfg(test)]
    pub(crate) fn test_force_fit_in_flight(&self) -> TestFitInFlightGuard {
        self.state.fit_in_flight.store(true, Ordering::Release);
        TestFitInFlightGuard(Arc::clone(&self.state.fit_in_flight))
    }

    /// Test-only: publish a u8 code for an EXTRA `internal` (with its rid
    /// mappings) WITHOUT inserting a graph node — the second fit-transition
    /// hole class, "claimed but the fitter's batch graph insert has not run
    /// yet". `hnsw_rs` exposes no node removal, so a resident-code-no-node
    /// state cannot be produced by deletion; an extra internal that never
    /// entered the graph reproduces it exactly. Compiles away in release
    /// builds.
    #[cfg(test)]
    pub(crate) fn test_publish_pending_graph_node(
        &self,
        internal: usize,
        rid: RecordId,
        codes: Vec<u8>,
    ) {
        let _ = self.state.vectors_u8.insert_sync(internal, codes);
        let _ = self.state.rid_map.insert_sync(internal, rid);
        let _ = self.state.rid_to_internal.insert_sync(rid, internal);
    }

    /// #2637 — SQ8 fit-transition probe: `true` while the adapter is
    /// quantized AND the u8 graph is still incomplete — a fit is
    /// mid-catch-up (`fit_in_flight` raised) or the f32 graph has not been
    /// dropped yet. In this window a pre-flip internal may have NO u8 code
    /// (still unclaimed from `vectors`) and/or NO u8 graph node (code
    /// claimed but its insert still pending in the fitter's batch), so
    /// graph-based search under-returns. The caller must score rows
    /// exactly instead.
    ///
    /// #2637: the predicate moved into this
    /// `pub(super)` helper so the ordinary post-filter `search` route
    /// (`vector_impl.rs`) shares the SAME decision as the co-filter path;
    /// the previous private `sq8_cofilter_transition` is gone rather than
    /// widened.
    pub(super) fn sq8_transition_active(&self) -> bool {
        self.quantized_active()
            && (self.state.fit_in_flight.load(Ordering::Acquire)
                || self.state.hnsw.load_full().is_some())
    }

    /// Shared blocking executor for BOTH SQ8 fit-transition exact routes.
    /// `allow` selects the scored rows: `None` = every live row (the
    /// ordinary post-filter `search` route), `Some(set)` = the co-filter
    /// allow-set, moved in as a cheap `Arc` refcount (no large clone).
    /// Candidate collection and exact scoring are CPU-bound O(rows × dim);
    /// they run on the blocking pool (`spawn_blocking`), NOT inline on an
    /// async worker — inline execution stalls the polled task and, on a
    /// current_thread runtime, the whole runtime (the progress regression
    /// below pins this deterministically).
    async fn search_transition_exact_impl(
        &self,
        query: &[f32],
        k: u32,
        allow: Option<Arc<shamir_collections::TFxSet<usize>>>,
    ) -> Result<Vec<(RecordId, f32)>, VectorError> {
        let adapter = self.clone_for_fit();
        let query_owned = query.to_vec();
        let scored = tokio::task::spawn_blocking(move || {
            // Test hook: rendezvous the START of the blocking closure so a
            // current_thread test can prove the scorer left the async
            // worker; the test releases via a std sync channel (bounded
            // `recv_timeout`, so a lost release fails instead of hanging).
            #[cfg(test)]
            let gate = {
                let mut guard = adapter
                    .state
                    .transition_gate
                    .lock()
                    .expect("transition gate lock");
                guard.take()
            };
            #[cfg(test)]
            if let Some(gate) = gate {
                let _ = gate.started.send(());
                gate.release
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .expect("transition scorer release");
            }
            let candidates: Vec<RecordId> = match &allow {
                Some(set) => set
                    .iter()
                    .filter_map(|id| adapter.state.rid_map.read_sync(id, |_, rid| *rid))
                    .collect(),
                None => VectorAdapter::live_ids(&adapter).unwrap_or_default(),
            };
            adapter.search_prefilter_impl(&query_owned, k, &candidates, |_| {})
        })
        .await
        .map_err(|e| VectorError::Internal(e.to_string()))?;
        scored
    }

    /// #2637 — exact scoring for the ORDINARY
    /// post-filter `search` route during the SQ8 fit-transition window.
    /// The engine post-filter path has no candidate allow-set, so the live
    /// RIDs are enumerated once (on the blocking pool) and handed to the
    /// same exact pre-filter scorer the co-filter transition path uses: a
    /// missing u8 code is caught by the scorer's f32 fallback, and a code
    /// resident without a graph node is scored without consulting the
    /// graph at all.
    pub(super) async fn search_transition_prefilter(
        &self,
        query: &[f32],
        k: u32,
    ) -> Result<Vec<(RecordId, f32)>, VectorError> {
        self.search_transition_exact_impl(query, k, None).await
    }

    /// #2637 — exact co-filter during the SQ8 fit-transition window: score
    /// the allowed rows directly via the shared transition scorer. The
    /// rows are enumerated from the allow-set itself (internals mapped back
    /// to rids through `rid_map`, on the blocking pool) — no second set is
    /// allocated from the candidate list, and the set's internal dedup
    /// carries over: each allowed row is scored exactly once. Exactness
    /// covers both hole classes: a missing u8 code (the f32 fallback
    /// inside the scorer) and a code resident without a graph node yet
    /// (scoring never consults the graph).
    async fn search_cofilter_exact_transition(
        &self,
        query: &[f32],
        k: u32,
        allow_set: &Arc<shamir_collections::TFxSet<usize>>,
    ) -> Result<Vec<(RecordId, f32)>, VectorError> {
        self.search_transition_exact_impl(query, k, Some(Arc::clone(allow_set)))
            .await
    }

    /// **Co-filter path** (V3.2): HNSW `search_filter` with an allow-set of
    /// internal IDs derived from the candidate RIDs.
    ///
    /// Uses a closure-based `FilterT` (no sorting required). Applies generous
    /// ef-overscan ([`CO_FILTER_EF_MULTIPLIER`]) to compensate for the
    /// `search_filter` under-return behaviour documented in the V0.0 spike.
    pub async fn search_cofilter(
        &self,
        query: &[f32],
        k: u32,
        ef_search_override: Option<u32>,
        candidates: &[RecordId],
    ) -> Result<Vec<(RecordId, f32)>, VectorError> {
        VectorError::validate_query(self.dim, query)?;
        let k = if k == 0 {
            return Ok(vec![]);
        } else {
            k.min(MAX_TOPK)
        };

        // Build allow-set of internal IDs from the candidate RIDs.
        let mut allow_set = shamir_collections::TFxSet::<usize>::with_hasher(THasher::default());
        for &rid in candidates {
            // DEADLOCK FIX (#589 class, commit `7a4abf62`):
            // `read_sync`/`contains_sync`, NOT `read_async`/`contains_async`.
            // Both `rid_to_internal` and `deleted` are accessed via sync
            // accessors (`iter_sync`, `insert_sync`, `contains_sync`) on
            // the SAME worker threads.
            if let Some(internal) = self.state.rid_to_internal.read_sync(&rid, |_, v| *v) {
                if !self.state.deleted.contains_sync(&internal) {
                    allow_set.insert(internal);
                }
            }
        }

        if allow_set.is_empty() {
            return Ok(vec![]);
        }
        // F7 bonus: wrap the built allow-set in an `Arc` ONCE here so both the
        // quantized co-filter path (`search_cofilter_quantized`) and the f32
        // co-filter path below move a cheap refcount handle into
        // `spawn_blocking` instead of each callee re-cloning the whole set.
        let allow_set = Arc::new(allow_set);

        // ef-overscan: generous to compensate search_filter under-return.
        let ef_base = match ef_search_override {
            Some(v) => (v.min(MAX_EF_SEARCH) as usize).max(k as usize),
            None => self.ef_search,
        };
        let ef = ef_base.max((k as usize) * CO_FILTER_EF_MULTIPLIER as usize);

        // V5.2 (#411) — post-fit: co-filter on the u8 graph, then rescore.
        // Pre-fit/unquantized: co-filter on the f32 graph as before.
        if self.quantized_active() {
            // #2637 — during the SQ8 fit-transition window the u8 graph is
            // incomplete (pre-flip internals may lack a code or a graph
            // node); the graph path would silently drop them. Score the
            // distinct candidate RIDs exactly instead.
            if self.sq8_transition_active() {
                return self
                    .search_cofilter_exact_transition(query, k, &allow_set)
                    .await;
            }
            // #424 (Б-4) — body extracted to [`search_cofilter_quantized`]
            // so the transient-None retry path in the f32-graph branch below
            // can re-run the EXACT same logic instead of returning empty.
            return self
                .search_cofilter_quantized(query, k, ef, allow_set)
                .await;
        }

        // #418 — f32 co-filter path. Reached ONLY when `!quantized_active()`
        // (the quantized branch returned above). In that state the f32 graph
        // is always present (unquantized adapters never drop it; quantized
        // adapters drop it only post-fit, which IS `quantized_active()`)...
        // UNLESS a concurrent fit transition raced between this function's
        // `quantized_active()` gate (above) and the `hnsw.load_full()` below.
        //
        // #424 (Б-4) — transient-None race window. Same window as `search`:
        //   1. THIS request read `quantized_active() == false` (pre-flip) in
        //      the `if` above, so it landed here on the f32 path.
        //   2. A concurrent fitter flipped `is_fitted = true` + dropped the
        //      f32 graph (`hnsw.store(None)`).
        //   3. THIS request's `hnsw.load_full()` now returns `None`.
        //
        // The old code returned `Ok(vec![])` — silently empty. Fix: re-check
        // `quantized_active()` and route through the u8 co-filter path if the
        // flip landed in the window. If still `false`, it is a genuine
        // invariant violation (unreachable) — defensive empty.
        //
        // #424 (Б-4) — test hook: same as `search` above. Pause between
        // the `quantized_active() == false` gate and `load_full()` so a
        // deterministic test can trigger the fit-drop in the window.
        #[cfg(test)]
        if let Some(gate) = TEST_SEARCH_F32_GATE.load_full() {
            gate.arrived
                .store(true, std::sync::atomic::Ordering::SeqCst);
            gate.notify.notified().await;
        }
        let hnsw = match self.state.hnsw.load_full() {
            Some(h) => h,
            None => {
                // #424 (Б-4) — transient flip during this request.
                if self.quantized_active() {
                    // #2637 — the flip may still be mid-catch-up (same
                    // transition window as the dispatch above); use the
                    // exact pre-filter there too.
                    if self.sq8_transition_active() {
                        return self
                            .search_cofilter_exact_transition(query, k, &allow_set)
                            .await;
                    }
                    return self
                        .search_cofilter_quantized(query, k, ef, allow_set)
                        .await;
                }
                // Genuinely unreachable: non-quantized / pre-flip adapter
                // with no f32 graph. Defensive empty on a read path.
                return Ok(vec![]);
            }
        };
        let query_owned = query.to_vec();
        let knbn = k as usize;

        let neighbors = tokio::task::spawn_blocking(move || {
            let pred = |id: &usize| allow_set.contains(id);
            hnsw.search_filter(&query_owned, knbn, ef, Some(&pred))
        })
        .await
        .map_err(|e| VectorError::Internal(e.to_string()))?;

        let mut out: Vec<(RecordId, f32)> = Vec::with_capacity(k as usize);
        for n in neighbors {
            // DEADLOCK FIX (same class as #589, commit `7a4abf62`; H3
            // commit `dcfaf825`): `read_sync`, NOT `read_async` —
            // `rid_map` is scanned via `iter_sync` in `for_each_rid_map`
            // (snapshot serialisation) on the SAME worker threads.
            if let Some(rid) = self.state.rid_map.read_sync(&n.d_id, |_, v| *v) {
                out.push((rid, n.distance));
            }
        }
        out.sort_by(|a, b| a.1.total_cmp(&b.1));
        out.truncate(k as usize);
        Ok(out)
    }
}
