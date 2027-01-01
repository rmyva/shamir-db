use shamir_collections::TFxMap;
use shamir_tx::{CancelHandle, TxContext, WaitState};
use std::sync::Arc;

use super::changed_rows::ChangedRows;
use super::interner;
use super::row_locks::{
    await_replayed_rows, lock_staged_rows, refuse_changed_rows, unreplayed_commit_of_staged_rows,
};
use super::unique_revalidation::revalidate_unique_under_uwl_guards;
use crate::tx::commit::core::RepoCore;
use crate::tx::commit::TxError;
use crate::tx::pre_commit::base_index::rederive_base_index_ops_post_stage;
use crate::tx::pre_commit::claims::{fire_post_prelock_pre_materialize_test_hook, PreLockResult};
use crate::tx::pre_commit::index2::rederive_index2_ops_post_stage;
use crate::tx::pre_commit::stale_value::rederive_stale_value_ops_post_stage;
use shamir_types::core::own_frame::on_heap;

/// Pre-lock phase of the commit pipeline: runs OUTSIDE `commit_lock`,
/// concurrent with other committers.
///
/// Performs:
/// - Phase 1: PARTIAL interner overlay merge (already-present names only —
///   no new name enters base; #2196 leak fix) + remap of those ids in the
///   staged bytes. See `interner`.
/// - Phase 2.5: acquire per-table `unique_write_lock` guards in sorted
///   token order, for every table with a unique guard OR (#538 Part A) an
///   in-flight `create_index_v2` barrier (`needs_write_barrier()`). These
///   serialise against non-tx unique/barriered writers and against other
///   committers touching the same table.
/// - Phase 2.55: second partial merge for names that entered base between
///   Phase 1 and the Phase 2.5 guards (concurrent DDL interning).
/// - Phase 2.6: authoritative unique re-validation under the uwl_guards.
///   Decisive because the uwl_guard excludes both non-tx writers and other
///   committers for the same table (they block on the same guard). The guard
///   is held continuously through Phase 5c (inside `materialize`), so no
///   writer can interleave between this check and the posting write. See
///   [`unique_revalidation`](super::unique_revalidation).
/// - Phase 2.6b: FULL overlay merge — new names enter base only here, AFTER
///   the unique re-validation, so a `UniqueViolation` abort (the #2196
///   implicit on-conflict retry loser) adds NOTHING to the shared repo
///   interner — plus remap of the remaining overlay ids and WAL delta
///   coverage (`interner_deltas`) ahead of every consumer (Phase 2.7's
///   index2 rederive, Phase 4's WAL serialization, Phase 5a/5c).
///
/// Lock ordering / ABBA-freedom (§B9, updated for Stage B):
///   - uwl_guards are acquired BEFORE `commit_lock`. A non-tx writer holds
///     at most ONE uwl and NEVER waits on `commit_lock`. Two committers
///     touching overlapping unique tables serialize on the uwl_guards (sorted
///     token order — no ABBA between committers). The `commit_lock` is then
///     acquired by whichever committer holds its uwl_guards; since
///     `commit_lock` is a single global mutex, no ordering cycle is possible:
///     all committers acquire uwl_guards first, then `commit_lock`.
///     Therefore no ABBA cycle is possible.
///
/// cancel-safe: YES for Phase 1 (CAS-based, no durable mutation). Phase 2.5
/// acquires tokio mutexes (cancel-safe per docs — drop releases the wait).
/// Phase 2.6 reads info_store (cancel-safe — read-only).
pub(in crate::tx) async fn pre_commit_prelock(
    tx: &mut TxContext,
    repo: &RepoCore,
    cancel: Option<&CancelHandle>,
) -> Result<PreLockResult, TxError> {
    // Reject sidecars before interner merging, lock acquisition or any other
    // pre-commit work: each vector delta must be backed by its own row write.
    validate_staged_vector_rows(tx)?;

    // F-68 (#895) cluster D diagnostic instrumentation, task #124 — entry
    // timestamp. F-70 (#897, P0) confirmed and fixed a genuine lock-order
    // inversion between this fn's shape (drain-guard-then-lock, see the
    // Phase 2.5 loop below — UNCHANGED by F-70) and every DDL path, which
    // used to be lock-then-drain (e.g. `create_index_v2` in
    // `table_manager_index_mgmt.rs`) and is now drain-then-lock via
    // `TableManager::begin_write_barrier` — see `writer_drain_barrier`'s
    // "F-70 — THE canonical lock-order hierarchy" doc section for the full
    // derivation and correctness argument. This logging is kept as a
    // regression tripwire: if a hang ever reproduces again, this pairs with
    // the "pre_commit_prelock: exit" log below (or its absence) to show
    // whether the stall is INSIDE this fn.
    let tx_id_for_log = tx.tx_id.0;
    let prelock_started = std::time::Instant::now();
    log::debug!("pre_commit_prelock: enter tx_id={tx_id_for_log}");
    // Phase 1: interner overlay merge → id remap (+ A8 referenced-id WAL
    // coverage pass over the staged bytes). Moved verbatim (with its full
    // rationale comments) into `interner.rs`.
    //
    // Stage I: the interner is per-REPO (one id-namespace shared across
    // every table), so we merge the tx overlay ONCE into the repo interner
    // and obtain ONE remap. The remap is then applied to every touched
    // table's staging bytes — overlay ids are tx-scoped, and the repo
    // interner is the single base they all resolve against, so the same
    // `{overlay_id → base_id}` mapping is correct for every table.
    interner::merge_overlay_partial_phase1(tx, repo).await?;

    // Phase 2.5 and 2.52. Not beside a commit of a staged row that broke off:
    // the drain applies it later, with the index entries of its value, and this
    // commit would not have removed them. The drain needs what is locked here,
    // so the locks go back before the wait.
    let PreLockResult {
        uwl_guards,
        drain_guards,
    } = loop {
        let locks = lock_tables_and_rows(tx, repo, cancel).await?;
        if unreplayed_commit_of_staged_rows(tx, repo).is_none() {
            break locks;
        }
        drop(locks);
        // Rare, so not in the state of every commit.
        on_heap(|| await_replayed_rows(tx, repo, cancel)).await?;
    };
    refuse_changed_rows(tx, repo).await?;

    // Phase 2.55 (#2196 leak fix): SECOND partial overlay merge, now that
    // Phase 2.5 holds every touched table's `unique_write_lock` / writer-
    // drain guard. Moved verbatim into `interner.rs`.
    interner::merge_overlay_partial_phase2_55(tx, repo).await?;

    // M5: validate before materialization, after acquiring any writer barrier.
    // A missing token must reject rather than skip; pointer identity rejects a
    // stale staging store even when DROP + CREATE reused the same name/token.
    validate_staging_table_identities(tx, repo).await?;

    // P0-2 (#958): base_index (regular + unique) ops-plan re-derivation for
    // the `IndexManager` family. A tx that staged before a base_index index
    // was created would otherwise commit with zero ops for it (permanently
    // missing posting for regular; for unique, additionally unconstrained
    // duplicate). For unique defs specifically, the rederive records fresh
    // `UniqueGuard`s (via `tx.record_unique_guard`) so Phase 2.6's
    // commit-time re-validation — which runs immediately AFTER this step —
    // covers constraints that did not exist at stage time. Also handles 2c:
    // retracts staged ops for base_index indexes dropped between stage and
    // commit.
    //
    // #987 (P0 ordering fix): this call MUST run AFTER Phase 2.5's lock
    // acquisition and BEFORE Phase 2.6's `for g in &tx.unique_guards` loop.
    // `tx.unique_guards` is consumed ONLY by that loop — recording guards
    // after it iterates is a dead write, which was the exact #987 bug (a tx
    // staging a duplicate of a pre-existing committed row before CREATE
    // UNIQUE INDEX silently committed, and its SetPosting overwrote the
    // owner's posting at the same deterministic key — index corruption).
    // A table that gains its first unique index mid-tx is still locked here:
    // Phase 2.5's `needs_write_barrier()` scan over `tx.write_set` sees
    // `UNIQUE_INDEX_EXISTS` set the moment `CREATE UNIQUE INDEX` registers
    // the def, so that table's `unique_write_lock` IS acquired even though
    // `tx.unique_guards` (built from stage-time guards only) did not yet
    // know about the constraint. Moving this call earlier keeps that lock
    // held across both the guard recording and Phase 2.6's re-validation,
    // preserving the check-then-act atomicity against non-tx unique writers.
    //
    // The index2 rederive (`rederive_index2_ops_post_stage`, run later
    // below) is independent — separate generation counters, separate op
    // families — and is left in its original position.
    rederive_base_index_ops_post_stage(tx, repo).await?;

    // #1100: Re-derive posting ops for records whose value changed concurrently.
    // This closes the gap where DELETE/UPDATE planned from a stale snapshot
    // never removes the record's CURRENT posting.
    log::debug!(
        "rederive_stale_value_ops_post_stage: starting, base_index_stage_gens.len()={}",
        tx.base_index_stage_gens.len()
    );
    let changed = ChangedRows::since_snapshot(tx, repo).await?;
    rederive_stale_value_ops_post_stage(tx, repo, &changed).await?;

    // Phase 2.6: authoritative unique re-validation under per-table
    // unique_write_lock (held since Phase 2.5). The full rationale
    // (#1039/#1074/#1096/#1097/#1100/#1101) and implementation live in
    // `unique_revalidation.rs`.
    revalidate_unique_under_uwl_guards(tx, repo).await?;

    // Phase 2.6b (#2196 leak fix): FULL overlay merge — moved here from
    // Phase 1. Moved verbatim into `interner.rs`.
    interner::commit_overlay_full_phase2_6b(tx, repo).await?;

    // F-50 (#869, spike) — Phase 2.7: re-derive index2 posting ops for any
    // backend registered AFTER this tx's stage-time `all_backends()` snapshot.
    //
    // This closes #538 Part B's "guaranteed miss": a tx that staged before a
    // new index2 backend existed (via `create_index_v2`) and commits after it
    // was registered would otherwise carry zero ops for it in
    // `tx.index_write_set` (planned stale, at stage time), so Phase 5c would
    // have nothing to write — the row is permanently absent from the new
    // index. Part A's commit-time lock serialization (Phase 2.5 above) only
    // fixed the commit's TIMING; it cannot retroactively add ops to an
    // already-built plan.
    //
    // Placement is load-bearing for crash safety:
    //   - AFTER Phase 2.5's per-table `unique_write_lock` acquisition, so any
    //     in-flight `create_index_v2` (which holds that lock across its full
    //     backfill→register sequence) has finished registering by the time we
    //     re-derive — the live `backends_newer_than(stage_gen)` snapshot we
    //     take here includes it.
    //   - BEFORE Phase 4's WAL `begin_grouped` (which runs later, inside
    //     `pre_commit_locked_validate`): `wal_ops_from_tx` serializes
    //     `tx.index_write_set` directly into the WAL entry, so the re-derived
    //     ops MUST be appended before that serialization or recovery would
    //     replay the STALE stage-time plan (silently re-opening the exact miss
    //     this step closes). Re-deriving AFTER the WAL write is forbidden.
    //   - OUTSIDE `commit_lock` (this whole fn runs pre-lock): the work is
    //     per-table, async, and has no commit-window dependency, so holding
    //     the global commit_lock for it would be needless contention.
    //
    // The generation gate makes this zero-cost on the common path: a tx that
    // captured `index2_stage_gens` (populated only by index2-bearing-table
    // staging) and sees an unchanged generation skips the per-record
    // re-derivation entirely. See `rederive_index2_ops_post_stage` for the
    // old-value resolution (insert-vs-update-vs-delete) mechanism.
    rederive_index2_ops_post_stage(tx, repo, &changed).await?;

    // F-48b test seam: parks strictly AFTER Phase 2.5's flag-check loop
    // (every table's `needs_write_barrier()` has been read and the writer
    // has committed to the fast or slow path per table) and BEFORE the
    // function returns into the commit pipeline's later phases — in
    // particular before Phase 5c's materialize write (the actual data
    // store mutation). No-op in every non-test build.
    fire_post_prelock_pre_materialize_test_hook().await;

    // F-68 (#895) cluster D / task #124 — exit timestamp, paired with the
    // "enter" log above. If a run hangs, the LAST "enter" without a
    // matching "exit" for the same tx_id pinpoints that the stall is
    // somewhere inside this function (most likely the per-table
    // unique_write_lock loop just above — see task #897).
    log::debug!(
        "pre_commit_prelock: exit tx_id={tx_id_for_log} elapsed={:?} \
         uwl_guards={} drain_guards={}",
        prelock_started.elapsed(),
        uwl_guards.len(),
        drain_guards.len()
    );
    Ok(PreLockResult {
        uwl_guards,
        drain_guards,
    })
}

