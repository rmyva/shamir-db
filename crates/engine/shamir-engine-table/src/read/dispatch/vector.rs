use std::time::Instant;

use futures::StreamExt;
use shamir_index::vector::hnsw_adapter::{
    CO_FILTER_MAX_SELECTIVITY, MAX_TOPK, PRE_FILTER_MAX_CANDIDATES,
};

use crate::support::storage::record_cow::RecordCow;
use crate::table_manager::TableManager;
use bytes::Bytes;
use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_engine_query::query::filter::FilterNode;
use shamir_engine_query::query::read::{
    exec, CorruptRecordRef, QueryResult, QueryStats, ReadQuery,
};
use shamir_index::backend::{IndexQuery, IndexResult};
use shamir_index::vector::vector_backend::VectorBackend;
use shamir_index::vector::{SearchOpts, VectorAdapter as _};

use shamir_storage::error::{DbError, DbResult};
use shamir_storage::types::{KvOp, RecordKey};
use shamir_types::core::interner::Interner;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use crate::read::dispatch::paged::numeric_page;
use crate::read::execution::candidate_set::index2_shortcut_eligible;
use crate::read::execution::dispatch::{collect_versions, is_select_simple, DynBatchStream};
use crate::read::numeric_row::RowContract;
use crate::read::vector::filtered_vector::{
    no_vector_index, resolve_oversample, FilteredVectorQuery,
};

fn passing_staged(
    staged: Vec<(RecordId, Vec<f32>)>,
    mut passes: impl FnMut(RecordId) -> bool,
) -> Vec<(RecordId, Vec<f32>)> {
    staged.into_iter().filter(|(id, _)| passes(*id)).collect()
}

#[cfg(test)]
#[path = "../tests/staged_move_tests.rs"]
mod staged_move_tests;

impl TableManager {
    async fn validated_vector_lease(
        &self,
        fvq: &FilteredVectorQuery,
    ) -> DbResult<shamir_index::BackendLease> {
        let path = match &fvq.field {
            shamir_query_types::read::FieldTarget::Source(p) => {
                Some(p.segments().iter().map(|id| id.get()).collect::<Vec<u64>>())
            }
            _ => None,
        };
        let lease = match path {
            Some(path) => {
                self.index2_registry()
                    .lease_by_field_and_kind(&path, "vector")
                    .await?
            }
            None => None,
        };
        let Some(lease) = lease else {
            return Err(no_vector_index());
        };
        let vb = lease
            .backend
            .as_any()
            .downcast_ref::<VectorBackend>()
            .ok_or_else(|| DbError::Internal("vector backend type mismatch".into()))?;
        shamir_index::vector::adapter::VectorError::validate_query(
            vb.adapter_arc().dim(),
            &fvq.query,
        )
        .map_err(|e| DbError::Validation(e.to_string()))?;
        Ok(lease)
    }

