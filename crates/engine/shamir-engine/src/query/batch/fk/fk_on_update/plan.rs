use bytes::Bytes;
use futures::StreamExt;
use std::collections::hash_map::Entry;

use shamir_query_types::admin::FkAction;
use shamir_query_types::batch::BatchError;

use shamir_query_types::read::IdPath;
use shamir_query_types::write::{DVal, UpdateOp};
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;

use crate::query::batch::BatchResolver;
use crate::query::filter::FilterContext;
use crate::query::TableRef;
use crate::table::TableManager;

use super::apply::field_is_nullable;
use super::helpers::cow_to_bytes;
use super::helpers::{
    action_name, classify_row_update, dval_is_finite, index_candidate_ids, qv_is_supported_scalar,
};
use super::scan::{any_child_references, collect_parent_values, discover_on_update_refs};
use crate::query::batch::fk::local_fk_refs::id_path_label;

/// A single reverse-FK reference whose `on_update != NoAction`.
pub(crate) struct OnUpdateRef {
    /// Child table name (same repo as the parent).
    pub(super) child_table: String,
    /// Numeric child field path holding the FK value (`IdPath`, resolved
    /// through the interner only where genuinely printed — never used as
    /// data).
    pub(super) child_field: IdPath,
    /// The child FK field's schema-authoritative numeric path (full path
    /// from the child's own FK declaration — NEVER truncated to its leading
    /// segment). Index fast-paths may only use the leading segment when
    /// `child_path.len() == 1`.
    pub(super) child_path: Vec<u64>,
    /// The parent ref_field's schema-authoritative numeric id (from the
    /// child's own FK declaration) — the numeric key the wire `DVal::Map`
    /// set-document and the old-value extraction are keyed by.
    pub(super) parent_ref_field_id: u64,
    /// The `on_update` action (Restrict / Cascade / SetNull).
    pub(super) action: FkAction,
}

/// A single child mutation to apply inside the tx.
#[derive(Clone)]
pub(super) enum PendingMutation {
    /// Set this child row's FK field to a new scalar value (Cascade).
    ///
    /// `child_path` is the schema-authoritative numeric child path; the
    /// leading segment keys single-segment index probes only.
    UpdateField {
        table: TableManager,
        id: RecordId,
        child_path: Vec<u64>,
        field_label: String,
        new_value: QueryValue,
    },
    /// Set this child row's FK field to Null (SetNull).
    ///
    /// `child_path` is the schema-authoritative numeric child path.
    SetNull {
        table: TableManager,
        id: RecordId,
        child_path: Vec<u64>,
        field_label: String,
    },
}

/// A fully-resolved on-update fan-out plan — a flat list of child mutations
/// plus (for Restrict) an early-`Err` short-circuit.  Built at planning time
/// (before the tx); applied inside the tx via `apply_fk_update_plan`.
pub(crate) struct FkUpdatePlan {
    pub(super) mutations: Vec<PendingMutation>,
}

impl FkUpdatePlan {
    pub(crate) fn is_empty(&self) -> bool {
        self.mutations.is_empty()
    }
}

