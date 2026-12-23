//! Interner overlay merge phases of `pre_commit_prelock`, extracted verbatim
//! (bodies and comments) from the original single-file `prelock.rs`:
//! - Phase 1 partial merge (already-present names only — #2196 leak fix) plus
//!   the A8 referenced-id WAL coverage pass.
//! - Phase 2.55 second partial merge (names that entered base between Phase 1
//!   and the Phase 2.5 guards).
//! - Phase 2.6b FULL merge (new names enter base only after the Phase 2.6
//!   unique re-validation has passed).
//! - `apply_overlay_remap_to_staged_bytes`, shared by all three merges.
//!
//! Behavior, ordering, and error semantics are UNCHANGED; only the code moved.

use shamir_collections::TFxMap;
use shamir_storage::error::DbError;
use shamir_tx::TxContext;
use shamir_types::core::interner::InternerKey;
use shamir_types::types::value::InnerValue;

use crate::tx::commit::core::RepoCore;
use crate::tx::commit::TxError;

/// Phase 1: interner overlay merge → id remap.
///
/// Stage I: the interner is per-REPO (one id-namespace shared across
/// every table), so we merge the tx overlay ONCE into the repo interner
/// and obtain ONE remap. The remap is then applied to every touched
/// table's staging bytes — overlay ids are tx-scoped, and the repo
/// interner is the single base they all resolve against, so the same
/// `{overlay_id → base_id}` mapping is correct for every table.
///
/// A8 fix: after the (optional) overlay merge + remap, EVERY committer
/// with staged bytes additionally scans its staged bytes for any
/// `InternerKey` id referenced above `persisted_high_water()` that is
/// not already in `tx.interner_deltas`, and records `(name, id)` for
/// each. This closes the hole where a later committer's records
/// reference an id some OTHER (possibly aborted-before-WAL) tx created
/// in base — without this pass, no surviving WAL delta would mention
/// that id, and a crash before the next checkpoint would leave the
/// later committer's records undecodable. See
/// `docs/dev-artifacts/audits/2026-07-06-concurrency-engine.md` A8.
pub(super) async fn merge_overlay_partial_phase1(
    tx: &mut TxContext,
    repo: &RepoCore,
) -> Result<(), TxError> {
    let has_staged_writes = !tx.write_set.is_empty();
    if !tx.interner_overlay.is_empty() || has_staged_writes {
        let repo_interner = repo.repo_interner().await?;
        let base_interner = repo_interner.get().await?;
        // #2196 leak fix: the FULL overlay merge was moved out of Phase 1 to
        // Phase 2.6b (after the authoritative unique re-validation in
        // `unique_revalidation.rs`). Phase 1 now merges ONLY overlay entries
        // whose name is already in base (`merge_interner_overlay_existing_names`
        // — `get_ind`, never `touch_ind`), so a Phase 2.6 `UniqueViolation`
        // abort — the loser of the implicit on-conflict get-or-create retry —
        // adds NO name to the shared repo interner (previously the full merge
        // ran here and every retry loser durably squatted new interner ids
        // with no WAL delta to account for them).
        //
        // Why merging only already-present names is sufficient BEFORE the
        // unique re-derivations: see the doc on
        // `merge_interner_overlay_existing_names` (every base_index/index2
        // definition the rederivations can see resolves its field paths
        // through the BASE interner, and DDL registering a def on a table
        // this tx touches is serialized behind the Phase 2.5 uwl/drain
        // guards — so no definition can reference a still-overlay name).
        // Remapping those names here keeps the staged bytes decodable under
        // base ids for both rederivations and for Phase 2.6's durable
        // checks; truly-new names stay overlay-scoped until Phase 2.6b.
        let hwm = repo_interner.persisted_high_water() as u64;
        if !tx.interner_overlay.is_empty() {
            let shamir_tx::OverlayPartialMergeResult { remap, merged } =
                shamir_tx::merge_interner_overlay_existing_names(
                    base_interner,
                    &tx.interner_overlay,
                )
                .await?;
            // A8 coverage for the partial merge: a merged entry is
            // pre-existing in base, but its base id may still be ABOVE the
            // persisted high-water mark (created in-memory by another tx
            // that aborted before its own WAL write) — this committer's WAL
            // must then carry `(name, id)` or recovery can't decode records
            // referencing it. Idempotent (`touch_with_id` replay), and
            // deduped below via the `existing` set.
            for (name, id) in merged {
                if id > hwm {
                    tx.interner_deltas.push((name, id));
                }
            }
            apply_overlay_remap_to_staged_bytes(tx, &remap).await?;
        }
        // A5: interner persist removed from the commit critical path. The WAL
        // entry carries the interner delta (`interner_deltas`), so crash
        // recovery replays new (name, id) mappings via `touch_with_id`. A
        // background checkpoint (every INTERNER_CHECKPOINT_INTERVAL commits)
        // flushes the delta to the durable chunk store, advancing the
        // persisted high-water mark so Phase 7 WAL truncation can proceed.
        // Graceful shutdown flushes the repo interner once.

        // A8: check every interner id referenced by this tx's staged record
        // bodies for coverage — any id ABOVE `persisted_high_water()` that is
        // not already covered by `tx.interner_deltas`. Each such id was
        // created in base by some tx (possibly this one, possibly another
        // that aborted before WAL) and is NOT yet durably recorded in the
        // chunk store — so THIS committer's WAL must carry `(name, id)`
        // for it or a crash before the next checkpoint makes this tx's own
        // records undecodable. `touch_with_id` (recovery replay) is
        // idempotent, so redundant inclusion across multiple committers'
        // deltas is harmless.
        //
        // #1205: `tx.referenced_interner_ids` is captured AT STAGE TIME by
        // every `TableManager` insert/update call site (see its doc comment
        // in `tx_context.rs`), so the common case below no longer re-decodes
        // every staged value's msgpack bytes — that used to cost 2-3 full
        // decode passes per commit on a large batch. A captured id that is
        // still overlay-scoped (a truly-new field name, merged to a real
        // base id only in Phase 2.6b below) is harmless here even though it
        // does not yet match any base id: overlay ids sit far above any real
        // `hwm`, so `get_str` below returns `None` for it and the entry is
        // skipped. Names that Phase 1's partial merge ALREADY remapped have
        // their real base id covered by that merge's delta output above
        // (whenever it exceeds `hwm`), so `existing` already covers them.
        //
        // The fallback scan below runs on the POST-partial-remap bytes, so
        // it collects base ids for every already-merged name and overlay
        // ids (skipped) for the still-new ones — the latter become covered
        // by Phase 2.6b's own delta.
        // Cheap dedup: build a set of ids already covered by this tx's delta.
        let mut existing: shamir_collections::TFxSet<u64> = shamir_collections::new_fx_set();
        existing.extend(tx.interner_deltas.iter().map(|(_, id)| *id));
        let mut fallback_ids: shamir_collections::TFxMap<u64, ()> =
            shamir_collections::new_fx_map();
        for staging in tx.write_set.values() {
            for bytes in staging.iter_uncaptured_set_bytes() {
                if let Ok(value) = InnerValue::from_bytes(bytes) {
                    shamir_tx::collect_referenced_ids(&value, &mut fallback_ids);
                }
                // A decode failure here is a pre-existing corruption
                // (staged bytes are always valid msgpack by construction);
                // skip rather than abort — the remap pass above would
                // already have surfaced a codec error for genuinely
                // malformed bytes.
            }
        }
        // Collect into an owned `Vec` first — `tx.interner_deltas` is
        // mutated inside the loop below, which would otherwise conflict
        // with a borrow of `tx.referenced_interner_ids` held across it.
        let all_ids: Vec<u64> = tx
            .referenced_interner_ids
            .keys()
            .copied()
            .chain(fallback_ids.into_keys())
            .collect();
        for id in all_ids {
            if id > hwm && !existing.contains(&id) {
                if let Some(name) = base_interner.get_str(&InternerKey::new(id)) {
                    tx.interner_deltas.push((name.to_string(), id));
                    existing.insert(id);
                }
                // If `get_str` returns None the id is not in the base
                // interner's reverse map — either a stale overlay id (see
                // above) or, for a genuine base id, a defensive skip: an
                // unresolvable id is a separate (already-lost) problem, not
                // something this pass can fix.
            }
        }
    }
    Ok(())
}