    /// Exact snapshot + overlay ranking when the live graph cannot be trusted.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn read_snapshot_vector(
        &self,
        query: &ReadQuery,
        ctx: &FilterContext<'_>,
        interner: &Interner,
        fvq: &FilteredVectorQuery,
        tx: Option<&shamir_tx::TxContext>,
        contract: RowContract,
        start: Instant,
    ) -> DbResult<QueryResult> {
        let lease = self.validated_vector_lease(fvq).await?;
        let vb = lease
            .backend
            .as_any()
            .downcast_ref::<VectorBackend>()
            .ok_or_else(|| DbError::Internal("vector backend type mismatch".into()))?;
        let adapter = vb.adapter_arc();
        let hnsw = adapter.as_hnsw_adapter().ok_or_else(|| {
            DbError::Internal("snapshot vector scoring requires HNSW adapter".into())
        })?;
        let residual = self.compile_row_filter_opt(fvq.residual.as_ref()).await?;
        let k = fvq.k.min(MAX_TOPK) as usize;
        let mut ranked: Vec<(RecordId, f32, Bytes)> = Vec::new();
        let mut scanned = 0;
        let mut corrupt = Vec::new();
        // O(N*d) distance work plus batch/top-k sorting; keep only a batch
        // plus k winners and reuse the index's extraction and ShamirDist kernel.
        let stream = self
            .list_stream_tx_after_predicate(tx, shamir_tunables::store_defaults::FULL_SCAN_BATCH);
        futures::pin_mut!(stream);
        while let Some(batch) = stream.next().await {
            let batch = batch?;
            scanned += batch.len() as u64;
            if let Some(meter) = ctx.row_byte_meter {
                meter.viewed(batch.len() as u64);
            }
            let mut vectors = Vec::new();
            let mut bytes_by_id = shamir_collections::TMap::default();
            for (id, cow) in batch {
                let record = match cow.into_inner() {
                    Ok(record) => record,
                    Err(_) => {
                        corrupt.push(CorruptRecordRef {
                            table: self.name().to_string(),
                            id,
                        });
                        continue;
                    }
                };
                if residual.as_ref().is_some_and(|f| !f.matches(&record, ctx)) {
                    continue;
                }
                if let Some(vector) = lease.backend.staged_vector(id, &record).await {
                    let bytes = record
                        .to_bytes()
                        .map_err(|e| DbError::Codec(format!("Failed to encode record: {e}")))?;
                    vectors.push((id, vector));
                    bytes_by_id.insert(id, bytes);
                }
            }
            // The adapter sorts with partial_cmp before truncation. Request
            // every candidate in bounded chunks so no nonfinite distance or
            // equal-distance id tie is lost before our total-order ranking.
            // #2693: consume `vectors` by value and hand each chunk to the
            // owned scorer so the blocking-pool path does not copy the
            // staged matrix again.
            let mut iter = vectors.into_iter();
            while !iter.as_slice().is_empty() {
                let chunk: Vec<(RecordId, Vec<f32>)> =
                    iter.by_ref().take(MAX_TOPK as usize).collect();
                #[expect(
                    clippy::expect_used,
                    reason = "guard: each score chunk is bounded by MAX_TOPK, which fits u32"
                )]
                let chunk_len =
                    u32::try_from(chunk.len()).expect("scoring chunks are bounded by MAX_TOPK");
                let scores = hnsw
                    .score_staged_candidates_owned(&fvq.query, chunk_len, chunk)
                    .await
                    .map_err(|e| DbError::Internal(e.to_string()))?;
                for (id, distance) in scores {
                    if let Some(bytes) = bytes_by_id.swap_remove(&id) {
                        ranked.push((id, distance, bytes));
                    }
                }
                ranked.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
                ranked.truncate(k);
            }
        }
        let rows = ranked
            .into_iter()
            .map(|(id, _, bytes)| (id, bytes))
            .collect();
        let mut result = Box::pin(self.postprocess_candidates(
            query,
            ctx,
            interner,
            rows,
            "snapshot_vector_exact",
            start,
            corrupt,
            contract,
        ))
        .await?;
        if let Some(stats) = result.stats.as_mut() {
            stats.index_used = None;
            stats.records_scanned = scanned;
        }
        Ok(result)
    }

    /// V3.1 / P3 leaf 3.1 — filtered ANN execution path.
    ///
    /// Recognised shape: `And([VectorSimilarity{field,query,k,ef,oversample},
    /// ...residual-predicates])`. The planner compiled it into a
    /// `FilteredVectorQuery` (vector half + residual filter).
    ///
    /// Algorithm (post-filter with adaptive oversample-retry):
    /// 1. Resolve the oversample multiplier (`None` → 2× default, clamped ≥1×).
    /// 2. Compute `k′ = min(k × oversample, MAX_TOPK)`.
    /// 3. Loop:
    /// - a. ANN search for k′ candidates (tx-aware via `lookup_tx` so
    ///   in-tx staged vectors are visible).
    /// - b. Materialise candidate records and apply the residual predicate.
    /// - c. If ≥ k survivors → truncate to k, done.
    /// - d. If < k survivors AND k′ < MAX_TOPK → double k′ (clamped to
    ///   MAX_TOPK), retry.
    /// - e. If < k survivors AND k′ == MAX_TOPK → return what we have
    ///   (even if < k; the filter is too selective to fill k from the
    ///   available candidates).
    ///
    /// The result preserves ANN ranking order (nearest-first) among the
    /// survivors, which matches the bare-VectorSimilarity path's contract.
    ///
    /// Survivors feed the shared candidate postprocessor for projection,
    /// GROUP BY, aggregates, DISTINCT, ORDER BY, and pagination.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn read_filtered_vector_scan(
        &self,
        query: &ReadQuery,
        ctx: &FilterContext<'_>,
        interner: &Interner,
        fvq: &FilteredVectorQuery,
        tx: Option<&shamir_tx::TxContext>,
        contract: RowContract,
        start: Instant,
    ) -> DbResult<QueryResult> {
        // Resolve the vector backend by field path + "vector" kind.
        let field_path: Option<Vec<u64>> = match &fvq.field {
            shamir_query_types::read::FieldTarget::Source(p) => {
                Some(p.segments().iter().map(|id| id.get()).collect())
            }
            _ => None,
        };
        let lease_result = match &field_path {
            Some(fp) => {
                self.index2_registry()
                    .lease_by_field_and_kind(fp, "vector")
                    .await
            }
            None => Ok(None),
        };
        let lease = match lease_result {
            Err(e) => return Err(e),
            Ok(Some(lease)) => lease,
            Ok(None) => return Err(no_vector_index()),
        };
        let backend = &lease.backend;

        // Validate the query vector (dimension + finiteness) before any
        // empty-return or scoring path in the filtered scan.
        let filter_adapter = backend
            .as_any()
            .downcast_ref::<VectorBackend>()
            .ok_or_else(|| DbError::Internal("vector backend type mismatch".into()))?
            .adapter_arc();
        shamir_index::vector::adapter::VectorError::validate_query(
            filter_adapter.dim(),
            &fvq.query,
        )
        .map_err(|e| DbError::Validation(e.to_string()))?;

        // Compile the residual predicate once (reused across retry iterations).
        let residual_cb: Option<FilterNode> =
            self.compile_row_filter_opt(fvq.residual.as_ref()).await?;

        let k = fvq.k;
        let oversample = resolve_oversample(fvq.oversample);
        let opts = SearchOpts {
            ef_search: fvq.ef_search,
            oversample: Some(oversample),
        };

        // Resolve staged vectors for tx-aware search.
        let table_token = self.table_token();
        let staged = tx.and_then(|t| t.staged_vectors_for(table_token));

        // ── V3.2 cost-based path selection ──────────────────────────────
        // Try to resolve the residual predicate against a secondary index to
        // get a candidate RID set. If successful, pick pre-filter or co-filter
        // based on cardinality; otherwise fall through to post-filter (V3.1).
        if let Some(ref residual) = fvq.residual {
            // Attempt to resolve candidate RIDs from secondary index (btree/functional).
            // IMPORTANT (C1): only enter fast-path when the index FULLY covers the
            // residual predicate. A partial cover (superset of matching RIDs) would
            // skip uncovered conjuncts and return wrong results.
            let candidate_rids: Option<Vec<RecordId>> = {
                // Try index2 path first (functional/fts/btree).
                // `try_plan_index2` only matches single-predicate shapes (Eq on
                // functional, FTS, bare Vector) — never multi-conjunct And. So a
                // successful Set result implies full coverage of the residual.
                let idx2_result = self.try_plan_index2(residual, interner).await?;
                match idx2_result {
                    Some(set) if !set.ranked => Some(set.rids),
                    _ => {
                        // Try base_index btree index scan. Only use when the index
                        // FULLY covers the residual (no leftover predicate).
                        if let Some((idx_name, lookup_sets, leftover)) =
                            self.try_plan_index_scan(residual, interner)
                        {
                            if leftover.is_some() {
                                // Partial coverage — uncovered conjuncts remain.
                                // Cannot use fast-path; fall through to post-filter.
                                None
                            } else {
                                let mut rids = Vec::new();
                                let mut whole = true;
                                for values in &lookup_sets {
                                    // Unless every set answers, the
                                    // candidates are partial: use none, and
                                    // the vector scan filters the residual.
                                    match self.lookup_equal(idx_name, values).await {
                                        Ok(Some(ids)) => rids.extend(ids.iter().copied()),
                                        _ => {
                                            whole = false;
                                            break;
                                        }
                                    }
                                }
                                // Equal `In` members share postings.
                                rids.sort_unstable();
                                rids.dedup();
                                if !whole || rids.is_empty() {
                                    None
                                } else {
                                    Some(rids)
                                }
                            }
                        } else {
                            None
                        }
                    }
                }
            };

            if let Some(candidates) = candidate_rids {
                let n_candidates = candidates.len();
                // An update that keeps its vector stages none, yet may change
                // what the residual sees: merge every row the tx has written.
                let mut written: Vec<(RecordId, Vec<f32>)> = Vec::new();
                if let Some(staging) = tx.and_then(|t| t.write_set.get(&table_token)) {
                    for op in staging.iter_ops() {
                        let KvOp::Set(key, bytes) = op else { continue };
                        let Some(id) = RecordId::try_from_bytes(&key) else {
                            continue;
                        };
                        let row = InnerValue::from_bytes(&bytes).map_err(|e| {
                            DbError::Codec(format!("Failed to decode staged record: {e}"))
                        })?;
                        if let Some(vector) = backend.staged_vector(id, &row).await {
                            written.push((id, vector));
                        }
                    }
                }
                // Downcast the vector backend to access HnswAdapter.
                let vb_opt = backend.as_any().downcast_ref::<VectorBackend>();
                if let Some(vb) = vb_opt {
                    let adapter_arc = vb.adapter_arc();
                    if let Some(hnsw) = adapter_arc.as_hnsw_adapter() {
                        let total_live = hnsw.len();
                        let selectivity = if total_live > 0 {
                            n_candidates as f64 / total_live as f64
                        } else {
                            1.0
                        };

                        let (pre_filter_max_candidates, co_filter_max_selectivity) =
                            (PRE_FILTER_MAX_CANDIDATES, CO_FILTER_MAX_SELECTIVITY);
                        #[cfg(any(test, feature = "test-util"))]
                        let (pre_filter_max_candidates, co_filter_max_selectivity) = self
                            .filtered_ann_thresholds
                            .unwrap_or((pre_filter_max_candidates, co_filter_max_selectivity));

                        if n_candidates <= pre_filter_max_candidates {
                            // PRE-FILTER: exact SIMD scoring over small candidate set.
                            let ranked = hnsw
                                .search_prefilter(&fvq.query, k, &candidates)
                                .await
                                .map_err(|e| DbError::Internal(e.to_string()))?;
                            // VR-5 (Б-5) — merge tx-staged vectors that pass the
                            // residual predicate so the pre-filter path sees the
                            // caller's own in-tx writes (read-your-own-writes),
                            // identical to the post-filter path.
                            // F-10 (#800): staged rows that fail to decode
                            // against the residual predicate are reported here.
                            let mut corrupt: Vec<CorruptRecordRef> = Vec::new();
                            let ranked = self
                                .merge_staged_filtered(
                                    hnsw,
                                    &fvq.query,
                                    k,
                                    ranked,
                                    written,
                                    residual_cb.as_ref(),
                                    ctx,
                                    tx,
                                    &mut corrupt,
                                )
                                .await;
                            return Box::pin(self.build_filtered_vector_result(
                                query,
                                interner,
                                ctx,
                                tx,
                                start,
                                &ranked,
                                "pre_filter",
                                corrupt,
                                contract,
                            ))
                            .await;
                        } else if selectivity <= co_filter_max_selectivity {
                            // CO-FILTER: HNSW search_filter with allow-set.
                            let ranked = hnsw
                                .search_cofilter(&fvq.query, k, fvq.ef_search, &candidates)
                                .await
                                .map_err(|e| DbError::Internal(e.to_string()))?;
                            // VR-5 (Б-5) — same staged merge as pre-filter above.
                            // F-10 (#800): same corrupt-record reporting as
                            // the pre-filter branch above.
                            let mut corrupt: Vec<CorruptRecordRef> = Vec::new();
                            let ranked = self
                                .merge_staged_filtered(
                                    hnsw,
                                    &fvq.query,
                                    k,
                                    ranked,
                                    written,
                                    residual_cb.as_ref(),
                                    ctx,
                                    tx,
                                    &mut corrupt,
                                )
                                .await;
                            return Box::pin(self.build_filtered_vector_result(
                                query,
                                interner,
                                ctx,
                                tx,
                                start,
                                &ranked,
                                "co_filter",
                                corrupt,
                                contract,
                            ))
                            .await;
                        }
                        // else: selectivity too high → fall through to post-filter
                    }
                }
            }
        }

        // Adaptive oversample-retry loop (POST-FILTER, V3.1).
        let mut k_prime = (((k as f32) * oversample).ceil() as u32)
            .max(k) // never below k
            .min(MAX_TOPK);
        // Survivors carry their already-resolved record bytes (plus the
        // originating RecordId, for F-10 corrupt-record reporting below) so
        // the projection loop reuses them instead of re-fetching — the
        // residual pass has already read every candidate through
        // `get_many_bytes_tx` (order is ANN rank order, preserved by the byte
        // fetch).
        let mut last_survivors: Vec<(RecordId, bytes::Bytes)>;
        // F-10 (#800): rows that fail to decode are still skipped from the
        // result set (unchanged behaviour) but reported here instead of
        // silently vanishing. Reset each retry iteration — a wider k′ rescans
        // an expanded candidate set from scratch, so a corrupt row from a
        // narrower attempt would otherwise be double-reported.
        let mut corrupt: Vec<CorruptRecordRef> = Vec::new();

        loop {
            corrupt.clear();
            let result = backend
                .lookup_tx(
                    table_token,
                    IndexQuery::Vector {
                        vec: fvq.query.clone(),
                        k: k_prime,
                        opts,
                    },
                    tx,
                    staged,
                )
                .await
                .map_err(DbError::from)?;

            let last_ranked = match result {
                IndexResult::Ranked(r) => r,
                IndexResult::Set(_) => {
                    // Vector backend returns Ranked; a Set is a contract
                    // violation.
                    return Err(DbError::Internal(
                        "vector backend returned an unranked set".into(),
                    ));
                }
            };

            // Materialise candidate records and apply residual filter.
            // For tx-aware reads, staged records live in the tx's staging
            // store (write_set), NOT in the committed data store — so we
            // must read-through the staging store to resolve them.
            let candidates = last_ranked.len();
            let rids: Vec<RecordId> = last_ranked.iter().map(|(r, _)| *r).collect();
            let raw_records = self.get_many_bytes_tx(&rids, tx).await?;
            last_survivors = Vec::with_capacity(candidates);

            for (maybe_bytes, rid) in raw_records.iter().zip(rids.iter()) {
                let bytes = match maybe_bytes {
                    Some(b) => b,
                    None => continue, // deleted/tombstoned — skip
                };
                let passes = match &residual_cb {
                    Some(cb) => {
                        // Evaluate the residual predicate on the record.
                        match shamir_types::record_view::RecordView::new(bytes) {
                            Ok(view) => cb.matches(&view, ctx),
                            Err(_) => {
                                // malformed → skip, but report it. `corrupt`
                                // is reset each retry iteration (see above),
                                // so the final value reflects only the
                                // winning pass.
                                corrupt.push(CorruptRecordRef {
                                    table: self.name().to_string(),
                                    id: *rid,
                                });
                                continue;
                            }
                        }
                    }
                    None => true,
                };
                if passes {
                    last_survivors.push((*rid, bytes.clone()));
                }
            }

            // Got enough? Truncate to k and done.
            if last_survivors.len() >= k as usize {
                last_survivors.truncate(k as usize);
                break;
            }

            // Backend returned fewer candidates than we asked for → the HNSW
            // graph is exhausted; widening k′ cannot surface more. Stop with
            // what we have rather than spin identical lookups up to the cap.
            if candidates < k_prime as usize {
                break;
            }

            // Not enough. Can we widen k′?
            if k_prime >= MAX_TOPK {
                // Exhausted the cap — return what we have (< k).
                break;
            }

            // Double k′, clamp to MAX_TOPK, retry.
            k_prime = k_prime.saturating_mul(2).min(MAX_TOPK);
        }

        Box::pin(self.postprocess_candidates(
            query,
            ctx,
            interner,
            last_survivors,
            "filtered_vector_scan",
            start,
            corrupt,
            contract,
        ))
        .await
    }

    /// Shared locks of a Pessimistic vector read: every row its residual admits
    /// may rank. `filter_stream` cannot evaluate the vector conjunct.
    pub(in crate::read) async fn lock_vector_candidates(
        &self,
        fvq: &FilteredVectorQuery,
        ctx: &FilterContext<'_>,
        tx: &shamir_tx::TxContext,
    ) -> DbResult<()> {
        self.validated_vector_lease(fvq).await?;
        let residual = self.compile_row_filter_opt(fvq.residual.as_ref()).await?;
        let stream = self.list_stream(shamir_tunables::store_defaults::FULL_SCAN_BATCH);
        futures::pin_mut!(stream);
        while let Some(batch) = stream.next().await {
            for (id, cow) in batch? {
                let admitted = match (&residual, cow.into_inner()) {
                    (Some(node), Ok(record)) => node.matches(&record, ctx),
                    _ => true,
                };
                if admitted {
                    self.acquire_pessimistic_read_lock(RecordKey::from_slice(id.as_bytes()), tx)
                        .await?;
                }
            }
        }
        Ok(())
    }

    /// VR-5 (Б-5) — Merge tx-staged vectors into the ranked output of the
    /// pre-filter / co-filter paths so they honour read-your-own-writes.
    ///
    /// Staged vectors live in `TxContext::staged_vectors` and are NOT in the
    /// committed HNSW graph, so `search_prefilter` / `search_cofilter` cannot
    /// see them. The post-filter path already sees staged rows (it resolves
    /// candidates via `backend.lookup_tx(..., staged)` which brute-force-merges
    /// them). To give the pre/co-filter paths identical visibility semantics,
    /// this helper:
    ///
    /// 1. Resolves the full record bytes for each staged vector (so the
    ///    residual predicate has the fields it needs, not just the embedding).
    /// 2. Applies the residual predicate via `FilterNode::matches` — staged
    ///    rows that do NOT match the residual are excluded (NOT "always
    ///    include"). This mirrors the post-filter residual pass.
    /// 3. Scores the residual-matching staged vectors brute-force via
    ///    `HnswAdapter::score_staged_candidates` (same `ShamirDist` kernel the
    ///    bare `search` path uses for its staged merge).
    /// 4. Merges into `ranked`, sorts by distance ascending, and truncates to
    ///    `k` — so the final result is the global top-k across committed +
    ///    staged, identical to what the post-filter path would return.
    ///
    /// Staged deletes are NOT consulted here: a staged delete removes the row
    /// from the tx's view, and `get_many_bytes_tx` (called by
    /// `build_filtered_vector_result` downstream) already returns `None` for a
    /// staged-removed RID, so even if a stale committed RID leaked into
    /// `ranked` it would be dropped at projection. Staged vector deletes
    /// target the graph side, which the pre/co-filter paths already respect
    /// (candidates come from the secondary index over committed rows).
    ///
    /// `staged` is the tx's owned staged vectors (empty when there is
    /// nothing to merge). `residual_cb` is the
    /// compiled residual predicate (None when the filtered-vector query has
    /// no residual — then every staged vector passes).
    ///
    /// F-10 (#800): `corrupt` accumulates `(table, id)` for staged rows whose
    /// bytes fail to decode against the residual predicate — the row is still
    /// excluded from the merge (unchanged behaviour), but the caller's
    /// `QueryResult::corrupt_records` now surfaces it instead of silently
    /// dropping it.
    #[allow(clippy::too_many_arguments)]
    async fn merge_staged_filtered(
        &self,
        hnsw: &shamir_index::vector::hnsw_adapter::HnswAdapter,
        query: &[f32],
        k: u32,
        ranked: Vec<(RecordId, f32)>,
        staged: Vec<(RecordId, Vec<f32>)>,
        residual_cb: Option<&FilterNode>,
        ctx: &FilterContext<'_>,
        tx: Option<&shamir_tx::TxContext>,
        corrupt: &mut Vec<CorruptRecordRef>,
    ) -> Vec<(RecordId, f32)> {
        // No staged vectors → nothing to merge (committed-only path).
        if staged.is_empty() {
            return ranked;
        }

        // #427 (VR-5, @sh adversarial-review finding) — an UPDATE-in-tx that
        // changes an ALREADY-committed row's embedding (without removing the
        // field) does NOT stage a vector delete (`stage_vectors_on_update`
        // only stages a delete when the NEW record has no embedding at all —
        // `table_manager_tx_ops.rs`), so the row's OLD version is still in the
        // committed HNSW graph and can appear in `ranked` via
        // `search_prefilter`/`search_cofilter`. The SAME rid then also appears
        // in `staged` (the tx's new embedding). Without dedup, both versions
        // would be scored and merged — the same RecordId twice in `ranked`,
        // wasting a top-k slot and violating the "no duplicate rids" contract.
        // The staged (newer, tx-visible) version must win: drop any `ranked`
        // entry whose rid is ALSO staged, before merging the staged score in.
        let staged_rid_set: shamir_collections::TFxSet<RecordId> =
            staged.iter().map(|(r, _)| *r).collect();
        let mut ranked: Vec<(RecordId, f32)> = ranked
            .into_iter()
            .filter(|(rid, _)| !staged_rid_set.contains(rid))
            .collect();

        // Resolve the full record bytes for each staged vector so the residual
        // predicate has access to every field, not just the embedding.
        let staged_rids: Vec<RecordId> = staged.iter().map(|(r, _)| *r).collect();
        let staged_bytes = match self.get_many_bytes_tx(&staged_rids, tx).await {
            Ok(b) => b,
            // On read failure we MUST NOT silently drop staged rows (that would
            // be a correctness regression); nor can we safely include them
            // unscored. Return the (already de-duplicated) committed-only
            // ranked set — the read path is best-effort here.
            Err(e) => {
                log::warn!(
                    "merge_staged_filtered: get_many_bytes_tx failed for {} staged \
                     rid(s), falling back to committed-only filtered-ANN results \
                     (read-your-own-writes degraded for this query): {e}",
                    staged_rids.len()
                );
                return ranked;
            }
        };

        // Apply the residual predicate to each staged record; collect the
        // vectors that pass into a residual-matching staged set.
        let mut rows = staged_bytes.iter();
        let passing = passing_staged(staged, |id| {
            let Some(Some(bytes)) = rows.next() else {
                return false;
            };
            match residual_cb {
                None => true,
                Some(cb) => match shamir_types::record_view::RecordView::new(bytes) {
                    Ok(view) => cb.matches(&view, ctx),
                    Err(_) => {
                        // malformed → skip, but report it.
                        corrupt.push(CorruptRecordRef {
                            table: self.name().to_string(),
                            id,
                        });
                        false
                    }
                },
            }
        });

        if passing.is_empty() {
            return ranked;
        }

        // Score the residual-matching staged vectors brute-force and merge.
        // #2693: `passing` is owned here — use the owned fast path so the
        // blocking-pool scorer does not copy the staged matrix again.
        let scored = match hnsw.score_staged_candidates_owned(query, k, passing).await {
            Ok(s) => s,
            Err(_) => return ranked,
        };
        ranked.extend(scored);
        ranked.sort_by(|a, b| a.1.total_cmp(&b.1));
        ranked.truncate(k as usize);
        ranked
    }

    /// Build a `QueryResult` from pre-filter / co-filter ranked output.
    ///
    /// V3.2: shared helper for pre-filter and co-filter paths. Takes the
    /// ranked `(RecordId, f32)` pairs, resolves them to record bytes,
    /// projects, and returns the QueryResult with the given `index_tag`.
    ///
    /// F-10 (#800): `corrupt` is the corrupt-record list already collected by
    /// `merge_staged_filtered` (staged rows dropped from the residual pass);
    /// this function extends it with any committed rows that fail to decode
    /// during projection below, and the union becomes
    /// `QueryResult::corrupt_records`.
    #[allow(clippy::too_many_arguments)]
    async fn build_filtered_vector_result(
        &self,
        query: &ReadQuery,
        interner: &Interner,
        ctx: &FilterContext<'_>,
        tx: Option<&shamir_tx::TxContext>,
        start: Instant,
        ranked: &[(RecordId, f32)],
        index_tag: &str,
        corrupt: Vec<CorruptRecordRef>,
        contract: RowContract,
    ) -> DbResult<QueryResult> {
        let rids: Vec<RecordId> = ranked.iter().map(|(r, _)| *r).collect();
        let raw = self.get_many_bytes_tx(&rids, tx).await?;
        let rows = rids
            .into_iter()
            .zip(raw)
            .filter_map(|(id, bytes)| bytes.map(|b| (id, b)))
            .collect();
        Box::pin(self.postprocess_candidates(
            query, ctx, interner, rows, index_tag, start, corrupt, contract,
        ))
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn postprocess_candidates(
        &self,
        query: &ReadQuery,
        ctx: &FilterContext<'_>,
        interner: &Interner,
        rows: Vec<(RecordId, Bytes)>,
        index_tag: &str,
        start: Instant,
        mut corrupt: Vec<CorruptRecordRef>,
        contract: RowContract,
    ) -> DbResult<QueryResult> {
        let total = rows.len() as u64;
        let eligible = index2_shortcut_eligible(query);
        let (rows, pagination) = if eligible {
            // Validate ALL candidate bytes before slicing, using the same gate
            // as read_collecting_from. Corrupt rows neither consume the page
            // nor contribute to total_count, even outside the requested page.
            let rows: Vec<_> = rows
                .into_iter()
                .filter(|(id, bytes)| {
                    if shamir_types::record_view::RecordView::new(bytes).is_ok() {
                        true
                    } else {
                        corrupt.push(CorruptRecordRef {
                            table: self.name().to_string(),
                            id: *id,
                        });
                        false
                    }
                })
                .collect();
            let valid_total = rows.len() as u64;
            let (skip, take) = query.pagination.resolve();
            let has_next = take.is_some_and(|take| skip.saturating_add(take) < valid_total);
            let (rows, pagination) =
                exec::apply_pagination(rows, &query.pagination, query.count_total);
            let pagination = pagination.map(|info| info.with_has_next(has_next));
            (rows, pagination)
        } else {
            (rows, None)
        };
        // A simple select goes from the stored bytes to the reply, as a
        // scanned row does.
        if eligible && contract.is_numeric() && is_select_simple(&query.select, None) {
            if let Some(meter) = ctx.row_byte_meter {
                meter.viewed(rows.len() as u64);
            }
            let mut page = query.clone();
            page.pagination = shamir_query_types::read::Pagination::None;
            page.count_total = false;
            let (records, _) = numeric_page(&page, &rows, self.name(), &mut corrupt)?;
            let ids: Vec<RecordId> = rows.iter().map(|(id, _)| *id).collect();
            let records_returned = records.len() as u64;
            let mut result = QueryResult::with_stats(
                records,
                QueryStats {
                    index_used: Some(index_tag.into()),
                    records_scanned: total,
                    records_returned,
                    execution_time_us: start.elapsed().as_micros() as u64,
                },
            )
            .with_versions(collect_versions(
                query.with_version,
                self.mvcc_store_ref(),
                &ids,
            ))
            .with_corrupt_records(corrupt);
            result.pagination = pagination;
            return Ok(result);
        }
        let batch = rows
            .into_iter()
            .map(|(id, b)| (id, RecordCow::Borrowed(b)))
            .collect();
        let stream: DynBatchStream<'_> = Box::pin(futures::stream::once(async move { Ok(batch) }));
        // Eligible candidates were paged before projection. Use the SAME
        // collecting projection/corruption/version pipeline without paging twice.
        let mut unpaged;
        let effective = if eligible {
            unpaged = query.clone();
            unpaged.pagination = shamir_query_types::read::Pagination::None;
            &unpaged
        } else {
            query
        };
        let mut result = Box::pin(
            self.read_collecting_from(effective, ctx, interner, None, stream, start, contract),
        )
        .await?;
        if eligible {
            result.pagination = pagination;
        }
        if let Some(stats) = result.stats.as_mut() {
            stats.index_used = Some(index_tag.into());
            stats.records_scanned = total;
        }
        corrupt.append(&mut result.corrupt_records);
        result.corrupt_records = corrupt;
        Ok(result)
    }
}