/// Build the on-update fan-out plan for a parent `UPDATE`.
///
/// Performs, in order:
/// 1. **No-op gate** — collect `op.set` field keys; if none intersect a
///    discovered `on_update != NoAction` child `ref_field`, return empty plan.
/// 2. **Restrict** — if any Restrict-FK child references an old value being
///    changed, return `Err(fk_restrict)` immediately.
/// 3. **Cascade / SetNull** — collect child mutations for `old != new` pairs.
///
/// Returns `Ok(plan)` to proceed (possibly empty), or `Err` to reject.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn plan_fk_on_update(
    resolver: &dyn BatchResolver,
    parent_table_ref: &TableRef,
    parent_table: &TableManager,
    update_op: &UpdateOp,
    ctx: &FilterContext<'_>,
    alias: &str,
    tx: &shamir_tx::TxContext,
) -> Result<FkUpdatePlan, BatchError> {
    // 0. Extract the set-document field keys + scalar assignments.
    //    The wire `set` document is ID-keyed (`DVal::Map<FieldId, DVal>`);
    //    keys stay numeric (`FieldId::get`) — the schema-side ref_field
    //    NAMES are resolved to base ids at discovery instead of spelling
    //    the wire ids back to names.
    let set_fields: shamir_collections::TFxMap<u64, DVal> = match &update_op.set {
        DVal::Map(m) => m.iter().map(|(k, v)| (k.get(), v.clone())).collect(),
        // Non-map set (e.g. a scalar full-record replace) — no field-level
        // reassignment we can reason about → no fan-out.
        _ => {
            return Ok(FkUpdatePlan {
                mutations: Vec::new(),
            });
        }
    };
    if set_fields.is_empty() {
        return Ok(FkUpdatePlan {
            mutations: Vec::new(),
        });
    }
    let set_field_ids: shamir_collections::TFxSet<u64> = set_fields.keys().copied().collect();

    // 1 + 2. Discover reverse-FK references with on_update != NoAction
    //    (routed through the repo's cached reverse-FK map, mirroring the
    //    delete path's `discover_action_refs` — #1181), with the cheap
    //    set-fields ∩ ref-fields intersection applied as the FIRST predicate
    //    inside the same filter pass, before the `on_update` check or the
    //    `OnUpdateRef` allocation (3 owned `String` clones): a no-op update
    //    (its `op.set` fields matching none of this parent's ref_fields)
    //    never pays for either. See `discover_on_update_refs`'s doc.
    let relevant_refs =
        discover_on_update_refs(resolver, parent_table_ref, parent_table, &set_field_ids, tx)
            .await?;
    if relevant_refs.is_empty() {
        return Ok(FkUpdatePlan {
            mutations: Vec::new(),
        });
    }

    // The table refuses such a value only after the fan-out has been staged,
    // and an interactive transaction keeps what a failed batch staged.
    if !dval_is_finite(&update_op.set) {
        return Err(BatchError::query_coded(
            alias,
            "validation",
            "a non-finite float (NaN or infinity) cannot be stored".to_string(),
        ));
    }

    // 3. Validate the new_value is a supported literal scalar for each
    //    distinct relevant ref_field.  Computed / non-scalar → reject
    //    (least-surprise).
    //
    //    NOTE: we do NOT dedup `relevant_refs` itself — every `OnUpdateRef`
    //    must survive into the `by_table` grouping (step 5) so each individual
    //    FK reference gets its own cascade/setnull/restrict action, even when
    //    several references share the same parent field.  Only the derived
    //    field-name lists (`new_values` below, `ref_fields` in step 4) are
    //    de-duplicated — mirroring the delete path in `fk_actions.rs`, which
    //    dedups only a derived `parent_ref_fields` vector and keeps the full
    //    `action_refs` vector intact.  Previously this deduped `relevant_refs`
    //    by `parent_ref_field`, which silently collapsed distinct FK
    //    references sharing a parent field to one, so only one got its action
    //    applied (the rest — possibly a RESTRICT — were dropped entirely).
    let mut new_values: shamir_collections::TFxMap<u64, QueryValue> =
        shamir_collections::TFxMap::default();
    for rref in &relevant_refs {
        if let Entry::Vacant(slot) = new_values.entry(rref.parent_ref_field_id) {
            let new = {
                #[expect(
                    clippy::expect_used,
                    reason = "guard: this field was filtered into relevant_refs from set_fields"
                )]
                set_fields
                    .get(&rref.parent_ref_field_id)
                    .expect("filtered above")
            };
            let Some(new) = super::helpers::dval_scalar_to_qv(new) else {
                return Err(BatchError::query_coded(
                    alias,
                    "fk_update_unsupported_new_value",
                    format!(
                        "ON UPDATE {}: cannot propagate non-scalar/computed new value \
                         for a foreign-key parent field",
                        action_name(rref.action),
                    ),
                ));
            };
            if !qv_is_supported_scalar(&new) {
                return Err(BatchError::query_coded(
                    alias,
                    "fk_update_unsupported_new_value",
                    format!(
                        "ON UPDATE {}: cannot propagate non-scalar/computed new value \
                         for a foreign-key parent field",
                        action_name(rref.action),
                    ),
                ));
            }
            slot.insert(new);
        }
    }

    // 4. Collect old parent ref_field values (numeric schema ids) from rows
    //    matched by where. `where_clause = None` means update-all (no
    //    filter) — match every row. De-dup the ids only (one scan per
    //    distinct parent field); every reference survives for the `by_table`
    //    fan-out below.
    let mut ref_field_ids: Vec<u64> = relevant_refs
        .iter()
        .map(|r| r.parent_ref_field_id)
        .collect();
    ref_field_ids.sort_unstable();
    ref_field_ids.dedup();
    let old_parent_values = collect_parent_values(
        parent_table,
        update_op.where_clause.as_ref(),
        ctx,
        &ref_field_ids,
        tx,
    )
    .await
    .map_err(|e| {
        if crate::query::batch::exec_scope::is_request_cancelled(&e) {
            return BatchError::Cancelled;
        }
        BatchError::QueryError {
            alias: alias.to_string(),
            message: format!("fk_on_update: parent scan failed: {e}"),
            code: Some("fk_on_update".to_string()),
        }
    })?;
    if old_parent_values.values().all(|v| v.is_empty()) {
        return Ok(FkUpdatePlan {
            mutations: Vec::new(),
        });
    }

    let mut mutations: Vec<PendingMutation> = Vec::new();

    // 5. For each relevant ref, walk children.
    // Group refs by child table (a child may have multiple FKs to the parent).
    let mut by_table: shamir_collections::TFxMap<String, Vec<&OnUpdateRef>> =
        shamir_collections::TFxMap::default();
    for rref in relevant_refs.iter() {
        by_table
            .entry(rref.child_table.clone())
            .or_default()
            .push(rref);
    }

    for (child_name, refs) in by_table {
        // (old_value, new_value, action, child_path) probes for this child —
        // full numeric schema paths from the child's own FK declaration
        // (`local_fk_refs_for`, via discovery). Nested paths (len > 1) are
        // matched via the full `scalar_at(path)` scan fallback only; index
        // fast-paths are gated on `path.len() == 1` below. Skip pairs where
        // old == new (no actual change → no fan-out for that row, and no
        // restrict trigger).
        let mut probes: Vec<(&QueryValue, &QueryValue, FkAction, Vec<u64>)> = Vec::new();
        // Grouped by child_path and deduped per path — see
        // `any_child_references`'s doc: this collapses what used to be one
        // full child-table scan PER (old-value, child_field) pair into one
        // scan per DISTINCT child path, testing every row against the whole
        // set of old values for that path.
        let mut restrict_fields: shamir_collections::TFxMap<
            Vec<u64>,
            shamir_collections::TFxSet<&QueryValue>,
        > = shamir_collections::TFxMap::default();
        for r in &refs {
            let new = match new_values.get(&r.parent_ref_field_id) {
                Some(v) => v,
                None => continue,
            };
            let old_vals = match old_parent_values.get(&r.parent_ref_field_id) {
                Some(v) if !v.is_empty() => v,
                _ => continue,
            };
            for old in old_vals {
                if old == new {
                    // No change for this old→new pair.
                    continue;
                }
                match r.action {
                    FkAction::Restrict => {
                        restrict_fields
                            .entry(r.child_path.clone())
                            .or_default()
                            .insert(old);
                    }
                    FkAction::Cascade | FkAction::SetNull => {
                        probes.push((old, new, r.action, r.child_path.clone()));
                    }
                    FkAction::NoAction => {}
                }
            }
        }

        // Resolve the child table.
        let child_table_ref = TableRef::with_repo(&parent_table_ref.repo, &child_name);
        let child_table =
            resolver
                .resolve(&child_table_ref)
                .await
                .map_err(|e| BatchError::QueryError {
                    alias: alias.to_string(),
                    message: format!(
                        "fk_on_update: cannot resolve child table '{}': {e}",
                        child_name
                    ),
                    code: Some("fk_on_update".to_string()),
                })?;

        // 5a. RESTRICT — one pass per distinct child_field, testing every
        //     child row against the whole deduped old-value set for that
        //     field; reject immediately on the first match (no partial
        //     application).
        if !restrict_fields.is_empty() {
            for (child_path, old_values) in &restrict_fields {
                let values: Vec<&QueryValue> = old_values.iter().copied().collect();
                let exists = any_child_references(&child_table, child_path, &values, tx)
                    .await
                    .map_err(|e| {
                        if crate::query::batch::exec_scope::is_request_cancelled(&e) {
                            return BatchError::Cancelled;
                        }
                        BatchError::QueryError {
                            alias: alias.to_string(),
                            message: format!("fk_on_update: restrict child scan failed: {e}"),
                            code: Some("fk_on_update".to_string()),
                        }
                    })?;
                if exists {
                    // Display label: resolved through the child table's
                    // interner (numeric fallback for a never-interned child
                    // field) — the numeric id above drives the actual check.
                    let label = match refs.first() {
                        Some(r) => id_path_label(&child_table, &r.child_field).await,
                        None => "<unpublished field>".to_string(),
                    };
                    return Err(BatchError::query_coded(
                        alias,
                        "fk_restrict",
                        format!(
                            "cannot update '{}': value still referenced by '{}.{}'",
                            parent_table_ref.table, child_name, label,
                        ),
                    ));
                }
            }
        }

        if probes.is_empty() {
            continue;
        }

        // 5b. CASCADE / SET NULL — scan child rows, enqueue mutations.
        // The probe ids are schema-authoritative numeric ids (from the
        // child's own FK declaration via `local_fk_refs_for`) — no name→id
        // interner resolution is needed, so a never-interned child field is
        // neither rejected nor dropped (it still reaches the RI barrier and
        // is matched by its numeric key).

        // For SetNull, validate the child field is nullable up front
        // (fail closed before staging any mutation).
        let child_field_label = match refs.first() {
            Some(r) => id_path_label(&child_table, &r.child_field).await,
            None => String::from("<unpublished field>"),
        };
        for (_, _, _, child_path) in probes.iter().filter(|p| p.2 == FkAction::SetNull) {
            if !field_is_nullable(&child_table, child_path.last().copied().unwrap_or(0)).await {
                return Err(BatchError::query_coded(
                    alias,
                    "set_null_requires_nullable",
                    format!(
                        "SET NULL FK on '{}.{}' requires a nullable field",
                        child_table.name(),
                        child_field_label
                    ),
                ));
            }
        }

        // F-40b (RI barrier): record this child-table scan at ENTRY,
        // regardless of isolation — same recording as
        // `fk_restrict.rs::any_child_references`, closing the
        // cross-transaction race for the explicit-Snapshot parent UPDATE
        // path (CASCADE / SET NULL fan-out).
        //
        // Recorded BEFORE the index fast-path branch below so it fires
        // regardless of which sub-path executes — the F-40b mutual-
        // serialization guarantee holds whether the index fast-path
        // short-circuits the scan or the `list_stream_tx` fallback runs.
        tx.record_ri_barrier(child_table.table_token());

        // F-53c: index fast-path (mirrors `any_child_references`'s index
        // lookup for RESTRICT, and `fk_actions::index_candidate_ids` for the
        // delete path). When EVERY probe's FK path is SINGLE-SEGMENT (a
        // nested path's leading segment is not what the full
        // `scalar_at(path)` match tests — an index hit on the leading
        // segment would not imply a match at the nested path, so nested
        // probes always fall back to the tx-aware scan below) AND the
        // current tx has no staged writes against this child table,
        // fetch candidate RecordIds directly via `lookup_by_index` instead
        // of streaming + matching every row. The "no staged writes" gate is
        // the correctness boundary: the index reflects committed state only,
        // so staged inserts/updates/deletes (invisible to the index) must be
        // handled by the tx-aware scan fallback below.
        let all_paths_single_segment = probes.iter().all(|p| p.3.len() == 1);
        let index_probes: Vec<(u64, &QueryValue)> = probes
            .iter()
            .filter(|p| p.3.len() == 1)
            .map(|(old, _, _, path)| (path[0], *old))
            .collect();
        let no_staged_child_writes = tx
            .write_set
            .get(&child_table.table_token())
            .is_none_or(|s| s.is_empty());
        let fast_path = if no_staged_child_writes && all_paths_single_segment {
            index_candidate_ids(&child_table, &index_probes)
                .await
                .map_err(|e| BatchError::QueryError {
                    alias: alias.to_string(),
                    message: format!("fk_on_update: child index lookup failed: {e}"),
                    code: Some("fk_on_update".to_string()),
                })?
        } else {
            None
        };

        if let Some(candidate_ids) = fast_path {
            // Index-verified candidate set (committed-only; no staged writes
            // to reconcile). Re-read each candidate and run the SAME
            // per-field probe-matching inner loop as the scan fallback
            // (`classify_row_update`) so the fan-out is identical to the scan
            // path — guaranteeing the same rows are affected whether or not
            // an index exists.
            for id in candidate_ids {
                let bytes = match child_table.read_one_tx_bytes(id, Some(tx)).await {
                    Ok(Some(b)) => b,
                    Ok(None) => continue,
                    Err(e) => {
                        if crate::query::batch::exec_scope::is_request_cancelled(&e) {
                            return Err(BatchError::Cancelled);
                        }
                        return Err(BatchError::QueryError {
                            alias: alias.to_string(),
                            message: format!(
                                "fk_on_update: child index fast-path re-read failed: {e}"
                            ),
                            code: Some("fk_on_update".to_string()),
                        });
                    }
                };
                classify_row_update(
                    id,
                    bytes.as_ref(),
                    &probes,
                    &child_field_label,
                    &child_table,
                    &mut mutations,
                );
            }
        } else {
            // Fallback: full scan with field match. Tx-aware via
            // `list_stream_tx` (overlays this tx's own staged writes so a
            // staged insert/update/delete on the child table is correctly
            // reflected). `list_stream_tx` also records the Serializable
            // `TableScan` predicate at construction time — the RI-barrier
            // token recorded at ENTRY above is the path-agnostic safety net
            // (exactly as in `any_child_references`).
            let batch_size = 1000;
            let stream = child_table.list_stream_tx(Some(tx), batch_size);
            futures::pin_mut!(stream);
            while let Some(batch_result) = stream.next().await {
                let batch = batch_result.map_err(|e| BatchError::QueryError {
                    alias: alias.to_string(),
                    message: format!("fk_on_update: child scan failed: {e}"),
                    code: Some("fk_on_update".to_string()),
                })?;
                for (id, cow) in batch {
                    let bytes: Bytes = cow_to_bytes(cow).map_err(|e| BatchError::QueryError {
                        alias: alias.to_string(),
                        message: format!("fk_on_update: child scan serialize: {e}"),
                        code: Some("fk_on_update".to_string()),
                    })?;
                    classify_row_update(
                        id,
                        bytes.as_ref(),
                        &probes,
                        &child_field_label,
                        &child_table,
                        &mut mutations,
                    );
                }
            }
        }
    }

    Ok(FkUpdatePlan { mutations })
}
