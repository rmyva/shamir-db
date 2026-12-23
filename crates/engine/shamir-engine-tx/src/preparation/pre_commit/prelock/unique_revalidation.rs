//! Phase 2.6: authoritative unique re-validation under the per-table
//! `unique_write_lock` guards (held since Phase 2.5). Extracted verbatim
//! (bodies and comments) from the original single-file `prelock.rs`.
//!
//! Stage-time `validate_unique_*` is optimistic — it reads pre-commit
//! state, so two concurrent txs claiming the same unique value both
//! pass it. The per-table `unique_write_lock`s (Phase 2.5) exclude
//! BOTH non-tx unique writers AND other committers touching the same
//! table, so re-checking the claimed keys here is decisive against ALL
//! writers: no other writer can interleave between this check and the
//! Phase 5c posting write (the uwl_guard is held continuously).
//!
//! #1039 / #1074 — Intra-tx unique dedup + cross-tx re-validation.
//!
//! #1039 added an intra-tx dedup pass over `tx.unique_guards`. But
//! `unique_guards` is a chronological list of point-in-time CLAIMS — DELETE
//! never pushes a guard, and an UPDATE that moves a record OFF a unique key
//! pushes no "release" marker for the old key either. So #1039's check
//! treated the FIRST owner seen for a key as authoritative and
//! false-rejected any later guard with a different owner, even when the
//! first owner had legitimately vacated that key earlier in the same tx
//! (via UPDATE-off or DELETE) — a legal pattern that committed fine before
//! #1039 (#1074 regression).
//!
//! #1074 fix: use `tx.index_write_set` — the authoritative ordered storage
//! mutation sequence — for the intra-tx conflict detection. `RemovePosting`
//! (emitted by `plan_record_updated_unique` / `plan_record_deleted_unique`
//! when a record moves off or is deleted from a unique key) IS the release
//! marker that `unique_guards` lacks. Walking the unique-family ops in
//! staging order and tracking live ownership per key gives the TRUE final
//! per-key state:
//!   - SetPosting on a key whose current live owner is a DIFFERENT record →
//!     genuine intra-tx collision (no release between them) → abort.
//!   - RemovePosting releases the key, so a LATER SetPosting from a
//!     different record is a legitimate release-then-reclaim, not a conflict.
//!
//! `tx.unique_guards` is still iterated for the durable-state (cross-tx)
//! check, because an update re-writing the SAME unique value produces NO
//! SetPosting (plan_record_updated_unique is a no-op when old_key == new_key)
//! but DOES push a guard — that key still needs committed-state validation.
//! For keys in the write-set walk, the FINAL owner from the walk is used
//! (may differ from the guard's owner if the key was released and reclaimed);
//! for keys NOT in the write set (self-write), the guard's owner stands.
//!
//! Why option (a) / naive overwrite on `unique_guards` is insufficient: it
//! has no release markers, so it cannot distinguish "A moved off K before B
//! claimed it" from "A never moved off K and B is a genuine duplicate" —
//! the former must commit, the latter must abort, but both produce the same
//! claims-only guard sequence [(K, A), (K, B)].

use shamir_collections::{TFxMap, TFxSet};
use shamir_index::model::identity::identity_bytes::unique_posting_owner;
use shamir_storage::error::DbError;
use shamir_tx::{IndexFamily, IndexWriteOp, TxContext};
use shamir_types::types::record_id::RecordId;

use crate::tx::commit::core::RepoCore;
use crate::tx::commit::TxError;