/// The locks of a commit: the tables it holds whole, the writer-drain guards of
/// the others, then its rows.
async fn lock_tables_and_rows(
    tx: &TxContext,
    repo: &RepoCore,
    cancel: Option<&CancelHandle>,
) -> Result<PreLockResult, TxError> {
    let tx_id_for_log = tx.tx_id.0;
    // Phase 2.5 (HIGH-A, extended by #538 Part A): acquire each barriered
    // table's `unique_write_lock` and HOLD it across Phase 2.6 → 5c.
    //
    // The problem this closes: non-tx `insert` / `set` / `delete` take a
    // DIFFERENT mutex — the per-table `unique_write_lock` — and never touch
    // `commit_lock`. So without this step a non-tx unique write could claim
    // or overwrite the same unique posting in the window between this tx's
    // Phase 2.6 re-check and its Phase 5c posting write, producing a
    // duplicate unique value + corrupted index. Acquiring the same per-table
    // lock the non-tx path uses makes the tx's "check unique key free →
    // write posting" atomic against every non-tx unique writer to that table.
    //
    // Two concurrent committers touching the same unique-constrained table
    // serialize on the same uwl_guard (sorted token order prevents ABBA).
    // The loser waits here until the winner's Phase 5c completes and drops
    // the guard — at that point the loser's Phase 2.6 re-check sees the
    // winner's posting and correctly detects the conflict.
    //
    // #538 Part A: the token set was originally built ONLY from
    // `tx.unique_guards` (tables with a base_index UNIQUE index) — an
    // index2-only table (fts/functional/vector, no base_index unique index)
    // contributed nothing, so this tx's Phase 5a/5c could freely interleave
    // with a concurrent `create_index_v2`'s backfill on that table (the same
    // lost-write window #534 closed for the non-tx path, left open here).
    // Fixed by additionally scanning every table this tx actually staged a
    // write to (`tx.write_set` keys) and including its token whenever
    // `TableManager::needs_write_barrier()` is `true` — which is exactly the
    // predicate the non-tx writer methods gate on, so a table with an
    // in-flight `create_index_v2` (index2_create_barrier up) now serializes
    // its tx-commit materialization against that create too, via the SAME
    // `unique_write_lock` `create_index_v2` holds for its full backfill
    // duration. This does NOT close #538's Part B: the index2 ops-PLAN
    // (`tx.index_write_set`) was already captured at STAGE time against an
    // `all_backends()` snapshot, well before this prelock runs — see
    // `TableManager::backfill_index2_backend`'s doc comment for the full
    // accounting.
    //
    // Sidecar mutations are real table touches too: postings, counter deltas,
    // staged vectors, and staged vector deletes are materialized independently
    // of `write_set`. Include their tokens so freeze/drain gates cover even
    // sidecar-only transactions (including future producers that violate the
    // usual staging invariant).
    //
    // `table_by_token_if_live` (NOT `table_by_token`) resolves the table
    // WITHOUT forcing lazy instantiation: a table that was `add_table`d but
    // never actually accessed via `get_table` stays dormant. This matters —
    // instantiating a `TableManager` as a side effect of merely checking a
    // barrier flag would register it in `per_table_mvcc`, changing
    // `apply_data_batch`'s routing for that table from the direct-store
    // fallback to MVCC-routed, a behavior change this check must not cause.
    // It is also correct: `needs_write_barrier()` can only be `true` on an
    // instance that was actually created (no code path can flip
    // `index2_create_barrier` or register a base_index unique index without
    // first holding a live `TableManager`), so a dormant table is
    // equivalent to "no barrier" for this purpose.
    //
    // We use `lock_owned()` so the guards can be collected into a `Vec`
    // without borrow-lifetime entanglement (each `OwnedMutexGuard` owns its
    // `Arc<Mutex<()>>`). Tables needing neither a unique guard nor the
    // index2-create barrier are untouched — the lock-free fast path is
    // preserved for them.
    //
    // F-48b (#867): the lock-free fast path has the SAME check-then-act race
    // F-48 closed for the non-tx writer methods — `needs_write_barrier()` is
    // read ONCE, and if `false` the tx proceeds through Phase 5c materialize
    // with no further check, so a DDL raising the barrier AFTER this read (and
    // calling `drain_writers()`) sees zero in-flight writers, incorrectly.
    // Fixed by entering the writer-drain set (`enter_writer_drain`) BEFORE
    // reading the flag, for every table returned by `touched_table_tokens`
    // (write_set and all mutation sidecars) — the cross-atomic happens-before
    // edge to the DDL's drain load is carried by the single SeqCst total order
    // over the `active` counter + `flag` (F-56; see `writer_drain_barrier`'s
    // memory-model doc — NOT a flag coherence chain, which Release/Acquire
    // cannot span across two independent atomics). If the flag is `true`
    // (slow path: this table gets a uwl_guard), drop the drain guard BEFORE
    // the lock acquisition — the lock alone provides exclusion, and staying
    // in the drain set while blocking on the lock (held by a DDL that is
    // itself calling `drain_writers()`) would deadlock. If `false`, keep the
    // drain guard alive until Phase 5c materialize lands — the kept-alive
    // guards flow through `PreLockResult` → `PreCommit`/`ValidatedPreCommit`
    // → `materialize`/`materialize_async_tail`, dropped alongside
    // `uwl_guards` after the data/index writes have completed.
    let mut unique_tokens: Vec<u64> = tx.unique_guards.iter().map(|g| g.table_token).collect();
    let mut drain_guards: Vec<crate::table::writer_drain_barrier::WriterDrainGuard> = Vec::new();
    for table_id in touched_table_tokens(tx) {
        if let Some(tbl) = repo.table_by_token_if_live(table_id).await {
            // F-48b/F-56: bump the drain counter BEFORE reading the flag so the
            // cross-atomic SeqCst happens-before edge reaches the DDL's drain
            // load. Mirrors `table_manager_crud.rs`'s writer methods.
            let drain_guard = tbl.enter_writer_drain();
            if tbl.needs_write_barrier() {
                // Slow path: this table will get a `unique_write_lock` guard
                // (added to `unique_tokens` below). Drop the drain guard
                // BEFORE the lock acquisition — see the comment block above
                // for the deadlock rationale. The lock serializes this table;
                // the drain counter must not.
                drop(drain_guard);
                unique_tokens.push(table_id);
            } else {
                // Fast path: keep the drain guard alive until Phase 5c
                // materialize. A DDL that raises the barrier AFTER this read
                // and calls `drain_writers()` genuinely waits for this tx.
                drain_guards.push(drain_guard);
            }
        }
    }
    // Sorted + deduped BEFORE any lock is taken — this is the ABBA-freedom
    // invariant the module doc above documents: two committers touching
    // overlapping barriered tables always acquire the guards in the same
    // token order, so no ordering cycle is possible regardless of which
    // source (unique_guards vs. write_set-barrier) contributed the token.
    unique_tokens.sort_unstable();
    unique_tokens.dedup();
    let mut uwl_guards: Vec<tokio::sync::OwnedMutexGuard<()>> =
        Vec::with_capacity(unique_tokens.len());
    for token in &unique_tokens {
        // Never opens a table: that needs the repository permit, which a DROP
        // holds while it waits for the drain guards taken above. A table not
        // open here was replaced, and the identity check below refuses it.
        if let Some(tbl) = repo.table_by_token_if_live(*token).await {
            // F-68 (#895) cluster D / task #124 — this committer is still
            // holding this table's `drain_guards` (Phase 2.5's fast-path
            // guards, kept alive above for whichever OTHER tables read
            // `needs_write_barrier() == false`) while acquiring THIS table's
            // `unique_write_lock` here. F-70 (#897, P0) confirmed this WAS
            // the other half of a genuine lock-order inversion: every DDL
            // path (`create_index_v2` et al.) used to take the OPPOSITE
            // order (lock, then drain) — if both sides were mid-sequence on
            // overlapping tables, this `.lock_owned()` and the DDL's
            // `drain_writers().await` could each wait on the other forever.
            // Fixed by reordering every DDL path to drain-then-lock
            // (`TableManager::begin_write_barrier`) — this fn's own order is
            // UNCHANGED (it was never the bug; see `writer_drain_barrier`'s
            // "F-70" doc section). Timestamped logging kept as a regression
            // tripwire: a stuck run would show exactly which table_token
            // this committer was blocked on acquiring, and for how long.
            let uwl_wait_started = std::time::Instant::now();
            log::debug!(
                "pre_commit_prelock: tx_id={tx_id_for_log} acquiring unique_write_lock \
                 table_token={token}"
            );
            let lock = tbl.unique_write_lock();
            let guard = if let Some(cancel) = cancel.or_else(|| tx.cancel_handle()) {
                let _park = cancel.park(WaitState::Lock);
                tokio::select! {
                    biased;
                    _ = cancel.wait_cancelled() => return Err(TxError::Cancelled),
                    guard = lock.lock_owned() => guard,
                }
            } else {
                lock.lock_owned().await
            };
            if tbl
                .index_manager_ref()
                .write_barrier_flags()
                .is_set(crate::index::write_barrier_flags::RENAME_FREEZE)
            {
                return Err(TxError::RenameFrozen {
                    table: tbl.name().to_string(),
                });
            }
            let uwl_wait_elapsed = uwl_wait_started.elapsed();
            if uwl_wait_elapsed >= std::time::Duration::from_secs(1) {
                log::warn!(
                    "pre_commit_prelock: tx_id={tx_id_for_log} unique_write_lock \
                     table_token={token} acquisition took {uwl_wait_elapsed:?} \
                     (>= 1s threshold) — possible lock-order contention, see task #897"
                );
            } else {
                log::debug!(
                    "pre_commit_prelock: tx_id={tx_id_for_log} acquired unique_write_lock \
                     table_token={token} in {uwl_wait_elapsed:?}"
                );
            }
            uwl_guards.push(guard);
        }
    }

    // Phase 2.52: the rows of the tables that not all writers lock whole. Held
    // with the table locks until Phase 5c has written the index entries.
    let row_guards = lock_staged_rows(
        tx,
        repo,
        &unique_tokens,
        cancel.or_else(|| tx.cancel_handle()),
    )
    .await?;
    uwl_guards.extend(row_guards);
    Ok(PreLockResult {
        uwl_guards,
        drain_guards,
    })
}

