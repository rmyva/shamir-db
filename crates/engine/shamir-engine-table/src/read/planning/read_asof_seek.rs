//! F-53b Step 2 (#878): AsOf-aware sorted-index keyset seek for `read_as_of`.
//!
//! Sibling of `read_index_scan.rs::read_keyset_seek` (the `Temporal::Latest`
//! fast path). Mirrors its ordered-walk + stale-posting-resume loop, but adds
//! the per-candidate MVCC-version classifier proven by F-53b Step 1's spike
//! (`docs/dev-artifacts/research/f53b-cursor-seek-spike.md`): each index
//! candidate is classified against the cursor's pinned snapshot version via
//! `MvccStore::version_of` + `get_at`, so a row INSERTed after the pin is
//! correctly excluded (snapshot isolation preserved) while the seek cost stays
//! `O(page_size)` per page instead of the `O(N)` the full-rescan
//! `read_as_of` baseline pays.
//!
//! The §5.1 gate (`SortedIndexManager::last_mutation_version(index_name) <=
//! pinned`) is checked by the caller (`read_as_of`) BEFORE dispatching here,
//! for the SPECIFIC `index_name` the seek is planned against. It guarantees
//! that, AT ENTRY, the current-state index provably mirrors the pinned
//! snapshot's postings, so the §1.3 cases (UPDATE to the indexed field,
//! DELETE after pin) — which a current-state index CANNOT serve — could not
//! already have happened. The `concurrent_modified` counter classifies any
//! candidate the walk actually OBSERVES with a bumped version — but it cannot
//! catch a posting that a concurrent mutation REMOVES from the observed range
//! entirely (DELETE) or MOVES out of it (an UPDATE to the indexed field): such
//! a posting is simply absent from the walk, never reaches the classifier,
//! and the page would silently omit a row that existed in the pinned
//! snapshot.
//!
//! F-58 (#884) closes this: the entry gate is only checked ONCE, but the walk
//! below is a multi-iteration, multi-`.await` loop — a mutation landing
//! DURING that window is a genuine TOCTOU race the entry check alone cannot
//! catch. The fix is a symmetric POST-scan re-check of the same predicate
//! (`last_mutation_version(index_name) > pinned_version` ⇒ fall back), added
//! after the loop and the `concurrent_modified` check, before this arm
//! commits to returning its result. This works because
//! `last_mutation_version(index_name)` is a monotonic, `Acquire`/`AcqRel`
//! -ordered per-index high-water mark
//! (`shamir-index/src/base_index/sorted_index_manager.rs`) — any mutation to
//! `index_name` whose effect the walk could have observed necessarily bumps
//! THIS index's counter, and the post-check's `Acquire` load is guaranteed to
//! see it (or later).
//!
//! F-67 (#893) re-derives this proof per-index (the mechanism was previously
//! a single manager-wide counter — see that task's brief for the scope
//! narrowing rationale): the argument transfers directly, because it never
//! actually depended on the counter being shared across indexes, only on
//! "any mutation THIS candidate's posting could have been affected by bumps
//! THIS counter before the walk could observe the effect" — which holds
//! per-index exactly as it held manager-wide. A mutation to a DIFFERENT
//! sorted index on the same table does NOT bump `index_name`'s counter and
//! correctly does not trip either the entry gate or this post-check.
//!
//! ## Bump-vs-apply ordering (both paths now bump-before-apply — closed by F-74)
//!
//! - **Non-tx direct path** (`on_record_created`/`on_record_updated`/
//!   `on_records_created_batch`/`on_record_deleted`,
//!   `sorted_index_manager.rs`): bumps the per-index high-water (via
//!   `bump_touched_indexes`, computed from the planner's `Vec<IndexWriteOp>`)
//!   FIRST, applies the posting mutation SECOND. This is the SAFER order for
//!   the post-check: if the scan ever observes the mutation's effect, the
//!   bump necessarily already happened — zero residual window. The only
//!   cost is a possible false-positive fallback (bump fired, apply hadn't
//!   landed yet), which is always safe (the full-scan fallback is correct
//!   by construction).
//! - **Tx-commit path** (`commit_phases.rs::apply_index_batch`, Phase 5c):
//!   PRE-F-74, this path applied the posting mutation FIRST and bumped the
//!   per-index high-water SECOND — the ordering this module originally
//!   assumed, and the opposite of the non-tx path above. That left a narrow
//!   window, unprotected by any `.await`-based happens-before edge on the
//!   SAME tokio task, where a genuinely concurrent reader on ANOTHER OS
//!   thread (tokio is a multi-threaded work-stealing runtime by default in
//!   this workspace — the absence of an interleaved `.await` on the
//!   committing task says nothing about a *different* task/thread) could run
//!   its own entry-gate → scan → post-check sequence entirely inside that
//!   window: it could observe postings this commit had already mutated while
//!   the epoch still read as unbumped, pass both checks, and return a
//!   silently short/wrong AsOf page. **F-74 (#901) closes this**:
//!   `apply_index_batch` now bumps `bump_touched_indexes` BEFORE
//!   `apply_index_ops_at_commit`, mirroring the non-tx path's order exactly.
//!   The tx-commit path is no longer the odd one out, and the residual this
//!   section used to accept as out-of-scope for F-58/F-67 no longer exists:
//!   there is no ordering under which either path can reach a state where
//!   postings have changed but the counter has not. The remaining (safe)
//!   possibility on both paths is the SAME one described above for the
//!   non-tx path — bump lands, apply has not yet landed — which only costs a
//!   spurious full-scan fallback, never a wrong answer.

