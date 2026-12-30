use shamir_collections::{TFxMap, TFxSet};
use shamir_storage::error::DbError;
use shamir_storage::types::KvOp;
use shamir_tx::{IndexFamily, IndexWriteOp, TxContext, UniqueGuard};
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use super::prelock::changed_rows::ChangedRows;
use crate::tx::commit::core::RepoCore;
use crate::tx::commit::TxError;

/// #1100 — Re-derive posting ops for records whose value changed concurrently
///
/// This function closes the gap where a DELETE or UPDATE transaction plans index
/// removal operations based on its own snapshot view of a record, rather than
/// the record's ACTUAL current durable value. If another concurrent transaction
/// updated the record's indexed fields after this transaction's snapshot was taken,
/// the planner computed the removal key from the OLD value (seen in the snapshot),
/// not the ACTUAL current value. This means the correct removal op was never
/// generated at all, leaving a dangling posting.
///
/// The approach:
/// 1. For each staged Remove operation (DELETE): re-plan removal ops based on the
///    CURRENT durable value, then append any ops that weren't already staged.
/// 2. For each staged Set operation (UPDATE): re-plan the FULL diff (Remove + Set)
///    based on the CURRENT durable value as the "old" half of the diff, then
///    append all resulting ops (deduplicating against staged base_index ops to
///    avoid duplicates, since base_index ops don't include instance_epoch).
///    A row that was deleted meanwhile comes back whole: it gets the entries
///    of a new row, and its unique keys are checked again.
///
/// Only rows in `changed` are planned anew. The caller holds the table or row
/// lock of every staged row until the entries are written, so the value read
/// here is the one the previous commit of the row left, entries included.
///
/// This mirrors `rederive_base_index_ops_post_stage` but is triggered by VALUE changes
/// (detected by comparing planned ops), not DEFINITION changes (detected by generation).
pub(in crate::tx) async fn rederive_stale_value_ops_post_stage(
    tx: &mut TxContext,
    repo: &RepoCore,
    changed: &ChangedRows,
) -> Result<(), TxError> {
    // Skip if no base_index tables were touched (zero-cost on common path)
    if tx.base_index_stage_gens.is_empty() {
        return Ok(());
    }

    let stage_gens: Vec<(u64, u64)> = tx
        .base_index_stage_gens
        .iter()
        .map(|(t, g)| (*t, *g))
        .collect();

    for (table_token, _stage_gen) in stage_gens {
        let Some(tbl) = repo.table_by_token_if_live(table_token).await else {
            continue;
        };
        let mgr = tbl.index_manager_ref();
        if !(mgr.has_indexes() || mgr.has_unique_indexes()) || !changed.touch(tx, &tbl, table_token)
        {
            continue;
        }

        // P1 perf fix: borrow-iterate staged ops for this table instead of
        // collecting into an owned `Vec<KvOp>` — this loop only ever READS
        // `tx.index_write_set` (a disjoint field from `tx.write_set`), never
        // mutates `tx` until after the loop (the `tx.index_write_set.extend`
        // below), so holding the `staging` borrow across the per-record async
        // planning here is sound and avoids an O(staged) allocation that would
        // otherwise be paid once per table regardless of staged-set size.
        let Some(staging) = tx.write_set.get(&table_token) else {
            continue;
        };

        let mut appended: Vec<(u64, IndexWriteOp)> = Vec::new();
        let mut unique_guards: Vec<UniqueGuard> = Vec::new();

        // P1 perf fix (O(N²·K) → O(N·K)): the dedup lookups below used to be
        // rebuilt from scratch (`staged_removals_by_rid`) or linearly rescanned
        // (`.any()`) once PER re-planned op — i.e. once per staged Remove/Set
        // for this table. The gate above fires under ANY concurrent write
        // traffic, so a bulk DELETE/UPDATE of N indexed rows paid O(N²·K) work
        // here inside the locked pre-commit validate phase — the same class
        // #1099/#1108/#1111 already fixed next door in `released_unique_cache`.
        // Build every lookup structure ONCE per table, before the per-record
        // loop, and keep them updated as `appended` grows (`record_staged_op`)
        // so a later op in the SAME table's loop also sees ops derived earlier
        // in this same pass, not just what was already in `tx.index_write_set`
        // before this function started.
        let mut staged_removals_by_rid: TFxMap<RecordId, TFxSet<bytes::Bytes>> = TFxMap::default();
        let mut staged_regular_remove_keys: TFxSet<bytes::Bytes> = TFxSet::default();
        let mut staged_regular_set_keys: TFxSet<bytes::Bytes> = TFxSet::default();
        let mut staged_unique_remove_by_key_owner: TFxSet<(bytes::Bytes, [u8; 16])> =
            TFxSet::default();
        let mut staged_unique_set_by_key_value: TFxSet<(bytes::Bytes, bytes::Bytes)> =
            TFxSet::default();
        for (_, op) in tx.index_write_set.iter().filter(|(t, _)| *t == table_token) {
            record_staged_op(
                op,
                &mut staged_removals_by_rid,
                &mut staged_regular_remove_keys,
                &mut staged_regular_set_keys,
                &mut staged_unique_remove_by_key_owner,
                &mut staged_unique_set_by_key_value,
            );
        }

        for kvop in staging.iter_ops() {
            let (KvOp::Set(key, _) | KvOp::Remove(key)) = &kvop;
            if !changed.contains(&tbl, key.as_slice()) {
                continue;
            }
            match kvop {
                KvOp::Remove(k) => {
                    // DELETE case: re-plan removal ops based on CURRENT durable value
                    let rid = RecordId::try_from_bytes(&k).ok_or_else(|| {
                        TxError::Storage(DbError::Internal(format!(
                            "rederive_stale_value_ops: malformed staged key \
                             (table_token={table_token}, {} bytes) — expected a \
                             16-byte RecordId",
                            k.len()
                        )))
                    })?;

                    // Read the CURRENT value: not of the tx snapshot, and visible
                    // or not. A direct write whose version another table holds
                    // back has its entries already.
                    if let Some(current_bytes) = tbl.get_applied_bytes(rid).await? {
                        log::debug!(
                            "rederive_stale_value_ops: DELETE rid={:?}, current_bytes.len()={}",
                            rid,
                            current_bytes.len()
                        );

                        // Decode the current durable value
                        let current_rec = InnerValue::from_bytes(&current_bytes).map_err(|e| {
                            TxError::Storage(DbError::Codec(format!(
                                "rederive_stale_value_ops: current record decode failed \
                                 (table_token={table_token}, rid={rid:?}): {e}"
                            )))
                        })?;

                        // Re-plan removal ops for the CURRENT value
                        let current_removals = mgr
                            .plan_record_deleted(&rid, &current_rec)
                            .await
                            .map_err(|e| {
                                TxError::Storage(DbError::Internal(format!(
                                    "rederive_stale_value_ops: plan_record_deleted failed: {e}"
                                )))
                            })?;

                        let current_unique_removals = mgr
                            .plan_record_deleted_unique(&rid, &current_rec)
                            .await
                            .map_err(|e| {
                                TxError::Storage(DbError::Internal(format!(
                                    "rederive_stale_value_ops: plan_record_deleted_unique failed: {e}"
                                )))
                            })?;

                        log::debug!(
                            "rederive_stale_value_ops: DELETE rid={:?}, current_removals.len()={}, current_unique_removals.len()={}",
                            rid,
                            current_removals.len(),
                            current_unique_removals.len()
                        );

                        // Append any ops that weren't already staged
                        for op in current_removals.into_iter().chain(current_unique_removals) {
                            // Bug B fix: handle both owner:Some (unique) and owner:None (regular)
                            // P1 perf fix: O(1) lookup against the precomputed cache instead of
                            // a linear `.any()` rescan of `tx.index_write_set` per op.
                            let is_staged = match &op {
                                IndexWriteOp::RemovePosting {
                                    ref key,
                                    owner,
                                    provenance,
                                } => {
                                    if provenance.family == IndexFamily::Regular {
                                        // For regular indexes: posting_key = index_key || record_id
                                        // The posting key itself uniquely identifies this record's claim
                                        staged_regular_remove_keys.contains(key)
                                    } else {
                                        // For unique indexes: dedup by (key, owner)
                                        if let Some(ref owner_bytes) = owner {
                                            if let Some(rid) =
                                                RecordId::try_from_bytes(owner_bytes.as_slice())
                                            {
                                                staged_removals_by_rid
                                                    .get(&rid)
                                                    .map(|keys| keys.contains(key))
                                                    .unwrap_or(false)
                                            } else {
                                                false
                                            }
                                        } else {
                                            false
                                        }
                                    }
                                }
                                _ => continue,
                            };

                            if !is_staged {
                                log::debug!(
                                    "rederive_stale_value_ops: appending missing RemovePosting \
                                     for DELETE (table_token={}, op={:?})",
                                    table_token,
                                    op
                                );
                                record_staged_op(
                                    &op,
                                    &mut staged_removals_by_rid,
                                    &mut staged_regular_remove_keys,
                                    &mut staged_regular_set_keys,
                                    &mut staged_unique_remove_by_key_owner,
                                    &mut staged_unique_set_by_key_value,
                                );
                                appended.push((table_token, op));
                            } else {
                                log::debug!(
                                    "rederive_stale_value_ops: RemovePosting already staged \
                                     for DELETE (table_token={}, op={:?})",
                                    table_token,
                                    op
                                );
                            }
                        }
                    }
                    // If current value is None, the record was deleted concurrently —
                    // nothing to re-derive for this DELETE (it's already gone).
                }
                KvOp::Set(k, v) => {
                    // UPDATE case: re-plan removal ops based on CURRENT durable value
                    let rid = RecordId::try_from_bytes(&k).ok_or_else(|| {
                        TxError::Storage(DbError::Internal(format!(
                            "rederive_stale_value_ops: malformed staged key \
                             (table_token={table_token}, {} bytes) — expected a \
                             16-byte RecordId",
                            k.len()
                        )))
                    })?;

                    // Decode the new value (what the tx is setting)
                    let new_rec = InnerValue::from_bytes(&v).map_err(|e| {
                        TxError::Storage(DbError::Codec(format!(
                            "rederive_stale_value_ops: new record decode failed \
                             (table_token={table_token}, rid={rid:?}): {e}"
                        )))
                    })?;
                    let plan_failed = |e: DbError| {
                        TxError::Storage(DbError::Internal(format!(
                            "rederive_stale_value_ops: planning failed \
                             (table_token={table_token}, rid={rid:?}): {e}"
                        )))
                    };
                    // Plan from the CURRENT value: both removals (of what the
                    // row has now) and entries of the new value.
                    let (updated_ops, updated_unique_ops) = match tbl.get_applied_bytes(rid).await?
                    {
                        Some(old_bytes) => {
                            let old_rec = InnerValue::from_bytes(&old_bytes).map_err(|e| {
                                TxError::Storage(DbError::Codec(format!(
                                    "rederive_stale_value_ops: old record decode failed \
                                         (table_token={table_token}, rid={rid:?}): {e}"
                                )))
                            })?;
                            (
                                mgr.plan_record_updated(&rid, &old_rec, &new_rec)
                                    .await
                                    .map_err(plan_failed)?,
                                mgr.plan_record_updated_unique(&rid, &old_rec, &new_rec)
                                    .await
                                    .map_err(plan_failed)?,
                            )
                        }
                        // Deleted meanwhile: the row comes back with all
                        // its fields, not only the updated ones.
                        None => (
                            mgr.plan_record_created(&rid, &new_rec)
                                .await
                                .map_err(plan_failed)?,
                            mgr.plan_record_created_unique(&rid, &new_rec)
                                .await
                                .map_err(plan_failed)?,
                        ),
                    };
                    // The row takes these keys again; another row may hold them.
                    if !updated_unique_ops.is_empty() {
                        unique_guards.extend(mgr.unique_keys_for(&new_rec).into_iter().map(
                            |index_key| UniqueGuard {
                                table_token,
                                index_key,
                                owner: rid,
                            },
                        ));
                    }

                    // Append ALL re-planned ops (both Remove and Set)
                    // This correctly handles the case where concurrent changes
                    // mean the staged ops are based on stale data.
                    log::debug!(
                            "rederive_stale_value_ops: UPDATE rid={:?}, appending {} regular + {} unique ops based on CURRENT value",
                            rid,
                            updated_ops.len(),
                            updated_unique_ops.len()
                        );
                    for op in updated_ops.into_iter().chain(updated_unique_ops) {
                        // Bug A fix: make dedup owner-aware and kind-aware for unique indexes
                        // P1 perf fix: O(1) lookups against the precomputed caches instead of
                        // a linear `.any()` rescan of `tx.index_write_set` per op. Each arm
                        // below searches exactly the same (family, op-kind)-bucketed subset the
                        // original nested match reduced to — see this function's precompute
                        // block for how the caches are populated.
                        let is_staged = match &op {
                            IndexWriteOp::RemovePosting {
                                key,
                                owner: Some(owner_bytes),
                                provenance,
                            } if provenance.family == IndexFamily::Unique => {
                                staged_unique_remove_by_key_owner
                                    .contains(&(key.clone(), *owner_bytes))
                            }
                            IndexWriteOp::RemovePosting {
                                key, provenance, ..
                            } if provenance.family == IndexFamily::Regular => {
                                staged_regular_remove_keys.contains(key)
                            }
                            IndexWriteOp::SetPosting {
                                key, provenance, ..
                            } if provenance.family == IndexFamily::Regular => {
                                staged_regular_set_keys.contains(key)
                            }
                            IndexWriteOp::SetPosting {
                                key,
                                value,
                                provenance,
                            } if provenance.family == IndexFamily::Unique => {
                                staged_unique_set_by_key_value
                                    .contains(&(key.clone(), value.clone()))
                            }
                            _ => false,
                        };

                        if !is_staged {
                            log::debug!(
                                    "rederive_stale_value_ops: appending op for UPDATE (table_token={}, rid={:?}, op={:?})",
                                    table_token,
                                    rid,
                                    op
                                );
                            record_staged_op(
                                &op,
                                &mut staged_removals_by_rid,
                                &mut staged_regular_remove_keys,
                                &mut staged_regular_set_keys,
                                &mut staged_unique_remove_by_key_owner,
                                &mut staged_unique_set_by_key_value,
                            );
                            appended.push((table_token, op));
                        } else {
                            log::debug!(
                                    "rederive_stale_value_ops: op already staged for UPDATE (table_token={}, rid={:?}, op={:?})",
                                    table_token,
                                    rid,
                                    op
                                );
                        }
                    }
                }
            }
        }

        // Append the re-derived ops
        if !appended.is_empty() {
            tx.index_write_set.extend(appended);
        }
        for guard in unique_guards {
            tx.record_unique_guard(guard);
        }
    }

    Ok(())
}

