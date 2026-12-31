use shamir_collections::TFxMap;
use shamir_collections::THasher;
use shamir_storage::error::DbError;
use shamir_storage::types::KvOp;
#[cfg(any(test, feature = "test-util"))]
use shamir_storage::types::Store;
use shamir_tunables::instance_defaults::INTERNER_CHECKPOINT_INTERVAL;
use shamir_tx::{IndexWriteOp, TxContext};

#[cfg(any(test, feature = "test-util"))]
use std::sync::Arc;

use super::data_batch::{apply_data_batch, collect_data_batches};
use super::materialize::{apply_vector_delta_batch, apply_vector_graph_batch};
use crate::meta::recovery_marker::{
    load_last_committed, load_next_tx_id_snapshot, save_last_committed, save_next_tx_id_snapshot,
};
use crate::repo::index_undo::index_undo_op;
use crate::table::TableManager;
use crate::tx::commit::core::RepoCore;
use crate::tx::tx_outcome::MaterializationState;

/// Bounded inline retry budget for a post-commit materialization
/// sub-phase. A few attempts absorb transient storage hiccups; a
/// persistent failure falls through to deferral (recovery re-applies the
/// WAL entry). Transient-vs-persistent is NOT perfectly classified —
/// idempotent re-application makes that unnecessary.
pub const MATERIALIZE_ATTEMPTS: u32 = 3;

/// Test-only injection: when set to a non-zero tx_id, Phase 5c (index
/// apply) returns a synthetic storage error for the matching tx. Used by
/// `commit_phase5_defer_tests` to prove a post-commit-point failure is
/// reported COMMITTED-with-deferred-materialization (not aborted) and is
/// then reconciled by recovery. Persisted across the bounded retry so
/// the failure is treated as persistent → deferral.
#[cfg(any(test, feature = "test-util"))]
pub static FAIL_PHASE_5C_TX_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Test-only injection: the undo record of the matching tx cannot be written.
#[cfg(any(test, feature = "test-util"))]
pub static FAIL_INDEX_UNDO_TX_ID: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// Test-only injection (audit MED multi-table deferral): when
/// [`FAIL_PHASE_5A_TX_ID`] matches the committing tx AND
/// [`FAIL_PHASE_5A_TABLE_TOKEN`] matches the table being applied, Phase 5a
/// (`apply_data_batch`) returns a synthetic storage error for THAT TABLE
/// ONLY. Keyed by `(table_token, tx_id)` — unlike [`FAIL_PHASE_5C_TX_ID`]
/// which fires for every table of the tx — so a test can fail the SECOND
/// table's data write while the first commits cleanly, producing the
/// partial cross-table materialization the audit flagged. Persisted across
/// the bounded retry so the failure is treated as persistent → deferral.
/// Both registers must be non-zero to arm; a zero token disarms.
#[cfg(any(test, feature = "test-util"))]
pub static FAIL_PHASE_5A_TX_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Companion table-token selector for [`FAIL_PHASE_5A_TX_ID`]. See its doc.
#[cfg(any(test, feature = "test-util"))]
pub static FAIL_PHASE_5A_TABLE_TOKEN: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// Test-only injection (P2 perf fix regression, audit 4.7): unlike
/// [`FAIL_PHASE_5A_TX_ID`] (fails EVERY attempt, proving deferral), this
/// pair fails exactly [`FAIL_PHASE_5A_TRANSIENT_REMAINING`] attempts for
/// the matching tx and then lets the real call through — so a test can
/// prove the bounded retry in `retry_materialize` genuinely RECOVERS
/// (not just defers) once `apply_data_batch` no longer needs an upfront
/// `ops.clone()`: the SAME borrowed `&[KvOp]` must still be applied
/// correctly on the attempt that finally succeeds.
#[cfg(any(test, feature = "test-util"))]
pub static FAIL_PHASE_5A_TRANSIENT_TX_ID: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// Remaining-failures counter for [`FAIL_PHASE_5A_TRANSIENT_TX_ID`]. Each
/// matching call to `apply_data_batch` decrements this and fails while it
/// is `> 0`; once it reaches `0` the call goes through for real.
#[cfg(any(test, feature = "test-util"))]
pub static FAIL_PHASE_5A_TRANSIENT_REMAINING: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(0);

/// Test-only injection: when set to a non-zero tx_id, the post-lock HNSW
/// promote (Phase 5d, `apply_vector_graph_batch`) returns a synthetic error
/// for the matching tx. Used by `commit_phase5_tests` to prove III.5: a
/// failed promote AFTER `commit_lock` release + Phase 7 does NOT defer the
/// tx (data + index already committed under the lock; the WAL marker is
/// gone; the graph reconciles via restore-on-open of the durable delta
/// chunk that was appended PRE-publish by `apply_vector_delta_phase`).
/// Persisted across the bounded retry so the failure is treated as
/// persistent.
#[cfg(any(test, feature = "test-util"))]
pub static FAIL_VECTOR_PROMOTE_TX_ID: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// Test-only injection (round-2 finding 1): unlike
/// [`FAIL_VECTOR_PROMOTE_TX_ID`] (which fires BEFORE the ticket loop, so
/// every attempt fails and the tickets Drop unentered), this pair fails
/// exactly [`FAIL_VECTOR_PROMOTE_ONCE_REMAINING`] attempts for the matching
/// tx at the APPLY level INSIDE the ticket loop (after `wait_turn`, before
/// `promote`), so the FIRST attempt fails while the ticket's turn is HELD
/// and the in-loop bounded retry re-runs and succeeds — proving a failed
/// promote is retried with the ticket STILL ACTIVE, not silently
/// acknowledged via a consumed ticket.
#[cfg(any(test, feature = "test-util"))]
pub static FAIL_VECTOR_PROMOTE_ONCE_TX_ID: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// Remaining-failures counter for [`FAIL_VECTOR_PROMOTE_ONCE_TX_ID`]. Each
/// matching in-loop attempt decrements this and fails while it is `> 0`;
/// once it reaches `0` the real `promote` goes through. Mirrors the
/// `FAIL_PHASE_5A_TRANSIENT_REMAINING` pattern.
#[cfg(any(test, feature = "test-util"))]
pub static FAIL_VECTOR_PROMOTE_ONCE_REMAINING: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(0);