/// Phase 2.55 (#2196 leak fix): SECOND partial overlay merge, now that
/// Phase 2.5 holds every touched table's `unique_write_lock` / writer-
/// drain guard. Between Phase 1 and these guards a concurrent DDL could
/// complete `intern_path`/`intern_string` (base `touch_ind`) — and, if it
/// won the pre-drain race, even register a definition — putting names
/// that were absent from base at Phase 1 INTO base. Any name that has
/// since appeared in base is remapped here, so the rederivations
/// (`rederive_base_index_ops_post_stage`, `rederive_stale_value_ops_post_stage`)
/// always decode staged bytes under base ids for every name a live
/// definition can reference. Still `get_ind`-only: no new name enters base
/// before unique re-validation. From here until Phase 2.6b no DDL can
/// register a definition on a touched table (the guards block
/// `create_index_v2` until after materialize), so no further name can
/// appear in base that a definition could newly reference mid-prelock.
pub(super) async fn merge_overlay_partial_phase2_55(
    tx: &mut TxContext,
    repo: &RepoCore,
) -> Result<(), TxError> {
    if !tx.interner_overlay.is_empty() {
        let repo_interner = repo.repo_interner().await?;
        let base_interner = repo_interner.get().await?;
        let hwm = repo_interner.persisted_high_water() as u64;
        let shamir_tx::OverlayPartialMergeResult { remap, merged } =
            shamir_tx::merge_interner_overlay_existing_names(base_interner, &tx.interner_overlay)
                .await?;
        // Same A8 coverage rule as Phase 1's partial merge; deduped against
        // everything already recorded by this tx (Phase 1's entries included).
        let mut covered: shamir_collections::TFxSet<u64> = shamir_collections::new_fx_set();
        covered.extend(tx.interner_deltas.iter().map(|(_, id)| *id));
        for (name, id) in merged {
            if id > hwm && !covered.contains(&id) {
                covered.insert(id);
                tx.interner_deltas.push((name, id));
            }
        }
        apply_overlay_remap_to_staged_bytes(tx, &remap).await?;
    }
    Ok(())
}