/// P1 perf fix: incrementally maintains the O(1) staged-op lookup caches used
/// by `rederive_stale_value_ops_post_stage`'s DELETE/UPDATE dedup checks —
/// see that function's precompute block. Called once per PRE-EXISTING entry
/// in `tx.index_write_set` (build pass, once per table) and once per NEWLY
/// appended op (as `appended` grows during the per-record loop), so a later
/// op in the same table's pass also sees ops derived earlier in this same
/// pass, not just what was already staged before this function started.
fn record_staged_op(
    op: &IndexWriteOp,
    staged_removals_by_rid: &mut TFxMap<RecordId, TFxSet<bytes::Bytes>>,
    staged_regular_remove_keys: &mut TFxSet<bytes::Bytes>,
    staged_regular_set_keys: &mut TFxSet<bytes::Bytes>,
    staged_unique_remove_by_key_owner: &mut TFxSet<(bytes::Bytes, [u8; 16])>,
    staged_unique_set_by_key_value: &mut TFxSet<(bytes::Bytes, bytes::Bytes)>,
) {
    match op {
        IndexWriteOp::RemovePosting {
            key,
            owner,
            provenance,
        } => {
            if provenance.family == IndexFamily::Regular {
                staged_regular_remove_keys.insert(key.clone());
            } else if provenance.family == IndexFamily::Unique {
                if let Some(owner_bytes) = owner {
                    staged_unique_remove_by_key_owner.insert((key.clone(), *owner_bytes));
                    if let Some(rid) = RecordId::try_from_bytes(owner_bytes) {
                        staged_removals_by_rid
                            .entry(rid)
                            .or_default()
                            .insert(key.clone());
                    }
                }
            }
        }
        IndexWriteOp::SetPosting {
            key,
            value,
            provenance,
        } => {
            if provenance.family == IndexFamily::Regular {
                staged_regular_set_keys.insert(key.clone());
            } else if provenance.family == IndexFamily::Unique {
                staged_unique_set_by_key_value.insert((key.clone(), value.clone()));
            }
        }
        IndexWriteOp::BumpFtsStats { .. } => {}
    }
}