/// Test-only injection (#426, VR-4 Phase 5d durability variant A): when set
/// to a non-zero tx_id, the PRE-publish delta-chunk append
/// (`apply_vector_delta_batch` / `apply_vector_delta_phase`) returns a
/// synthetic error for the matching tx. Unlike [`FAIL_VECTOR_PROMOTE_TX_ID`]
/// (the graph-half), a delta-half failure MUST surface as `Deferred`: the
/// durable delta-log is the bridge `restore_on_open` relies on, so a
/// pre-publish delta-append failure leaves the vector mutation without a
/// durable echo — the tx is COMMITTED-by-data but the vector is not
/// durably materialized, so recovery cannot reconcile it. Surfacing
/// `Deferred` (not a silent `Complete`) gives the client a detectable
/// signal to retry. Persisted across the bounded retry so the failure is
/// treated as persistent → deferral (not a transient retry success).
#[cfg(any(test, feature = "test-util"))]
pub static FAIL_VECTOR_DELTA_TX_ID: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// F-74 (#901) test-only pause/resume handshake for
/// `apply_index_batch`'s bump-vs-apply seam. Shape mirrors
/// `read_asof_seek.rs`'s `SeekLoopPreIterHook` / `TEST_SEEK_LOOP_PRE_ITER_HOOK`
/// (F-58) and `commit.rs`'s `PostValidatePrePublishHook` /
/// `TEST_POST_VALIDATE_PRE_PUBLISH_HOOK`: `reached` lets the driving test
/// detect (via a `yield_now` poll loop, no sleeps) that the committing tx has
/// actually parked at the seam; `resume` is the release signal; `armed`
/// makes the pause one-shot (CAS true→false) so only the FIRST committer to
/// reach the seam in a given test actually parks.
#[cfg(any(test, feature = "test-util"))]
#[derive(Debug)]
pub struct IndexBatchBumpApplyHook {
    pub reached: std::sync::atomic::AtomicUsize,
    pub resume: tokio::sync::Notify,
    pub armed: std::sync::atomic::AtomicBool,
}

#[cfg(any(test, feature = "test-util"))]
pub static TEST_INDEX_BATCH_BUMP_APPLY_HOOK: std::sync::OnceLock<
    std::sync::Arc<IndexBatchBumpApplyHook>,
> = std::sync::OnceLock::new();