/// One pass through each sidecar entry; membership in `write_set` is an O(1)
/// staged-key probe. Reject before any commit-side mutation or lock acquisition.
fn validate_staged_vector_rows(tx: &TxContext) -> Result<(), TxError> {
    for (&table_token, vectors) in &tx.staged_vectors {
        if vectors.is_empty() {
            continue;
        }
        let Some(staging) = tx.write_set.get(&table_token) else {
            return Err(TxError::Storage(
                shamir_storage::error::DbError::Validation(format!(
                    "staged vector has no staged row (table_token={table_token})"
                )),
            ));
        };
        for (rid, _) in vectors {
            if staging.staged_op(rid.as_bytes()).is_none() {
                return Err(TxError::Storage(
                    shamir_storage::error::DbError::Validation(format!(
                        "staged vector has no staged row (table_token={table_token}, rid={rid:?})"
                    )),
                ));
            }
        }
    }

    for (&table_token, deletes) in &tx.staged_vector_deletes {
        if deletes.is_empty() {
            continue;
        }
        let Some(staging) = tx.write_set.get(&table_token) else {
            return Err(TxError::Storage(
                shamir_storage::error::DbError::Validation(format!(
                    "staged vector delete has no staged row (table_token={table_token})"
                )),
            ));
        };
        for rid in deletes {
            if staging.staged_op(rid.as_bytes()).is_none() {
                return Err(TxError::Storage(shamir_storage::error::DbError::Validation(
                    format!(
                        "staged vector delete has no staged row (table_token={table_token}, rid={rid:?})"
                    ),
                )));
            }
        }
    }
    Ok(())
}