use std::time::Instant;

use bytes::Bytes;
use shamir_query_types::read::OrderDirection;
use shamir_types::core::interner::Interner;
use shamir_types::core::sort_codec;
use shamir_types::types::record_id::RecordId;

use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_engine_query::query::read::order::PREALLOC_CAP;
use shamir_engine_query::query::read::{
    exec, CorruptRecordRef, QueryRecord, QueryResult, QueryStats, ReadQuery,
};
use shamir_storage::error::{DbError, DbResult};

use crate::read::dispatch::explain::apply_select_value_bytes;
use crate::read::execution::page_bound::readable_row;
use crate::table_manager::TableManager;

use super::read_planner::nulls_come_first;
use crate::read::dispatch::scan::KeysetSource;

// ─────────────────────────────────────────────────────────────────────────────
// F-58 (#884): test-only pause seam — parks `read_as_of_keyset_seek` AFTER
// the entry gate has passed (the caller checks `last_mutation_version() <=
// pinned` before dispatching here) but BEFORE the loop's first iteration.
//
// Mirrors the `PostBarrierPreWriteHook` / `TEST_POST_BARRIER_PRE_WRITE_HOOK`
// convention (table_manager_crud.rs, F-48 #859). One-shot: only the FIRST
// seek to reach this seam actually parks (CAS true→false); every later seek
// passes straight through. `nextest` runs each test in its own process, so
// the global cannot leak across test files.
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(any(test, feature = "test-util"))]
#[doc(hidden)]
#[derive(Debug)]
pub struct SeekLoopPreIterHook {
    pub reached: std::sync::atomic::AtomicUsize,
    pub resume: tokio::sync::Notify,
    pub armed: std::sync::atomic::AtomicBool,
}

#[cfg(any(test, feature = "test-util"))]
#[doc(hidden)]
pub static TEST_SEEK_LOOP_PRE_ITER_HOOK: std::sync::OnceLock<std::sync::Arc<SeekLoopPreIterHook>> =
    std::sync::OnceLock::new();

/// Parks on `TEST_SEEK_LOOP_PRE_ITER_HOOK` if a test installed one;
/// a true no-op otherwise.
async fn fire_seek_loop_pre_iter_test_hook() {
    #[cfg(any(test, feature = "test-util"))]
    if let Some(hook) = TEST_SEEK_LOOP_PRE_ITER_HOOK.get() {
        hook.reached
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let should_pause = hook
            .armed
            .compare_exchange(
                true,
                false,
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
            )
            .is_ok();
        if should_pause {
            hook.resume.notified().await;
        }
    }
}