/// Runs Phase 2.6's two steps:
/// 1. Walk unique-family ops in `tx.index_write_set` in staging order to
///    detect intra-tx conflicts and determine the final live owner per key
///    (also retracting stale `RemovePosting` ops — #1097).
/// 2. Durable-state (cross-tx) check over `tx.unique_guards`.
pub(super) async fn revalidate_unique_under_uwl_guards(
    tx: &mut TxContext,
    repo: &RepoCore,
) -> Result<(), TxError> {
    // Step 1 — Walk unique-family ops in index_write_set in staging order to
    // detect intra-tx conflicts and determine the final live owner per key.
    // `live`: (table_token, index_key) → record CURRENTLY owning it as of the
    // op being processed.  `released`: keys vacated by a RemovePosting so the
    // guard loop (step 2) can distinguish "released" from "never in write set".
    // `ever_released`: the union of every key that had AT LEAST ONE
    // RemovePosting during the walk, whether or not it was later reclaimed —
    // #1096: Step 2's durable check needs this (not just the final-state
    // `released`) to recognize a release-then-reclaim-within-this-tx of a
    // key whose PRIOR owner is DURABLE (committed by an earlier tx), where
    // `released` alone would already have been cleared by the reclaiming
    // SetPosting.
    //
    // **#1096 closes the "release-then-reclaim a DURABLE (prior-tx) unique
    // value within one tx" scenario** (found not fully covered by #1074 in
    // an @oh review, 2026-08-11): `tx1: INSERT A {email:"x"}; COMMIT` then
    // `tx2: DELETE A; INSERT B {email:"x"}`. Two call sites needed fixing,
    // one per copy of the durable-only assumption:
    //   - `table_manager_tx_ops.rs::insert_tx`'s stage-time
    //     `validate_unique_for_create` (read-only against committed state)
    //     now takes `released_unique_keys_in_tx` (this same live/released
    //     walk, run at stage time against only the value's own claimed
    //     keys) so it no longer synchronously rejects `INSERT B` with
    //     `DuplicateKey` before it is ever staged into
    //     `tx.index_write_set`.
    //   - THIS function's Step 2 durable check (below) independently made
    //     the same durable-only assumption: even after `INSERT B` reaches
    //     staging, `info_store.get(index_key)` still returns `A` (Phase 5c's
    //     materialize write, which would remove `A`'s posting, hasn't run
    //     yet — pre_commit validates BEFORE that write). Step 2 now
    //     tolerates a durable-owner mismatch when the key is in
    //     `ever_released` — this tx's own `index_write_set` staged a
    //     `RemovePosting` for that exact key earlier, so the stale durable
    //     owner is provably the record being released, not an unrelated
    //     conflict.
    let mut live: TFxMap<(u64, bytes::Bytes), RecordId> = TFxMap::default();
    let mut released: TFxSet<(u64, bytes::Bytes)> = TFxSet::default();
    let mut ever_released: TFxSet<(u64, bytes::Bytes)> = TFxSet::default();
    // #1097 follow-up (found by an `@oh` review of the #1097 fix itself):
    // a `RemovePosting` this walk classifies as STALE (planned against a
    // record that no longer holds the key, per the match logic below) must
    // not just be ignored for `live`/`released` bookkeeping — it is still
    // physically present in `tx.index_write_set` and would otherwise reach
    // Phase 5c's `apply_index_ops_at_commit` unchanged, which applies EVERY
    // op in staging order with last-write-wins semantics. Left in place, a
    // stale removal ordered AFTER the genuine owner's `SetPosting` for the
    // same key deletes that owner's posting from `info_store` at commit —
    // the record's DATA row still carries the value, but the unique index
    // has no posting for it at all, silently freeing the key for an
    // unrelated future INSERT (the exact index/data divergence #1097 exists
    // to prevent, reachable one statement shorter than the original
    // reproduction, without ever needing a colliding third record). Indices
    // of stale ops are collected here and the ops themselves retracted from
    // `tx.index_write_set` below, before Phase 4's WAL write — mirroring
    // `retract_stale_provenance_ops`'s established retraction pattern in
    // the original prelock file.
    let mut stale_remove_indices: TFxSet<usize> = TFxSet::default();
    // #1097 round 3 (found by a second `@oh` review): a `RemovePosting` with
    // NO in-tx `live` claim to compare against (`current_owner.is_none()`)
    // cannot be judged stale-or-not by the sync walk above at all — that is
    // exactly the shape of a bare `DELETE` with no companion `SetPosting` in
    // the same tx. Such an op previously executed unconditionally, with zero
    // validation: `delete_tx` records no `UniqueGuard` (Step 2 below never
    // even looks at the key), and there is nothing in `live` to collide
    // with. A `DELETE` planned against a stale snapshot could therefore
    // silently delete a DIFFERENT, concurrently-reclaiming record's genuine
    // durable posting — the same index/data divergence #1097 exists to
    // prevent, one more shape of it. Each such candidate is resolved against
    // the CURRENT DURABLE posting value below, under the same
    // `unique_write_lock` protection Step 2's own durable reads already
    // rely on (held since Phase 2.5, before this walk runs) — a mismatch
    // means this op's plan is stale relative to durable state and it is
    // retracted exactly like an intra-tx-stale op above.
    let mut unverified_removes: Vec<(usize, u64, bytes::Bytes, RecordId)> = Vec::new();
    for (idx, (table_token, op)) in tx.index_write_set.iter().enumerate() {
        match op {
            IndexWriteOp::SetPosting {
                key,
                value,
                provenance,
            } if provenance.family == IndexFamily::Unique => {
                let k = (*table_token, key.clone());
                // Identity v2 (design P34-12 (a)): a unique posting value is owner
                // RecordId (16 B) + optional canonical tail (digest form);
                // decode the owner from the first 16 bytes.
                let owner = unique_posting_owner(value).unwrap_or_default();
                if let Some(&prior) = live.get(&k) {
                    if prior != owner {
                        // Two DIFFERENT records claim the same unique key with
                        // no intervening RemovePosting — genuine intra-tx
                        // collision (the #1039 positive case).
                        repo.tx_metrics().on_tx_aborted_unique();
                        return Err(TxError::UniqueViolation { key: key.clone() });
                    }
                    // Same owner re-claiming its own key — not a conflict.
                    continue;
                }
                live.insert(k.clone(), owner);
                released.remove(&k);
            }
            IndexWriteOp::RemovePosting {
                key,
                provenance,
                owner,
            } if provenance.family == IndexFamily::Unique => {
                let k = (*table_token, key.clone());
                // #1097: only clear the live claim when this op's declared
                // owner actually matches the record `live` currently
                // attributes the key to. A MISMATCH means this removal was
                // planned against a record that no longer holds the key per
                // this tx's own walk so far (built against a stale snapshot
                // — see the #1097 doc above) — treat it as a stale
                // no-op: do not clear `live`, do not mark the key released,
                // so the key's real current owner within this tx is
                // preserved and Step 2 validates against it correctly. Also
                // retract the op itself (see the comment above this loop)
                // so it never reaches Phase 5c.
                let removing_owner = owner.map(RecordId);
                let current_owner = live.get(&k).copied();
                if let (None, Some(declared_owner)) = (current_owner, removing_owner) {
                    // No in-tx claim to judge this against — defer to the
                    // durable-state check below rather than assuming the
                    // plan is still valid (see the comment above this loop).
                    unverified_removes.push((idx, *table_token, key.clone(), declared_owner));
                    live.remove(&k);
                    released.insert(k.clone());
                    ever_released.insert(k);
                } else if removing_owner.is_none() || current_owner == removing_owner {
                    // The op didn't declare an owner (the unconditional
                    // pre-#1097 fallback, kept for any future non-unique
                    // construction site that might reach here) or its
                    // declared owner matches the current live claim.
                    live.remove(&k);
                    released.insert(k.clone());
                    ever_released.insert(k);
                } else {
                    stale_remove_indices.insert(idx);
                }
            }
            _ => {}
        }
    }
    for (idx, table_token, key, declared_owner) in &unverified_removes {
        let Some(tbl) = repo.table_by_token(*table_token).await? else {
            continue;
        };
        match tbl.info_store().get(key.clone().into()).await {
            Ok(existing) => {
                if unique_posting_owner(&existing) != Some(*declared_owner) {
                    // The durable posting is free, or durably owned by a
                    // DIFFERENT record than this removal was planned
                    // against (a concurrent tx reclaimed it after this tx's
                    // snapshot was taken) — this removal's plan is stale;
                    // retract it and undo its provisional released/
                    // ever_released marking above so a later op in this
                    // same tx cannot be misled by it either.
                    stale_remove_indices.insert(*idx);
                    let k = (*table_token, key.clone());
                    if !live.contains_key(&k) {
                        released.remove(&k);
                        ever_released.remove(&k);
                    }
                }
                // Else: durable owner matches — this removal is genuine,
                // keep it (it will correctly clear the durable owner's
                // posting at Phase 5c).
            }
            Err(DbError::NotFound(_)) => {
                // Already free durably — applying the removal again is a
                // harmless no-op at the storage layer; no retraction needed.
            }
            Err(e) => return Err(TxError::Storage(e)),
        }
    }
    if !stale_remove_indices.is_empty() {
        let mut idx = 0usize;
        tx.index_write_set.retain(|_| {
            let keep = !stale_remove_indices.contains(&idx);
            idx += 1;
            keep
        });
    }

    // Step 2 — Durable-state (cross-tx) check. Iterate tx.unique_guards to
    // discover every unique key this tx claims. For each key:
    //   - In `live`  → use the FINAL owner from the write-set walk (may differ
    //     from the guard's owner if the key was released and reclaimed).
    //   - In `released` only → the tx vacated this key; no durable check needed.
    //   - In neither → self-write (update re-writing same value: no SetPosting,
    //     but the guard's owner is the valid claim).
    let mut checked: TFxSet<(u64, bytes::Bytes)> = TFxSet::default();
    for g in &tx.unique_guards {
        let key = (g.table_token, g.index_key.clone());
        if !checked.insert(key.clone()) {
            continue; // already durable-checked this key
        }

        // #1101: Keys in `released` require a durable check too — if the tx
        // planned to release a key but a concurrently-committed tx already
        // claimed that key for an unrelated record, this tx's stale Set+Remove
        // pair would clobber that unrelated posting at Phase 5c. The check below
        // validates that the durable state is consistent with the tx's plan.
        let owner = if let Some(&final_owner) = live.get(&key) {
            Some(final_owner)
        } else if released.contains(&key) {
            // Key vacated by this tx's own ops. No owner to compare against
            // below, but we still need to check that nothing else durably
            // claimed it (see the durable check below).
            None
        } else {
            Some(g.owner) // self-write: no index op, guard's owner is authoritative
        };

        // Durable-state check against committed storage (unchanged in spirit
        // from #1039 — this task fixes what "seen" represents, not this check).
        //
        // #1096: a durable owner that differs from `owner` is NOT a conflict
        // when this tx itself released this exact key earlier in its own
        // `index_write_set` (`ever_released`) — the durable value is the
        // record this tx's own DELETE/UPDATE-off is removing; Phase 5c will
        // overwrite it atomically with the same posting ops validated here.
        //
        // #1096 follow-up (found by `@oh` review): `ever_released` alone is
        // NOT sufficient — it only proves this tx PLANNED to release the
        // key, not that the plan is still valid. Under `Snapshot` isolation
        // (documented last-writer-wins, no write-write conflict detection —
        // see `claim_write_set` above), that plan was built against a
        // possibly-STALE snapshot: a concurrently-committed tx may already
        // have reclaimed this key for an UNRELATED record between this tx's
        // snapshot and this check. Requiring the CURRENT durable owner
        // (`existing`) to be a record THIS tx has itself staged a write for
        // (`tx.write_set`) closes that hole — a record this tx never wrote
        // is never in its own write set, so a stale-snapshot race correctly
        // falls through to `UniqueViolation` below instead of silently
        // admitting two live records for the same unique value.
        //
        // #1101: The `released.contains(&key)` case previously skipped this
        // check entirely with `continue`. The fix is to perform the check with
        // `owner = None`: we require that the durable key is either NotFound
        // (genuinely free — the net-release's RemovePosting will be a no-op)
        // OR owned by a record this tx has staged a write for (touched). If
        // neither holds, an unrelated tx durably claimed the key and we must
        // abort to avoid clobbering that posting.
        if let Some(tbl) = repo.table_by_token(g.table_token).await? {
            match tbl.info_store().get(g.index_key.clone().into()).await {
                Ok(existing) => {
                    let released_and_touched = ever_released.contains(&key)
                        && unique_posting_owner(&existing).is_some_and(|existing_id| {
                            tx.write_set
                                .get(&g.table_token)
                                .is_some_and(|s| s.staged_op(existing_id.as_bytes()).is_some())
                        });
                    // For keys this tx still owns (owner is Some), compare the
                    // durable owner against the expected owner. For released keys
                    // (owner is None), just check the released_and_touched
                    // tolerance — a concurrent claim is only OK if this tx touched
                    // that record.
                    match owner {
                        None => {
                            // Released key: abort if a concurrent tx durably claimed
                            // it for an untouched record.
                            if !released_and_touched {
                                repo.tx_metrics().on_tx_aborted_unique();
                                return Err(TxError::UniqueViolation {
                                    key: g.index_key.clone(),
                                });
                            }
                        }
                        Some(expected_owner) => {
                            // Identity v2: compare the OWNER prefix (first 16
                            // bytes), not the whole value — a digest-form
                            // posting carries a canonical tail after it.
                            if unique_posting_owner(&existing) != Some(expected_owner)
                                && !released_and_touched
                            {
                                repo.tx_metrics().on_tx_aborted_unique();
                                return Err(TxError::UniqueViolation {
                                    key: g.index_key.clone(),
                                });
                            }
                        }
                    }
                }
                Err(DbError::NotFound(_)) => {
                    // Key is durably free. This is always OK:
                    // - For owned keys: our claim is uncontended.
                    // - For released keys: the RemovePosting will be a no-op
                    //   (key is already free).
                }
                Err(e) => return Err(TxError::Storage(e)),
            }
        }
    }
    Ok(())
}