/// Refuses staged writes whose table was dropped, re-created or renamed, and
/// records the incarnation of each table that passes.
async fn validate_staging_table_identities(
    tx: &mut TxContext,
    repo: &RepoCore,
) -> Result<(), TxError> {
    let mut incarnations = TFxMap::default();
    for (token, staging) in &tx.write_set {
        // Named table staging is created through TableManager and records the
        // table name in `table_tokens`; enforce incarnation identity there.
        // Unnamed direct `write_set` staging is the supported low-level commit
        // API and has no catalogue identity to validate. Do not infer one from
        // the token: those commits may target independent raw stores.
        let Some(name) = tx.table_tokens.get(token) else {
            continue;
        };
        // Read before the identity check: passing it then proves this is the
        // staged table's incarnation.
        let incarnation = repo.table_incarnation(name);
        // Lock-free and without write-domain admission: this runs while the commit already
        // holds drain guards. A dormant (not yet instantiated) cell means another incarnation.
        let Some(current) = repo.table_by_token_if_live(*token).await else {
            return Err(TxError::RenameFrozen {
                table: name.clone(),
            });
        };
        let same_incarnation = Arc::ptr_eq(staging.base(), current.data_store());
        if !same_incarnation {
            return Err(TxError::RenameFrozen {
                table: name.clone(),
            });
        }
        if let Some(incarnation) = incarnation {
            incarnations.insert(*token, incarnation);
        }
    }
    tx.table_incarnations = incarnations;
    Ok(())
}

fn touched_table_tokens(tx: &TxContext) -> Vec<u64> {
    let mut tokens: Vec<u64> = tx.write_set.keys().copied().collect();

    let mut previous_index_token = None;
    for (token, _) in &tx.index_write_set {
        if previous_index_token != Some(*token) {
            if !tx.write_set.contains_key(token) {
                tokens.push(*token);
            }
            previous_index_token = Some(*token);
        }
    }

    tokens.extend(
        tx.counter_deltas
            .keys()
            .filter(|token| !tx.write_set.contains_key(*token))
            .copied(),
    );
    tokens.extend(
        tx.staged_vectors
            .keys()
            .filter(|token| !tx.write_set.contains_key(*token))
            .copied(),
    );
    tokens.extend(
        tx.staged_vector_deletes
            .keys()
            .filter(|token| !tx.write_set.contains_key(*token))
            .copied(),
    );

    tokens.sort_unstable();
    tokens.dedup();
    tokens
}