/// #2610: cfg(test)-only wrapper so `read_temporal.rs`'s pinned AsOf
/// AGGREGATE scan path can park on the same seam without widening the
/// private hook's visibility to production callers. The pause must land
/// AFTER `pin_as_of` but BEFORE any row is read; `read_temporal.rs` only
/// invokes this when `exec::has_aggregates(&query.select)`, so the seek arm
/// (with its own F-58 hook deeper in) is never hijacked.
#[cfg(test)]
pub(crate) async fn fire_asof_aggregate_pause_test_hook() {
    fire_seek_loop_pre_iter_test_hook().await;
}

impl TableManager {
    /// F-53b Step 2 (#878): AsOf-aware sorted-index keyset seek.
    ///
    /// Walks the sorted index in ORDER BY direction via
    /// `lookup_range_first_k_page` (the SAME primitive the
    /// `Temporal::Latest` keyset-seek fast path uses), and for EACH candidate
    /// record id applies a pinned-version visibility check against the MVCC
    /// store — the classifier proven by F-53b Step 1:
    ///
    /// - `version_of(id) != 0 && <= pinned` ⇒ the record's CURRENT committed
    ///   value was written at/before the pin, so (MVCC immutability) its AS-OF
    ///   value EQUALS its current value and the index posting's position is
    ///   correct for the pinned snapshot. Read it via `get_at(id, pinned)` and
    ///   include it.
    /// - `version_of(id) > pinned || == 0` + `get_at(id, pinned) == None` ⇒
    ///   INSERT-after-pin: the record did not exist at the pin. EXCLUDE.
    /// - `version_of(id) > pinned || == 0` + `get_at(id, pinned) == Some` ⇒
    ///   MODIFY-after-pin (UPDATE to the indexed field or a re-creation after
    ///   a post-pin delete). Flag `concurrent_modified`; under a correct
    ///   §5.1 gate this case is impossible. If it fires, this method returns
    ///   `Ok(None)` so the caller falls back to the full scan.
    ///
    /// Returns `Ok(Some(result))` on a successful page. Returns `Ok(None)` as
    /// the defence-in-depth fallback signal when `concurrent_modified > 0` is
    /// detected — the caller (`read_as_of`) then falls through to the existing
    /// full-scan path for this page.
    ///
    /// `records_scanned` in the returned stats is the number of physical index
    /// postings the seek walked (`candidates_examined` in the spike), NOT the
    /// full table size — this is the asymptotic win: `O(page_size)` here vs
    /// `O(N)` for the baseline.
    #[allow(clippy::too_many_arguments)] // read-path parameters mirror read_keyset_seek
    pub(crate) async fn read_as_of_keyset_seek(
        &self,
        query: &ReadQuery,
        ctx: &FilterContext<'_>,
        interner: &Interner,
        index_name: u64,
        encoded_key: &[u8],
        after_id: Option<&RecordId>,
        limit: usize,
        direction: OrderDirection,
        pinned_version: u64,
        contract: crate::read::numeric_row::RowContract,
        start: Instant,
    ) -> DbResult<Option<QueryResult>> {
        let mvcc = self.mvcc_store_ref().ok_or_else(|| {
            shamir_storage::error::DbError::Validation(
                "AsOf keyset seek requires an MVCC-backed table".to_string(),
            )
        })?;

        let forward = matches!(direction, OrderDirection::Asc);
        // Where the index cannot give a scan's rows, scan the snapshot: the
        // full-scan tail of `read_as_of` would ignore the key.
        let scan = || {
            self.read_keyset_scan(
                query,
                ctx,
                interner,
                KeysetSource::AsOf(pinned_version),
                contract,
                start,
            )
        };
        let bytes_held = match self.sorted_indexes().holds_bytes(index_name).await {
            // Drain window — the caller's full scan.
            Err(DbError::IndexDrainInProgress(_)) => return Ok(None),
            held => held?,
        };
        if sort_codec::is_null(encoded_key) || bytes_held {
            return scan().await.map(Some);
        }

        let nulls_first = query
            .order_by
            .as_ref()
            .and_then(|order| order.items.first())
            .is_some_and(nulls_come_first);
        // A short page needs the proof; count before the walk, not after it.
        if !nulls_first && self.sorted_indexes().row_proof_open(index_name) {
            self.prove_sorted_index_rows(index_name).await?;
        }

        // F-58 (#884): test seam — park AFTER the entry gate passed (the
        // caller already checked `last_mutation_version() <= pinned`) but
        // BEFORE the loop starts reading postings. This is the TOCTOU window
        // the post-scan re-check below closes.
        fire_seek_loop_pre_iter_test_hook().await;

        // Ordered walk + stale-posting-resume loop — mirrors
        // `read_keyset_seek`'s loop, generalised to also resume past
        // version-filtered candidates (INSERT-after-pin exclusions).
        let mut matched: Vec<(RecordId, Bytes)> = Vec::with_capacity(limit.min(PREALLOC_CAP));
        let mut after_key: Option<Bytes> = None;
        let mut candidates_examined: u64 = 0;
        let mut concurrent_modified: u64 = 0;
        let mut corrupt: Vec<CorruptRecordRef> = Vec::new();

        loop {
            let need = (limit - matched.len()).min(PREALLOC_CAP);
            // `after_id` is the fixed client reference (the row the CLIENT
            // already has from a PREVIOUS request). It only affects rows whose
            // encoded value still equals `encoded_key`, so re-passing it on
            // every internal-loop iteration is safe (mirrors `read_keyset_seek`
            // / task #537's fix).
            // P0-3a (#1037): if the sorted index is being dropped, fall back to full scan.
            let (id_vec, cursor) = match self
                .sorted_indexes()
                .lookup_page_in_scan_order(
                    index_name,
                    Some(encoded_key),
                    after_id,
                    after_key.as_deref(),
                    need,
                    forward,
                )
                .await
            {
                Ok(result) => result,
                Err(DbError::IndexDrainInProgress(_)) => {
                    // Index is in drain window — fall back to full scan.
                    return Ok(None);
                }
                Err(e) => return Err(e),
            };
            candidates_examined += id_vec.len() as u64;
            if let Some(meter) = ctx.row_byte_meter {
                meter.viewed(id_vec.len() as u64);
            }

            // CR-C3 (#778): batch-fetch the AS-OF bytes for all candidates in
            // one vectored `get_at_many` call instead of one `get_at` await
            // per record.
            let keys: Vec<Bytes> = id_vec.iter().map(|id| id.to_bytes()).collect();
            let asof_values = mvcc.get_at_many(&keys, pinned_version).await?;

            for (id, asof_bytes) in id_vec.iter().zip(asof_values) {
                let v = mvcc.version_of(id.as_bytes());
                if v != 0 && v <= pinned_version {
                    // Common path: no concurrent write on this key since the
                    // pin. By MVCC immutability the current value IS the
                    // pinned value, so the posting's position is correct for
                    // the snapshot.
                    if let Some(bytes) = asof_bytes {
                        if !readable_row(&bytes) {
                            corrupt.push(CorruptRecordRef {
                                table: self.name().to_string(),
                                id: *id,
                            });
                            continue;
                        }
                        matched.push((*id, bytes));
                        if matched.len() == limit {
                            break;
                        }
                    }
                    // A `None` here is a tombstone/no-value edge — skip.
                } else {
                    // A write landed on this key after the pin (or the cell is
                    // cold). Distinguish INSERT-after-pin from MODIFY-after-pin.
                    match asof_bytes {
                        None => {} // INSERT-after-pin: correctly excluded.
                        Some(_) => {
                            // MODIFY-after-pin: the posting's current position
                            // is NOT trustworthy for the pinned snapshot. Under
                            // a correct §5.1 gate this is impossible; keep as
                            // defence-in-depth and signal fallback below.
                            concurrent_modified += 1;
                        }
                    }
                }
            }

            // Stop when the page filled `limit`, or the index range is truly
            // exhausted (no resume cursor) — a genuine short last page.
            match cursor {
                Some(c) if matched.len() < limit => after_key = Some(c),
                _ => break,
            }
        }

        // Defence-in-depth: if the §5.1 gate somehow missed (should be
        // impossible — the caller checks `last_mutation_version() <= pinned`
        // before dispatching here), fall back to the full scan for this page
        // rather than returning a wrong result.
        if concurrent_modified > 0 {
            return Ok(None);
        }

        // F-58 (#884) / F-67 (#893): post-scan re-check of the entry gate's
        // predicate, now keyed to THIS index (`index_name`) only. The entry
        // gate (checked once in `read_as_of` before dispatching here) can be
        // invalidated by a concurrent UPDATE/DELETE to THIS SAME index
        // landing DURING the loop above — a posting the walk has not yet
        // reached (or already passed) can vanish entirely, and the
        // `concurrent_modified` classifier above can only flag candidates it
        // actually observes. This symmetric re-check closes that TOCTOU
        // window: any mutation to `index_name` that could have raced the
        // walk bumps THIS index's counter, and the post-check's Acquire load
        // observes it (see the module doc for the bump-vs-apply ordering
        // analysis — the same proof, re-derived per-index: it does not rely
        // on the counter being manager-wide, only on it being monotonic and
        // bumped for every mutation THIS index's postings undergo). If this
        // fires, the caller falls through to the full scan — correct by
        // construction. A concurrent mutation to a DIFFERENT index does not
        // bump `index_name`'s counter and correctly does not trip this
        // re-check.
        if self.sorted_indexes().last_mutation_version(index_name) > pinned_version {
            return Ok(None);
        }

        if matched.len() < limit
            && !nulls_first
            && !self
                .sorted_indexes()
                .holds_every_row_since(index_name, pinned_version)
        {
            return scan().await.map(Some);
        }

        // Project to QueryValue in value order — no sort, no exclusion filter
        // (both are handled by the ordered early-stop walk + the version
        // classifier above). Mirrors `read_keyset_seek`'s tail.
        let result_qv = apply_select_value_bytes(
            &matched,
            &query.select,
            interner,
            ctx,
            self.name(),
            &mut corrupt,
        )
        .await?;

        let records_scanned = candidates_examined;
        let records_returned = result_qv.len() as u64;

        let records: Vec<QueryRecord> = match contract {
            // Local keyset rows keep the historical `InsertedRecord` shape
            // (name-keyed fields + the record id in the carrier), mirroring
            // `read_keyset_seek`.
            crate::read::numeric_row::RowContract::LocalDirect => matched
                .iter()
                .map(|(id, _)| *id)
                .zip(result_qv)
                .map(|(id, fields)| {
                    QueryRecord::Inserted(shamir_query_types::write::InsertedRecord {
                        id: Some(id),
                        fields,
                    })
                })
                .collect(),
            // Numeric rows are the typed field-id / slot-keyed read rows with
            // the record id in the carrier.
            crate::read::numeric_row::RowContract::Numeric(_) => {
                let ids: Vec<RecordId> = matched.iter().map(|(id, _)| *id).collect();
                crate::read::numeric_row::records_from_qvs(
                    result_qv,
                    contract,
                    &query.select,
                    query.group_by.as_ref(),
                    &ids,
                    interner,
                    ctx,
                )?
            }
        };

        Ok(Some(
            QueryResult::with_stats(
                records,
                QueryStats {
                    index_used: Some(format!("sorted_idx_{index_name}_asof_keyset")),
                    records_scanned,
                    records_returned,
                    execution_time_us: start.elapsed().as_micros() as u64,
                },
            )
            .with_pagination(exec::fast_path_pagination(&query.pagination))
            .with_corrupt_records(corrupt),
        ))
    }
}