/// Parks on `TEST_INDEX_BATCH_BUMP_APPLY_HOOK` if a test installed one; a
/// true no-op otherwise. Fires strictly between the bump and apply calls in
/// `apply_index_batch`.
async fn fire_index_batch_bump_apply_test_hook() {
    #[cfg(any(test, feature = "test-util"))]
    if let Some(hook) = TEST_INDEX_BATCH_BUMP_APPLY_HOOK.get() {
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

/// Async-mode helper: run Phase 5a (data) inline on the client path.
///
/// Mirrors the per-table loop in `crate::tx::commit::materialize` (drain → bounded retry →
/// log warn on persistent failure) but writes outcomes into a shared
/// `Arc<AtomicBool>` so the background tail can flip its final state to
/// `Deferred` if a data write actually failed. The DATA write must finish
/// before ack so read-your-own-writes on data holds.
pub(crate) async fn apply_data_phase(tx: &mut TxContext, repo: &RepoCore, commit_version: u64) {
    let tx_id = tx.tx_id.0;
    let snapshot_version = tx.snapshot_version;
    let data_batches = collect_data_batches(tx);
    for (table_id, base, ops) in data_batches {
        if let Err(e) = retry_materialize(MATERIALIZE_ATTEMPTS, || {
            apply_data_batch(
                repo,
                table_id,
                base.clone(),
                &ops,
                commit_version,
                snapshot_version,
                tx_id,
            )
        })
        .await
        {
            // A data-apply failure on the ack path is logged here and
            // RE-SURFACED via the inflight WAL marker — the tail will see
            // an empty staging (data already drained) but the recovery
            // contract still holds: the marker is left inflight, recovery
            // replays the WAL entry. Mark the tx as having an async-prefix
            // failure so the background tail forces `Deferred`.
            log::warn!(
                "commit_tx (async) Phase 5a (data) failed for tx {tx_id} \
                 commit_version {commit_version} table {table_id}: {e}; deferring to recovery"
            );
            tx.async_prefix_failed = true;
        }
    }
}

#[cfg(any(test, feature = "test-util"))]
pub static TEST_PRE_VECTOR_DELTA: std::sync::OnceLock<(
    &'static str,
    super::materialize::PreVisibilityPublishHook,
)> = std::sync::OnceLock::new();

/// VR-4 (#426) Phase 5d durability — variant A: append the durable
/// delta-log chunk(s) for this tx's staged vectors + deletes BEFORE
/// `version_guard.commit()` (pre-publish), so `restore_on_open`'s
/// `replay_delta` re-materializes the vectors over the base snapshot on
/// the next open. Closes the W-2 window where a post-ack crash could
/// leave a committed vector WITHOUT a durable delta echo (the live graph
/// is RAM-only and dies with the process; the delta-log was the only
/// durable bridge, and before #426 it was appended POST-publish).
///
/// This runs the DELTA half only. The GRAPH half
/// (`apply_staged_vector_deletes` + `apply_staged_vectors`, which mutate
/// the in-RAM HNSW graph) stays in `promote_vectors` AFTER the lock — it
/// is a derived read-accelerator (III.5) and its unbounded per-vector work
/// must not stall other committers under `commit_lock`.
///
/// Failure semantics (§5.3 of the design): a persistent delta-append
/// failure flips the tx to `Deferred`. The WAL marker is left inflight so
/// recovery re-applies the data; BUT recovery does NOT replay the vector
/// mutation (vectors are not serialised in the WAL — they are derived).
/// So a delta failure is still a loss of the vector mutation from the
/// live graph — BUT now it is DETECTABLE pre-ack (`Deferred` +
/// warn-log), unlike the prior silent post-ack loss. The client can retry
/// the tx. Aborting before publish is impossible (Phase 4 already made
/// the data durable); the `Deferred` signal is the honest surface.
///
/// Idempotency: `replay_delta` applies `DeltaOp::Upsert`/`Delete` via
/// `adapter.upsert/delete` (last-write-wins), so a duplicate chunk on a
/// re-attempt after restart converges. `next_delta_idx.fetch_add` in
/// `append_vector_delta` may produce a duplicate chunk index on retry —
/// `Store::set` overwrites the same chunk key (last-writer-wins).
pub(crate) async fn apply_vector_delta_phase(
    tx: &mut TxContext,
    repo: &RepoCore,
    commit_version: u64,
) {
    let tx_id = tx.tx_id.0;

    // Shared sync/AsyncIndex boundary, before even the first reservation.
    #[cfg(any(test, feature = "test-util"))]
    if let Some((name, hook)) = TEST_PRE_VECTOR_DELTA.get() {
        if repo.name() == *name && hook.armed.swap(false, std::sync::atomic::Ordering::AcqRel) {
            hook.reached.notify_one();
            hook.resume.notified().await;
        }
    }

    // P0 index promote order (round-2 finding 2): reservations must follow
    // the SAME global total order (ascending table token) that
    // `promote_vectors` uses for promotion, so every tx reserves its
    // (token, backend descriptor id) pairs in one deterministic order. The
    // insert tokens and the delete-only tokens are therefore collected into
    // ONE sorted Vec and visited in that order: a token with staged inserts
    // takes the insert path (its deletes ride the same chunk — gap#1), a
    // token with ONLY deletes takes the delete-only path. Unsorted map
    // iteration would let two txs reserve the same two tables in opposite
    // orders, breaking the deadlock-freedom induction in
    // `apply_vector_graph_batch`.
    let mut tokens: Vec<u64> = tx
        .staged_vectors
        .iter()
        .filter(|(_, v)| !v.is_empty())
        .map(|(t, _)| *t)
        .collect();
    for (t, dels) in tx.staged_vector_deletes.iter() {
        // gap#1: delete-only tables (no staged inserts) still need their
        // tombstones echoed durably. Tokens that also appear in
        // `staged_vectors` are handled by the single insert-path call below.
        if !dels.is_empty() && !tx.staged_vectors.contains_key(t) {
            tokens.push(*t);
        }
    }
    tokens.sort_unstable();
    tokens.dedup();
    for token in tokens {
        let has_inserts = tx.staged_vectors.get(&token).is_some_and(|v| !v.is_empty());
        // This table's staged vector deletes ride the SAME delta chunk as
        // the inserts (gap#1: a replace = delete old + insert new on the
        // same rid). `append_vector_delta` writes both `DeltaOp::Upsert`
        // and `DeltaOp::Delete` ops in one chunk so a restart replays
        // tombstone-then-upsert over the base snapshot.
        let deleted: Vec<shamir_types::types::record_id::RecordId> = tx
            .staged_vector_deletes_for(token)
            .map(|s| s.to_vec())
            .unwrap_or_default();
        let result = if has_inserts {
            retry_materialize(MATERIALIZE_ATTEMPTS, || {
                let vecs = tx.staged_vectors_for(token).unwrap_or(&[]);
                apply_vector_delta_batch(repo, token, vecs, &deleted, tx_id, commit_version)
            })
            .await
        } else {
            // Delete-only table: empty vecs, tombstones only.
            retry_materialize(MATERIALIZE_ATTEMPTS, || {
                apply_vector_delta_batch(repo, token, &[], &deleted, tx_id, commit_version)
            })
            .await
        };
        match result {
            // P0 delta-prune: park the per-backend chunk acknowledgements on
            // the tx; promote_vectors calls them only after the graph half
            // succeeded, which is what advances the applied prune boundary.
            Ok((acks, promote_tickets)) => {
                let _ = tx.vector_delta_acks.insert_sync(token, acks);
                // P0 index promote order: park the turnstile tickets on the
                // tx; their Drop releases the turn on EVERY outcome.
                let _ = tx
                    .vector_promote_tickets
                    .insert_sync(token, promote_tickets);
            }
            Err(e) => {
                // The graph half still runs on Deferred. Pin under the row
                // locks so a newer direct write cannot retire its watermark
                // before this failed append reaches post-publish promotion.
                if let Ok(Some(tbl)) = repo.table_by_token(token).await {
                    let vecs = tx.staged_vectors_for(token).unwrap_or(&[]);
                    let tickets = tbl
                        .index2_registry()
                        .all_backends()
                        .await
                        .into_iter()
                        .filter_map(|b| shamir_index::backend::fallback_ticket(b, vecs, &deleted))
                        .collect();
                    let _ = tx.vector_promote_tickets.insert_sync(token, tickets);
                }
                log::warn!(
                    "commit_tx Phase 5d (delta-append, pre-publish) failed for tx {tx_id} \
                 commit_version {commit_version} table {token}: {e}; tx will be reported \
                 Deferred — the vector mutation has no durable delta echo and recovery will \
                 NOT re-apply it (vectors are derived, not WAL-replayed); client should retry"
                );
                tx.async_prefix_failed = true;
            }
        }
    }
}

/// Async-mode helper: run the materialization TAIL on the background task.
///
/// Phases (in order): 5c (index) → drop `uwl_guards` → 6.5 (markers) →
/// 7 (`wal.commit`). NEVER aborts: a sub-phase failure flips the returned
/// state to `Deferred` and leaves the WAL marker inflight, exactly like the
/// sync deferral path. `recover_v2_inflight` is the eventual reconciler.
pub(crate) async fn materialize_async_tail(
    tx: &mut TxContext,
    repo: &RepoCore,
    commit_version: u64,
    uwl_guards: Vec<tokio::sync::OwnedMutexGuard<()>>,
    drain_guards: Vec<crate::table::writer_drain_barrier::WriterDrainGuard>,
) -> MaterializationState {
    let tx_id = tx.tx_id.0;
    let mut ok = !tx.async_prefix_failed;

    // Phase 5c: index postings.
    if !tx.index_write_set.is_empty() {
        let mut by_token: TFxMap<u64, Vec<IndexWriteOp>> =
            TFxMap::with_capacity_and_hasher(tx.index_write_set.len(), THasher::default());
        for (token, op) in std::mem::take(&mut tx.index_write_set) {
            by_token.entry(token).or_default().push(op);
        }
        for (token, ops) in by_token {
            if let Err(e) = retry_materialize(MATERIALIZE_ATTEMPTS, || {
                apply_index_batch(repo, token, &ops, tx_id, commit_version, false)
            })
            .await
            {
                log::warn!(
                    "commit_tx (async) Phase 5c (index) failed for tx {tx_id} \
                     commit_version {commit_version} table {token}: {e}; deferring to recovery"
                );
                // Published, so no orphan: the drain writes these postings and
                // must keep commits out while it does.
                repo.drainer().mark_index_unwritten(commit_version, token);
                ok = false;
            }
        }
    }

    // Release per-table unique_write_lock guards (HIGH-A): the Phase 2.6
    // guard window has closed (postings either published or deferred to
    // recovery; recovery is idempotent). Released even on a deferred 5c —
    // a stuck guard would only block non-tx writers.
    //
    // F-48b (#867): drop the kept-alive writer-drain guards at the SAME
    // point — Phase 5c has landed (or deferred to recovery), so the tx's
    // writes are observable. See `materialize`'s matching drop for the
    // memory-model rationale.
    drop(uwl_guards);
    drop(drain_guards);

    // Phase 6.5: first-write recovery markers (the drain owns later ones).
    match repo.tx_gate().await {
        Ok(gate) => {
            if let Err(e) = persist_first_markers(repo, gate.as_ref(), commit_version).await {
                log::warn!(
                    "commit_tx (async) Phase 6.5 (recovery markers) failed for tx {tx_id} \
                     commit_version {commit_version}: {e}; deferring to recovery"
                );
                ok = false;
            }
        }
        Err(e) => {
            log::warn!(
                "commit_tx (async) Phase 6.5 (recovery markers) could not acquire tx_gate for \
                 tx {tx_id} commit_version {commit_version}: {e}; deferring to recovery"
            );
            ok = false;
        }
    }

    // A5 + Stage I: capture the max interner id across the tx's per-repo
    // delta for the interner checkpoint below. Pre-Stage-I this was a
    // per-table `Vec<(token, max_id)>`; the interner is now per-repo so it
    // collapses to ONE max id (or `None` if the delta was empty).
    let interner_delta_max_id: Option<u64> = tx.interner_deltas.iter().map(|(_, id)| *id).max();

    // A5 + Stage I: background interner checkpoint on interval. One persist
    // covers the whole repo (the manager is Arc-shared across tables).
    if commit_version.is_multiple_of(INTERNER_CHECKPOINT_INTERVAL)
        && interner_delta_max_id.is_some()
    {
        let repo_ck = repo.clone();
        tokio::spawn(async move {
            match repo_ck.repo_interner().await {
                Ok(repo_interner) => {
                    if let Err(e) = repo_interner.persist().await {
                        log::warn!(
                            "A5 interner checkpoint (async) failed for repo {}: {e}",
                            repo_ck.name()
                        );
                    }
                }
                Err(e) => {
                    log::warn!(
                        "A5 interner checkpoint (async): repo_interner resolve for {}: {e}",
                        repo_ck.name()
                    );
                }
            }
        });
    }

    // D2 P1d-2b FIX: Phase 7 (WAL truncation) is NO LONGER done here. Post-
    // cutover the AsyncIndex ack-path writes ONLY the in-memory overlay (via
    // `apply_data_batch` → `apply_committed_visible`) — the value is durable in
    // `history` only after the background `Drainer` replays the inflight WAL
    // entry. Truncating the marker here would remove the WAL entry while the
    // data lives ONLY in the (volatile) overlay → DATA LOSS on crash, and would
    // wedge `durable_watermark` (the drainer could never mark this version
    // durable because its entry is gone). The drainer is the SOLE caller of
    // `wal.commit` now: it writes history → `mark_durable` → A5-gated truncate,
    // exactly as the lockfree path's `post_publish_cleanup` was changed to.
    if !ok {
        log::warn!(
            "commit_tx (async) tx {tx_id} commit_version {commit_version} COMMITTED but \
             materialization DEFERRED — recovery / drainer will reconcile main/info"
        );
    }

    if ok {
        MaterializationState::Complete
    } else {
        MaterializationState::Deferred
    }
}

/// cancel-safe: NO, and it does NOT need to be — by the time this runs the
/// tx is fully COMMITTED *and* materialized (Phases 5a/5c published the
/// data + index under `commit_lock`, Phase 7 removed the WAL marker). This
/// promotes the tx's staged HNSW vectors (`tx.staged_vectors`) into the
/// live graph OUTSIDE the commit critical section (III.5).
///
/// Why this runs after the lock is dropped:
///   The HNSW graph is a DERIVED read-accelerator, not a source of truth.
///   The vectors themselves are already durable in `main` (Phase 5a + the
///   Phase 4 WAL entry) AND their durable delta chunk was appended
///   PRE-publish by `apply_vector_delta_phase` (#426, VR-4 variant A); the
///   graph is re-derived from snapshot + delta by
///   `VectorBackend::restore_on_open` (`index2/vector/vector_backend.rs`)
///   on open. So the promote determines no visibility a committer must
///   serialise on, and — for bulk vector commits — its unbounded work (the
///   brute-force adapter's bounded-actor `submit().await`, the HNSW
///   adapter's per-vector `spawn_blocking`) must not run under
///   `commit_lock`, where it would stall every other committer (audit MED).
///
/// Why a failure here is NOT `MaterializationState::Deferred`:
///   The Deferred contract is "a visibility-bearing projection didn't land
///   inline, so the inflight WAL marker is the recovery guarantor." But
///   HNSW is NOT replayed from the WAL — vectors are not serialised as
///   `IndexPut`; they are derived. Phase 7 has ALREADY removed the marker
///   (data + index committed and materialized under the lock), so there is
///   no marker to lean on and nothing for recovery to replay for the
///   graph. A failed post-lock GRAPH promote simply means the in-memory
///   graph lags the data — but the DURABLE delta chunk was already
///   appended PRE-publish by `apply_vector_delta_phase` (#426, VR-4 variant
///   A), so `restore_on_open::replay_delta` applies it on the next open.
///   We therefore log a warning and leave `materialization` untouched
///   (`Complete`). The delta chunk is the durable bridge; the graph is
///   re-derived from snapshot + delta on open.
pub(crate) async fn promote_vectors(tx: &TxContext, repo: &RepoCore, commit_version: u64) {
    let tx_id = tx.tx_id.0;

    // We iterate exactly the tables the tx staged vectors into
    // (`tx.staged_vectors`), keyed by table token. `apply_staged_vectors`
    // is a no-op for every backend except `VectorBackend`. Phase 5a only
    // drained `tx.write_set`, so `tx.staged_vectors` is intact here.
    //
    // P2 perf fix (audit 4.26): borrow the embedding payloads straight out
    // of `tx.staged_vectors` instead of deep-cloning them a second time
    // (they were already cloned once in `apply_vector_delta_phase` — see
    // its own matching fix). `tx` is a plain shared reference here and
    // `staged_vectors` is never mutated by this function, so there is no
    // borrow-checker conflict to work around, unlike the delta-phase side.
    //
    // P0 index promote order (round-2 finding 2): the promotion pass must
    // follow the SAME global total order (ascending table token) that
    // `apply_vector_delta_phase` used for its reservations. The insert
    // tokens and the delete-only tokens are therefore merged into ONE
    // sorted Vec — running all inserts before all delete-onlys (or vice
    // versa) would let a tx promote table Y (insert) while still holding an
    // earlier RESERVATION on table X (delete-only) that another tx
    // processes before Y, breaking the identical-order premise of the
    // induction in `apply_vector_graph_batch`.
    let mut vector_tokens: Vec<u64> = tx
        .staged_vectors
        .iter()
        .filter(|(_, v)| !v.is_empty())
        .map(|(t, _)| *t)
        .collect();
    for (t, dels) in tx.staged_vector_deletes.iter() {
        if !dels.is_empty() && !tx.staged_vectors.contains_key(t) {
            vector_tokens.push(*t);
        }
    }
    vector_tokens.sort_unstable();
    vector_tokens.dedup();
    for token in vector_tokens {
        // gap#1: gather this table's staged vector deletes so they ride
        // the SAME commit-ack promote pass as the inserts. A replace
        // (delete old + insert new on the same rid) lands BOTH here: the
        // old rid in `deleted` and the new embedding in `vecs`. Order is
        // apply-deletes-then-inserts inside `apply_vector_graph_batch`,
        // which is the inverse-direction-safe order for HNSW (a tombstone
        // followed by an upsert on the same rid leaves the NEW vector
        // live — `upsert` re-inserts the node; `delete` first is a no-op
        // on a not-yet-inserted node, so either order converges, but
        // delete-then-insert matches the replace intent literally). The
        // durable delta chunk (with BOTH ops) was already appended
        // PRE-publish by `apply_vector_delta_phase`.
        let deleted: Vec<shamir_types::types::record_id::RecordId> = tx
            .staged_vector_deletes_for(token)
            .map(|s| s.to_vec())
            .unwrap_or_default();
        let vecs = tx.staged_vectors_for(token).unwrap_or(&[]);
        // P0 index promote order: take the tickets BEFORE promoting — they
        // must drop (releasing the turn) on every outcome, including a
        // failed or cancelled promote. A failed promote never acks below.
        let tickets = tx
            .vector_promote_tickets
            .remove_sync(&token)
            .map(|(_, t)| t)
            .unwrap_or_default();
        let res = retry_materialize(MATERIALIZE_ATTEMPTS, || {
            apply_vector_graph_batch(repo, token, vecs, &deleted, tx_id, commit_version, &tickets)
        })
        .await;
        if res.is_ok() {
            // P0 delta-prune: the chunk's mutations are in the live graph;
            // acknowledge them so the backend's applied prefix advances and
            // the next snapshot may prune the chunk. A failed promote never
            // reaches this: its chunk stays replayable (never pruned).
            if let Some((_, acks)) = tx.vector_delta_acks.remove_sync(&token) {
                for ack in acks {
                    ack();
                }
            }
        } else {
            // NOT Deferred: data + index already committed and materialized
            // under the lock; the WAL marker is gone (Phase 7). The DURABLE
            // delta chunk was appended PRE-publish by
            // `apply_vector_delta_phase`, so `restore_on_open::replay_delta`
            // re-materializes the vectors over the base snapshot on the next
            // open. The live in-RAM graph lags until then — derived, not
            // WAL-replayed.
            log::warn!(
                "commit_tx Phase 5d (hnsw graph promote, post-lock) failed for tx {tx_id} \
                 commit_version {commit_version} table {token}; the live graph \
                 lags until restore_on_open replays the pre-publish durable delta \
                 (tx stays COMMITTED + materialized — NOT deferred)"
            );
        }
    }
}

/// AsyncIndex writes its postings after the version is published, so after the
/// drain may have truncated its frame: their undo record is written before.
pub(crate) async fn record_index_undo_ahead(
    tx: &mut TxContext,
    repo: &RepoCore,
    commit_version: u64,
) {
    if !repo.has_persistent_wal() || tx.index_write_set.is_empty() {
        return;
    }
    let tx_id = tx.tx_id.0;
    let mut by_token: TFxMap<u64, Vec<IndexWriteOp>> = TFxMap::default();
    for (token, op) in &tx.index_write_set {
        by_token.entry(*token).or_default().push(op.clone());
    }
    for (token, ops) in by_token {
        if let Err(e) = record_table_undo(repo, token, &ops, tx_id, commit_version).await {
            // The postings are applied all the same, under the locks still
            // held: a missing one would let another commit take its value.
            log::warn!(
                "commit_tx (async) no undo record and no WAL fsync for commit_version \
                 {commit_version} table {token}: {e}"
            );
            tx.async_prefix_failed = true;
        }
    }
}

async fn record_table_undo(
    repo: &RepoCore,
    token: u64,
    ops: &[IndexWriteOp],
    tx_id: u64,
    commit_version: u64,
) -> Result<(), DbError> {
    let Some(tbl) = repo.table_by_token(token).await? else {
        return Ok(());
    };
    let record = index_undo_or_synced(repo, &tbl, token, ops, tx_id, commit_version).await?;
    if let Some(record) = record {
        if let Err(e) = tbl.info_store().transact(vec![record]).await {
            log::warn!("index undo record of commit_version {commit_version} not written: {e}");
            repo.sync_wal().await?;
        }
    }
    Ok(())
}

/// The undo record of one table's postings. When it cannot be had the WAL is
/// synced instead: the postings of a durable commit need none. An error means
/// that the sync failed.
async fn index_undo_or_synced(
    repo: &RepoCore,
    tbl: &TableManager,
    token: u64,
    ops: &[IndexWriteOp],
    _tx_id: u64,
    commit_version: u64,
) -> Result<Option<KvOp>, DbError> {
    if !repo.has_persistent_wal() {
        return Ok(None);
    }
    match index_undo(repo, tbl, token, ops, _tx_id, commit_version).await {
        Ok(record) => Ok(record),
        Err(e) => {
            log::warn!(
                "index undo record of commit_version {commit_version} table {token} failed: \
                 {e}; syncing the WAL instead"
            );
            repo.sync_wal().await?;
            Ok(None)
        }
    }
}

async fn index_undo(
    repo: &RepoCore,
    tbl: &TableManager,
    token: u64,
    ops: &[IndexWriteOp],
    _tx_id: u64,
    commit_version: u64,
) -> Result<Option<KvOp>, DbError> {
    #[cfg(any(test, feature = "test-util"))]
    if _tx_id != 0 && FAIL_INDEX_UNDO_TX_ID.load(std::sync::atomic::Ordering::SeqCst) == _tx_id {
        return Err(DbError::Internal("injected undo record failure".into()));
    }
    repo.note_index_undo(commit_version, token, tbl.name(), tbl.info_store())
        .await?;
    index_undo_op(tbl.info_store(), commit_version, ops).await
}

/// Apply one table's staged index ops (Phase 5c).
///
/// F-53b Step 2 (#878) / F-67 (#893) / F-74 (#901): advance the PER-INDEX
/// mutation high-water (`last_mutation_version(name_interned)`) to
/// `commit_version`, for exactly the sorted index(es) `ops` actually touched
/// (`SortedIndexManager::bump_touched_indexes` decodes `name_interned` from
/// each op's physical key) — BEFORE the postings themselves are applied to
/// `info_store`. This is the LOAD-BEARING wire point for the tx path: the
/// AsOf cursor seek gate compares this against a cursor's pinned version, for
/// the SAME index the cursor's seek is planned against.
///
/// F-74 (#901): bump-BEFORE-apply mirrors the non-tx direct path
/// (`SortedIndexManager::on_record_created`/`on_record_updated`/
/// `on_record_deleted`, `sorted_index_manager.rs`) and closes a real TOCTOU
/// window the previous apply-then-bump order left open: a concurrent AsOf
/// read's entry gate + post-scan re-check (`read_asof_seek.rs`) both compare
/// `last_mutation_version(index_name) <= pinned` directly against this
/// counter, with NO `.await` between a scan and its own post-check on that
/// same tokio task — but tokio is a multi-threaded work-stealing runtime by
/// default here, so a genuinely concurrent reader on ANOTHER OS thread can
/// run its own gate-check → scan → post-check sequence anywhere inside the
/// window between these two calls. Under apply-then-bump, that reader could
/// observe postings already mutated by this commit while the counter still
/// read as unbumped, pass both its entry gate and its post-check, and return
/// a silently short/wrong AsOf page. Under bump-then-apply that window
/// cannot produce a wrong answer: if the bump is visible to a concurrent
/// reader at all, so is the fact that this index changed, and its gate (entry
/// or post-scan) declines the fast path in favour of the always-correct full
/// scan. The only possible failure mode left is the SAFE one: the bump lands
/// first and the apply has not yet landed, in which case a concurrent reader
/// unnecessarily falls back to a full scan for a mutation that has not
/// actually taken effect yet — conservative, never wrong.
///
/// `ops` is the flat per-table `Vec<IndexWriteOp>` assembled by
/// `materialize.rs`/this module's caller from `tx.index_write_set` — a
/// `Vec<(table_token, IndexWriteOp)>` grouped only by table, never by
/// index, and shared across every index family (hash/sorted/FTS/functional).
/// `bump_touched_indexes` skips any op whose key does not decode as a
/// sorted-index physical key (`SORTED_TAG`-prefixed) — those belong to a
/// different index family and are harmless to skip here. Note this function
/// computes the touched-index set from `ops` BEFORE `ops` is applied — `ops`
/// is a plain `&[IndexWriteOp]` parameter, fully available at function entry,
/// so this reorder needs no re-fetch or re-derivation of `ops` itself, only
/// moving the existing `bump_touched_indexes` call ahead of the existing
/// `apply_index_ops_at_commit` call.
pub(crate) async fn apply_index_batch(
    repo: &RepoCore,
    token: u64,
    ops: &[IndexWriteOp],
    _tx_id: u64,
    commit_version: u64,
    record_undo: bool,
) -> Result<(), DbError> {
    // Test-only failure injection: simulate a persistent Phase 5c storage
    // error for a specific tx so a post-commit-point failure can be
    // exercised in-process (Vector I.3). Armed via `FAIL_PHASE_5C_TX_ID`.
    #[cfg(any(test, feature = "test-util"))]
    if _tx_id != 0 && FAIL_PHASE_5C_TX_ID.load(std::sync::atomic::Ordering::SeqCst) == _tx_id {
        return Err(DbError::Internal(format!(
            "injected Phase 5c failure for tx {_tx_id}"
        )));
    }

    if let Some(tbl) = repo.table_by_token(token).await? {
        let backends = tbl.index2_registry().all_backends().await;

        // F-74 (#901) FIX: bump the per-index mutation high-water for
        // exactly the sorted index(es) `ops` touched BEFORE the postings
        // land, mirroring the non-tx direct path's order. See the
        // function doc for the full TOCTOU-closing rationale. An `ops`
        // batch with no sorted-index entries (or ops touching only OTHER
        // index families) bumps nothing here — a decode miss on a key
        // that actually IS a sorted-index posting is a real correctness
        // risk (it leaves that index's gate open on postings that are
        // about to change), not a harmless degrade-to-full-scan; see
        // `bump_touched_indexes`'s own doc.
        tbl.sorted_indexes()
            .bump_touched_indexes(ops, commit_version);

        // F-74 (#901) test-only pause seam: park strictly between the
        // bump above and the posting apply below — proves that with the
        // FIXED order, a concurrent AsOf read cannot observe an
        // unbumped-but-applied state (there IS no such state: the bump
        // already happened before any posting can change).
        fire_index_batch_bump_apply_test_hook().await;

        // These postings reach the store before the commit's WAL frame is on
        // disk: record how to take them back (see `repo::index_undo`).
        let undo = if record_undo {
            index_undo_or_synced(repo, &tbl, token, ops, _tx_id, commit_version).await?
        } else {
            None
        };
        crate::index2::write_ops::apply_index_ops_at_commit_with(
            ops,
            tbl.info_store(),
            &backends,
            undo,
        )
        .await
        .map_err(DbError::from)?;
        // Invalidate the base_index IndexManager's posting cache for every
        // SetPosting / RemovePosting that was just durably applied, so
        // the next lookup_by_index re-fetches from the store instead of
        // returning a stale cached result.
        tbl.index_manager_ref()
            .invalidate_posting_cache_for_ops(ops);
        // The postings are applied and visible: tell the drainer not to replay
        // this entry's index ops for the table (see `Drainer::index_applied`).
        repo.drainer().mark_index_applied(commit_version, token);
    }
    Ok(())
}

/// R2a follow-up 3: repository-scoped, one-shot gate that detaches the
/// marker save into a non-abortable task inside `persist_markers` (see
/// `orphan_marker_park_save`). Process-global (per-test process
/// isolation).
#[cfg(any(test, feature = "test-util"))]
pub struct OrphanMarkerSaveHook {
    pub repo_name: String,
    pub armed: std::sync::atomic::AtomicBool,
    /// Bounded one-shot: the save task notifies the test it reached the
    /// park (read/compare done, save not started).
    pub reached: std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    /// Bounded one-shot: the test releases the save task.
    pub release: std::sync::Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
}

#[cfg(any(test, feature = "test-util"))]
pub static TEST_ORPHAN_MARKER_PARK: std::sync::OnceLock<std::sync::Arc<OrphanMarkerSaveHook>> =
    std::sync::OnceLock::new();

/// R2a follow-up 3: run the real marker save through the armed park gate.
/// The save is dispatched as a spawned, non-abortable task owning a clone
/// of `info_store` + `candidate` — the production Fjall `set` blocking
/// task likewise outlives a dropped join handle. The task notifies
/// `reached` (one-shot), waits for `release`, then calls the real
/// `save_last_committed` (`save_u64` → `Store::set`). The join is awaited
/// UNDER the `marker_write_mutex` the caller already holds, so a
/// suspension suspends the WHOLE marker write and any concurrent writer's
/// `try_lock` fails loudly. Replaces the direct save; returns `true` when
/// it ran.
#[cfg(any(test, feature = "test-util"))]
async fn orphan_marker_park_save(
    repo: &RepoCore,
    info_store: &Arc<dyn Store>,
    candidate: u64,
) -> Result<bool, DbError> {
    let park = match TEST_ORPHAN_MARKER_PARK.get() {
        Some(p) if p.repo_name == repo.name() => p,
        _ => return Ok(false),
    };
    if !park.armed.swap(false, std::sync::atomic::Ordering::AcqRel) {
        return Ok(false);
    }
    let (reached_tx, release_rx) = {
        let mut reached = park.reached.lock().expect("reached mutex");
        let mut release = park.release.lock().expect("release mutex");
        (
            reached.take().expect("reached taken twice"),
            release.take().expect("release taken twice"),
        )
    };
    let info_store = Arc::clone(info_store);
    let save_task = tokio::spawn(async move {
        let _ = reached_tx.send(()); // one-shot; gone receiver = not watched
        let _ = release_rx.await; // a dropped sender counts as released
        save_last_committed(&info_store, candidate).await
    });
    let saved = save_task
        .await
        .map_err(|e| DbError::Storage(format!("marker save panicked: {e}")))?;
    saved.map(|()| true)
}

/// Persist the `last_committed_version` + `next_tx_id` recovery markers with
/// the visible maximum, never a single tx's version (audit §1.7).
///
/// The commit path calls this once per process (see
/// `persist_first_markers`); afterwards the drain pass owns the markers.
pub async fn persist_markers(
    repo: &RepoCore,
    gate: &shamir_tx::RepoTxGate,
    _commit_version: u64,
) -> Result<(), DbError> {
    persist_markers_at(repo, gate, gate.last_committed()).await
}

/// Commit-path marker write: only while this process has not written one.
/// Readers that ask "has this repository ever committed" (follower admission,
/// seed destination check) need a marker before the first reply; every later
/// value is covered by the inflight WAL until the drain pass records it.
pub(in crate::tx) async fn persist_first_markers(
    repo: &RepoCore,
    gate: &shamir_tx::RepoTxGate,
    commit_version: u64,
) -> Result<(), DbError> {
    if repo.drainer().marker_floor() == 0 {
        persist_markers(repo, gate, commit_version).await?;
    }
    Ok(())
}

/// Write the markers at `candidate` or keep a higher stored value.
///
/// `marker_write_mutex` serializes the read-current/write-if-greater sequence
/// with the other marker writers, so the stored value never regresses.
///
/// R2a follow-up 3 (test seam): when `TEST_ORPHAN_MARKER_PARK` is armed
/// for this repository, the marker save is dispatched as a non-abortable
/// task outliving a dropped future (`orphan_marker_park_save`); otherwise
/// the direct save runs.
pub(in crate::tx) async fn persist_markers_at(
    repo: &RepoCore,
    gate: &shamir_tx::RepoTxGate,
    candidate: u64,
) -> Result<(), DbError> {
    let info_store = repo.tx_info_store().await?;
    {
        let _guard = repo.marker_write_mutex().lock().await;
        let current = load_last_committed(&info_store).await?;
        let should_write = match current {
            Some(c) => candidate > c,
            None => true,
        };
        if should_write {
            // R2a follow-up 3: one-shot park before the store write (see
            // `orphan_marker_park_save`); the hook path replaces the direct
            // save — never write twice. Both paths run under the mutex
            // guard above, keeping the on-disk marker monotonic (§1.7).
            #[cfg(any(test, feature = "test-util"))]
            if orphan_marker_park_save(repo, &info_store, candidate).await? {
                // The hook path replaced the direct save — never write
                // twice.
            } else {
                save_last_committed(&info_store, candidate).await?;
            }
            #[cfg(not(any(test, feature = "test-util")))]
            save_last_committed(&info_store, candidate).await?;
        }
        // Share the reservation lock with WAL-less follower allocation. Do
        // not regress transaction-id evidence with a delayed commit tail.
        let next_tx_id = load_next_tx_id_snapshot(&info_store)
            .await?
            .unwrap_or(1)
            .max(gate.peek_next_tx_id());
        save_next_tx_id_snapshot(&info_store, next_tx_id).await?;
    }
    repo.drainer().note_marker_written(candidate);
    Ok(())
}

/// cancel-safe: yes — sequential bounded retry; each attempt fully
/// `.await`s before the next, so cancellation drops the in-flight attempt
/// with no straddled borrow. Re-runs `op` up to `attempts` times, taking
/// the first `Ok`. Returns the last `Err` if all attempts fail. Safe to
/// retry only because every materialization sub-phase is idempotent at
/// the data layer (last-write-wins).
pub(crate) async fn retry_materialize<F, Fut, T>(attempts: u32, mut op: F) -> Result<T, DbError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, DbError>>,
{
    let mut last_err: Option<DbError> = None;
    for _ in 0..attempts.max(1) {
        match op().await {
            Ok(v) => return Ok(v),
            Err(e) => last_err = Some(e),
        }
    }
    Err(last_err.unwrap_or_else(|| DbError::Internal("retry_materialize: no attempt run".into())))
}