/// Phase 2.6b (#2196 leak fix): FULL overlay merge — moved here from
/// Phase 1. The authoritative unique re-validation (Phase 2.6, see
/// `unique_revalidation.rs`) has now passed, so this is the first point
/// where this tx irreversibly adds new names to the shared repo interner:
/// a `UniqueViolation` abort (the implicit on-conflict get-or-create retry
/// loser, #2196) now exits Phase 2.6 BEFORE this block and leaks nothing.
/// Placement is still ahead of every consumer of base ids / WAL bytes:
///   - `rederive_index2_ops_post_stage` (Phase 2.7, immediately after)
///     decodes staged bytes against live index2 definitions — bytes are
///     fully remapped here first.
///   - Phase 4's WAL serialization (`wal_ops_from_tx`) writes the staged
///     bytes and `tx.interner_deltas` — both final here.
///   - Phase 5a/5c materialize the remapped bytes and index ops.
///
/// CAS-safety outside `commit_mutex` is the same argument documented on
/// `commit_interner_overlay` (deterministic per-name id assignment;
/// concurrent merges converge). Residual exposure is now bounded to an
/// abort AFTER this block (Phase 2.7 fail-closed error, WAL error,
/// cancellation) — the pre-#2196 code exposed the entire post-Phase-1
/// pipeline; the added names remain recoverable via the A8 referenced-id
/// pass of any LATER committer that references them (their base ids are
/// resolvable through `get_str`), so the residual is interner squatting,
/// not undecodable records.
pub(super) async fn commit_overlay_full_phase2_6b(
    tx: &mut TxContext,
    repo: &RepoCore,
) -> Result<(), TxError> {
    if !tx.interner_overlay.is_empty() {
        let repo_interner = repo.repo_interner().await?;
        let base_interner = repo_interner.get().await?;
        let hwm = repo_interner.persisted_high_water() as u64;
        let shamir_tx::OverlayCommitResult {
            remap,
            delta,
            merged,
        } = shamir_tx::commit_interner_overlay(base_interner, &tx.interner_overlay).await?;
        if !delta.is_empty() {
            tx.interner_deltas.extend(delta);
        }
        // A8 coverage for entries merged here that were ALREADY present in
        // base (a concurrent DDL's `intern_path` may have interned the name
        // between Phase 2.55 and this block, before its barrier wait) but
        // sit above the persisted high-water mark — `delta` (is_new-only)
        // does not report them, `merged` does.
        let mut covered: shamir_collections::TFxSet<u64> = shamir_collections::new_fx_set();
        covered.extend(tx.interner_deltas.iter().map(|(_, id)| *id));
        for (name, id) in merged {
            if id > hwm && !covered.contains(&id) {
                covered.insert(id);
                tx.interner_deltas.push((name, id));
            }
        }
        apply_overlay_remap_to_staged_bytes(tx, &remap).await?;
    }
    Ok(())
}

/// Apply an overlay-id → base-id remap to every staged record body in
/// `tx.write_set`. Extracted from the original inline Phase 1 remap loop so
/// the partial merges (Phase 1, Phase 2.55) and the full merge (Phase 2.6b)
/// share one implementation. No-op on an empty remap (partial merges where
/// nothing was already present in base). `rewrite_set_bytes` invalidates the
/// staging probe caches itself.
///
/// cancel-safe: NO — a cancellation mid-rewrite can leave a subset of the
/// staged values remapped. This is the SAME exposure the original Phase 1
/// inline loop had (documented there): the tx aborts cleanly on cancellation
/// (staged bytes are tx-scoped and dropped by RAII), and re-running a merge
/// is idempotent because the remap is derived from base state, not from
/// prior progress.
async fn apply_overlay_remap_to_staged_bytes(
    tx: &mut TxContext,
    remap: &TFxMap<u64, u64>,
) -> Result<(), DbError> {
    if remap.is_empty() {
        return Ok(());
    }
    let table_ids: Vec<u64> = tx.write_set.keys().cloned().collect();
    for table_id in &table_ids {
        if let Some(staging) = tx.write_set.get_mut(table_id) {
            staging
                .rewrite_set_bytes(|b| {
                    shamir_tx::remap_inner_value_bytes(b.clone(), remap)
                        .map_err(|e| format!("remap: {e}"))
                })
                .await
                .map_err(DbError::Codec)?;
        }
    }
    Ok(())
}
