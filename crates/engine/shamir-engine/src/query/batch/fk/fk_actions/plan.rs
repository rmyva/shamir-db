use bytes::Bytes;
use futures::StreamExt;

use shamir_query_types::admin::FkAction;
use shamir_query_types::batch::BatchError;
use shamir_query_types::filter::Filter;
use shamir_types::core::own_frame::on_heap;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;

use crate::query::batch::fk::local_fk_refs::{id_path_label, local_action_refs, LocalActionRef};
use crate::query::batch::BatchResolver;
use crate::query::filter::FilterContext;
use crate::query::TableRef;
use crate::table::TableManager;

use super::helpers::{
    classify_row, collect_parent_values, cow_to_bytes, discover_action_refs,
    extract_ref_field_value, field_is_nullable, index_candidate_ids,
};

///
/// This is a safety valve against FK cycles (A→B→A).  Real cascade chains are
/// shallow (typically 2–3 levels); 32 is generous while still bounding the
/// worst case.
pub(crate) const CASCADE_DEPTH_LIMIT: usize = 32;

/// A single mutation to apply inside the tx.
#[derive(Clone)]
pub(super) enum PendingMutation {
    /// Delete this child row (Cascade).
    Delete { table: TableManager, id: RecordId },
    /// Set this child row's FK field to Null (SetNull).
    ///
    /// `field_id` is the schema-authoritative numeric id (from the child's
    /// own FK declaration via `local_fk_refs_for`); `field_label` is the
    /// reverse-cache's best-effort display name (may be empty for a
    /// never-interned child field — never used as data).
    SetNull {
        table: TableManager,
        id: RecordId,
        child_path: Vec<u64>,
        field_label: String,
    },
}

/// A fully-resolved cascade/setnull plan — a flat list of mutations to apply
/// inside the tx, in order.  Built at planning time (before the tx) by
/// recursively walking the cascade tree.
pub(crate) struct CascadePlan {
    pub(super) mutations: Vec<PendingMutation>,
}

impl CascadePlan {
    pub(crate) fn is_empty(&self) -> bool {
        self.mutations.is_empty()
    }
}

/// RAII guard for **per-path** cascade cycle detection.
///
/// Inserts the table name into the `visited` set on construction (returning
/// `Err(fk_cascade_depth)` if the table is already on the current recursion
/// path — a genuine cycle like `A→B→A`), and **removes** the entry on [`Drop`].
/// Because the entry is removed whenever the branch that inserted it returns —
/// whether via `Ok`, an early `?`, or a propagated `Err` — a table reachable
/// via two distinct non-cyclic paths (a legal diamond/DAG FK topology) is no
/// longer mistaken for a cycle.  The entry thus lives only while the branch
/// that inserted it is on the call stack.
///
/// Callers that need to recurse pass [`CascadePathGuard::visited_mut`] (a
/// reborrow) to the callee, which constructs its own guard from that reborrow.
/// The [`CASCADE_DEPTH_LIMIT`] check remains as a secondary safety valve.
struct CascadePathGuard<'a> {
    visited: &'a mut shamir_collections::TFxSet<String>,
    table: String,
}

impl<'a> CascadePathGuard<'a> {
    /// Mark `table` as on the current cascade path.  Returns `Err` if the
    /// table is already present (genuine cycle on this path).
    fn enter(
        visited: &'a mut shamir_collections::TFxSet<String>,
        table: String,
        alias: &str,
    ) -> Result<Self, BatchError> {
        if visited.insert(table.clone()) {
            Ok(Self { visited, table })
        } else {
            Err(BatchError::query_coded(
                alias,
                "fk_cascade_depth",
                format!(
                    "cascade cycle detected at table '{}'; possible FK cycle",
                    table
                ),
            ))
        }
    }

    /// Reborrow the visited set so a recursive call can construct its own
    /// [`CascadePathGuard`].  The reborrow is released when the callee
    /// returns, leaving the caller's guard (and its `visited` entry) intact.
    fn visited_mut(&mut self) -> &mut shamir_collections::TFxSet<String> {
        self.visited
    }
}

impl Drop for CascadePathGuard<'_> {
    fn drop(&mut self) {
        self.visited.remove(&self.table);
    }
}

/// Row-level dedup state for cascade mutation scheduling.
///
/// Prevents the same row from being scheduled twice when it is reachable via
/// two distinct cascade paths (a diamond/DAG topology).  Deletes are deduped
/// by `(table, id)`; SetNulls by `(table, id, field)` so that nulling two
/// different FK fields of the same row is still allowed.  A SetNull for a row
/// already scheduled for Delete is skipped — the row will be removed, making
/// the null pointless and potentially erroring if applied post-delete.
struct MutationDedup {
    deletes: shamir_collections::TFxSet<(String, RecordId)>,
    setnulls: shamir_collections::TFxSet<(String, RecordId, Vec<u64>)>,
}

impl MutationDedup {
    fn new() -> Self {
        Self {
            deletes: shamir_collections::TFxSet::default(),
            setnulls: shamir_collections::TFxSet::default(),
        }
    }

    /// Returns `true` if this is the first Delete scheduled for `(table, id)`.
    fn try_delete(&mut self, table: &str, id: RecordId) -> bool {
        self.deletes.insert((table.to_string(), id))
    }

    /// Returns `true` if this SetNull should be scheduled: the row is not
    /// already slated for Delete and this `(table, id, field)` triple hasn't
    /// been scheduled yet.
    fn try_set_null(&mut self, table: &str, id: RecordId, child_path: &[u64]) -> bool {
        if self.deletes.contains(&(table.to_string(), id)) {
            return false;
        }
        self.setnulls
            .insert((table.to_string(), id, child_path.to_vec()))
    }
}

/// Discover + resolve the full cascade/setnull plan.
///
/// Walks the cascade tree recursively (up to [`CASCADE_DEPTH_LIMIT`]) at
/// planning time, collecting all child/grandchild rows that need to be
/// deleted or nulled.  Returns a flat [`CascadePlan`] that the caller drives
/// inside the tx via `apply_cascade_plan`.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn plan_cascade(
    resolver: &dyn BatchResolver,
    parent_table_ref: &TableRef,
    parent_table: &TableManager,
    delete_where: &Filter,
    ctx: &FilterContext<'_>,
    alias: &str,
    tx: &shamir_tx::TxContext,
) -> Result<CascadePlan, BatchError> {
    let mut mutations = Vec::new();
    let mut visited: shamir_collections::TFxSet<String> = shamir_collections::TFxSet::default();
    let mut dedup = MutationDedup::new();

    on_heap(|| {
        plan_cascade_recursive(
            resolver,
            parent_table_ref,
            parent_table,
            delete_where,
            ctx,
            alias,
            0,
            &mut mutations,
            &mut dedup,
            &mut visited,
            tx,
        )
    })
    .await?;

    Ok(CascadePlan { mutations })
}

/// One level of cascade recursion.
///
/// `depth` is the current recursion depth (0 = direct children of the
/// originally-deleted parent).  Exceeding [`CASCADE_DEPTH_LIMIT`] rejects
/// with `fk_cascade_depth`.
#[allow(clippy::too_many_arguments)]
async fn plan_cascade_recursive(
    resolver: &dyn BatchResolver,
    parent_table_ref: &TableRef,
    parent_table: &TableManager,
    delete_where: &Filter,
    ctx: &FilterContext<'_>,
    alias: &str,
    depth: usize,
    mutations: &mut Vec<PendingMutation>,
    dedup: &mut MutationDedup,
    visited: &mut shamir_collections::TFxSet<String>,
    tx: &shamir_tx::TxContext,
) -> Result<(), BatchError> {
    if depth >= CASCADE_DEPTH_LIMIT {
        return Err(BatchError::query_coded(
            alias,
            "fk_cascade_depth",
            format!(
                "cascade recursion exceeded depth limit ({CASCADE_DEPTH_LIMIT}); \
                 possible FK cycle"
            ),
        ));
    }

    // Per-path cycle guard: a table already on the *current* recursion path
    // means a genuine FK cycle (e.g. X→Y→X).  The [`CascadePathGuard`] removes
    // the entry on drop — whether this branch returns `Ok` or `Err` — so that
    // a descendant reachable via two distinct non-cyclic paths (a legal
    // diamond/DAG topology) is not mistaken for a cycle.  The depth limit
    // above is the secondary safety valve.
    let mut path_guard = CascadePathGuard::enter(visited, parent_table_ref.table.clone(), alias)?;

    // 1. Discover reverse-FK references with Cascade or SetNull.
    let action_refs = discover_action_refs(resolver, parent_table_ref).await?;
    if action_refs.is_empty() {
        return Ok(());
    }

    // 2. Group the cached membership refs by child table and resolve each
    //    child handle, re-deriving the NUMERIC FK declarations from the
    //    child's own schema (`local_fk_refs_for`). The cached name strings
    //    are never used as data — a never-interned child `FieldId` (cached
    //    as the `""` marker) still reaches the RI scan/barrier below via its
    //    schema-authoritative numeric ids.
    let mut by_table: shamir_collections::TFxMap<
        String,
        (crate::table::TableManager, Vec<LocalActionRef>),
    > = shamir_collections::TFxMap::default();
    for rref in &action_refs {
        let child_table_ref = TableRef::with_repo(&parent_table_ref.repo, &rref.child_table);
        let child_table =
            resolver
                .resolve(&child_table_ref)
                .await
                .map_err(|e| BatchError::QueryError {
                    alias: alias.to_string(),
                    message: format!(
                        "fk_actions: cannot resolve child table '{}': {e}",
                        rref.child_table
                    ),
                    code: Some("fk_actions".to_string()),
                })?;
        // Display labels now always resolve (numeric fallback), so there is
        // no richer-label upgrade pass: the first discovery per child group
        // seeds the refs.
        by_table.entry(rref.child_table.clone()).or_insert_with(|| {
            (
                child_table.clone(),
                local_action_refs(&child_table, &parent_table_ref.table, &rref.child_field),
            )
        });
    }

    // 3. Collect distinct parent ref_field values (numeric schema ids) from
    //    rows about to be deleted.
    let mut parent_ref_field_ids: Vec<u64> = by_table
        .values()
        .flat_map(|(_, refs)| refs.iter().map(|l| l.parent_ref_field))
        .collect();
    parent_ref_field_ids.sort_unstable();
    parent_ref_field_ids.dedup();

    let parent_values =
        collect_parent_values(parent_table, delete_where, ctx, &parent_ref_field_ids, tx)
            .await
            .map_err(|e| BatchError::QueryError {
                alias: alias.to_string(),
                message: format!("fk_actions: parent scan failed: {e}"),
                code: Some("fk_actions".to_string()),
            })?;

    if parent_values.values().all(|v| v.is_empty()) {
        return Ok(());
    }

    for (child_name, (child_table, refs)) in by_table {
        // Skip if none of this child's refs have a non-empty parent value set.
        let has_values = refs.iter().any(|l| {
            parent_values
                .get(&l.parent_ref_field)
                .is_some_and(|v| !v.is_empty())
        });
        if !has_values {
            continue;
        }

        // Build the probes for this child — full numeric child path + parent
        // value + declared action, taken verbatim from the child's own FK
        // declaration (`local_action_refs` — never truncated). Nested paths
        // (len > 1) are matched via the full `scalar_at(path)` scan fallback
        // only; the index fast-path below is gated on `path.len() == 1`.
        let mut probes: Vec<(&[u64], &QueryValue, FkAction)> = Vec::new();
        for l in &refs {
            if let Some(vals) = parent_values.get(&l.parent_ref_field) {
                for v in vals {
                    probes.push((l.child_path.as_slice(), v, l.on_delete));
                }
            }
        }
        if probes.is_empty() {
            continue;
        }
        let field_label = match refs.first() {
            Some(l) => id_path_label(&child_table, &l.label).await,
            None => continue,
        };

        // F-28 Step 5 (memo §2.4): do NOT `continue` here when
        // `probes` is empty for a *table with refs* (e.g. every probed
        // field was never interned — a brand-new/empty child table).
        // `list_stream_tx` below records the Serializable `TableScan`
        // predicate at CONSTRUCTION time, before it is even polled;
        // skipping the scan entirely would skip recording that predicate
        // too, silently reopening the cross-transaction race for exactly
        // the common case of a young child table. When `probes` is empty
        // the per-row match loop below is naturally a no-op (0
        // iterations), so running the scan costs a harmless full pass
        // with no matches — cheap insurance that keeps the SSI predicate
        // recorded either way.

        let mut cascade_ids: Vec<RecordId> = Vec::new();
        let mut setnull_ids: Vec<(RecordId, Vec<u64>)> = Vec::new();

        // F-40b (RI barrier): record this child-table scan at ENTRY,
        // regardless of isolation, so an EXPLICIT `Snapshot`-isolation
        // parent delete (which never populates `predicate_set`) still gets a
        // commit-time re-check via `pre_commit.rs` Phase 2-bis against
        // concurrent committers that touched this child table. Mirrors
        // `fk_restrict.rs::child_has_reference`'s recording exactly.
        //
        // Recorded BEFORE the index fast-path branch below so it fires
        // regardless of which sub-path executes — the F-40b mutual-
        // serialization guarantee holds whether the index fast-path
        // short-circuits the scan or the `list_stream_tx` fallback runs.
        tx.record_ri_barrier(child_table.table_token());

        // F-53c: index fast-path (mirrors `child_has_reference`'s index
        // lookup for RESTRICT). When every probe's FK path is SINGLE-SEGMENT
        // (a nested path's leading segment is not what the full
        // `scalar_at(path)` match tests — an index hit on the leading
        // segment would not imply a match at the nested path, so nested
        // probes always fall back to the tx-aware scan below) AND the
        // current tx has no staged writes against this child table, fetch
        // candidate RecordIds directly via `lookup_by_index` instead of
        // streaming + matching every row. The "no staged writes" gate is the
        // correctness boundary for CASCADE/SET NULL: the index reflects
        // committed state only, so staged inserts/updates/deletes
        // (invisible to the index) must be handled by the tx-aware scan
        // fallback below. RESTRICT can consult the staged overlay piecemeal
        // (it only needs a bool); CASCADE/SET NULL need the full ID set, so
        // the clean correctness line is "use the index only when there is
        // nothing staged to reconcile".
        let all_paths_single_segment = probes.iter().all(|p| p.0.len() == 1);
        let index_probes: Vec<(u64, &QueryValue)> = probes
            .iter()
            .filter(|p| p.0.len() == 1)
            .map(|(path, value, _)| (path[0], *value))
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
                    message: format!("fk_actions: child index lookup failed: {e}"),
                    code: Some("fk_actions".to_string()),
                })?
        } else {
            None
        };

        if let Some(candidate_ids) = fast_path {
            // Index-verified candidate set (committed-only; no staged writes
            // to reconcile). Re-read each candidate and run the SAME
            // probe-matching inner loop as the scan fallback (`classify_row`)
            // so action resolution (Cascade dominates SetNull) is identical
            // to the scan path — guaranteeing the same rows are affected
            // whether or not an index exists.
            for id in candidate_ids {
                let bytes = match child_table.read_one_tx_bytes(id, Some(tx)).await {
                    Ok(Some(b)) => b,
                    Ok(None) => continue,
                    Err(e) => {
                        return Err(BatchError::QueryError {
                            alias: alias.to_string(),
                            message: format!(
                                "fk_actions: child index fast-path re-read failed: {e}"
                            ),
                            code: Some("fk_actions".to_string()),
                        });
                    }
                };
                classify_row(
                    id,
                    bytes.as_ref(),
                    &probes,
                    &mut cascade_ids,
                    &mut setnull_ids,
                );
            }
        } else {
            // Fallback: full scan with field match. Tx-aware via
            // `list_stream_tx` (overlays this tx's own staged writes so a
            // staged insert/update/delete on the child table is correctly
            // reflected). `list_stream_tx` also records the Serializable
            // `TableScan` predicate at construction time — the RI-barrier
            // token recorded at ENTRY above is the path-agnostic safety net
            // (exactly as in `child_has_reference`).
            let batch_size = 1000;
            let stream = child_table.list_stream_tx(Some(tx), batch_size);
            futures::pin_mut!(stream);
            while let Some(batch_result) = stream.next().await {
                let batch = batch_result.map_err(|e| BatchError::QueryError {
                    alias: alias.to_string(),
                    message: format!("fk_actions: child scan failed: {e}"),
                    code: Some("fk_actions".to_string()),
                })?;
                for (id, cow) in batch {
                    let bytes: Bytes = cow_to_bytes(cow).map_err(|e| BatchError::QueryError {
                        alias: alias.to_string(),
                        message: format!("fk_actions: child scan serialize: {e}"),
                        code: Some("fk_actions".to_string()),
                    })?;
                    classify_row(
                        id,
                        bytes.as_ref(),
                        &probes,
                        &mut cascade_ids,
                        &mut setnull_ids,
                    );
                }
            }
        }

        // ── Record CASCADE deletes ──────────────────────────────────────
        // Dedup by (table, id): a row reachable via two cascade paths
        // (diamond/DAG topology) must be scheduled exactly once.
        for &id in &cascade_ids {
            if dedup.try_delete(&child_name, id) {
                mutations.push(PendingMutation::Delete {
                    table: child_table.clone(),
                    id,
                });
            }
        }

        // ── Record SET NULL updates ─────────────────────────────────────
        for (id, child_path) in &setnull_ids {
            // Enforce nullable at planning time (action-time check; the
            // engine-mirror schema is not reachable from the DDL bind path).
            // The leaf segment is the scalar field validators describe; for
            // a flat path this is the leading segment.
            let leaf_field = child_path.last().copied().unwrap_or(0);
            if !field_is_nullable(&child_table, leaf_field).await {
                return Err(BatchError::query_coded(
                    alias,
                    "set_null_requires_nullable",
                    format!(
                        "SET NULL FK on '{}.{}' requires a nullable field",
                        child_table.name(),
                        field_label
                    ),
                ));
            }
            // Dedup by row identity: skip if already scheduled (deleted or
            // nulled via another cascade path).
            if dedup.try_set_null(&child_name, *id, child_path) {
                mutations.push(PendingMutation::SetNull {
                    table: child_table.clone(),
                    id: *id,
                    child_path: child_path.clone(),
                    field_label: field_label.to_string(),
                });
            }
        }

        // ── Recurse for grandchildren (Cascade only) ────────────────────
        // The cascaded child rows may themselves be parents.  Discover their
        // ref_field values and recurse.  We pass the child table as the new
        // parent, with a filter that matches the cascaded row IDs.
        if !cascade_ids.is_empty() {
            // Build a filter that matches the cascaded rows by their IDs.
            // We use the table's primary key — but we don't know its name.
            // Instead, we pass the specific IDs via a dedicated path.
            let next = TableRef::with_repo(&parent_table_ref.repo, &child_name);
            on_heap(|| {
                plan_cascade_for_ids(
                    resolver,
                    &next,
                    &child_table,
                    &cascade_ids,
                    alias,
                    depth + 1,
                    mutations,
                    dedup,
                    path_guard.visited_mut(),
                    tx,
                )
            })
            .await?;
        }
    }

    Ok(())
}

/// Recurse into grandchildren for a set of specific cascaded child row IDs.
#[allow(clippy::too_many_arguments)]
async fn plan_cascade_for_ids(
    resolver: &dyn BatchResolver,
    parent_table_ref: &TableRef,
    parent_table: &TableManager,
    parent_ids: &[RecordId],
    alias: &str,
    depth: usize,
    mutations: &mut Vec<PendingMutation>,
    dedup: &mut MutationDedup,
    visited: &mut shamir_collections::TFxSet<String>,
    tx: &shamir_tx::TxContext,
) -> Result<(), BatchError> {
    if depth >= CASCADE_DEPTH_LIMIT {
        return Err(BatchError::query_coded(
            alias,
            "fk_cascade_depth",
            format!(
                "cascade recursion exceeded depth limit ({CASCADE_DEPTH_LIMIT}); \
                 possible FK cycle"
            ),
        ));
    }

    // Per-path cycle guard: see plan_cascade_recursive.
    let mut path_guard = CascadePathGuard::enter(visited, parent_table_ref.table.clone(), alias)?;

    let action_refs = discover_action_refs(resolver, parent_table_ref).await?;
    if action_refs.is_empty() {
        return Ok(());
    }

    // Group the cached membership refs by grandchild table, resolving each
    // handle and re-deriving the NUMERIC FK declarations from the child's
    // own schema (mirrors `plan_cascade_recursive` above — cached name
    // strings are never used as data).
    let mut by_table: shamir_collections::TFxMap<
        String,
        (crate::table::TableManager, Vec<LocalActionRef>),
    > = shamir_collections::TFxMap::default();
    for rref in &action_refs {
        let child_table_ref = TableRef::with_repo(&parent_table_ref.repo, &rref.child_table);
        let child_table =
            resolver
                .resolve(&child_table_ref)
                .await
                .map_err(|e| BatchError::QueryError {
                    alias: alias.to_string(),
                    message: format!(
                        "fk_actions: cannot resolve grandchild table '{}': {e}",
                        rref.child_table
                    ),
                    code: Some("fk_actions".to_string()),
                })?;
        // Display labels now always resolve (numeric fallback), so there is
        // no richer-label upgrade pass: the first discovery per child group
        // seeds the refs.
        by_table.entry(rref.child_table.clone()).or_insert_with(|| {
            (
                child_table.clone(),
                local_action_refs(&child_table, &parent_table_ref.table, &rref.child_field),
            )
        });
    }

    // Collect parent ref_field values (numeric schema ids) from the specific
    // cascaded rows. Deduped (`TFxSet`, not `Vec`): several cascaded rows can
    // share the same ref_field value, and a duplicated value would otherwise
    // turn into a duplicated probe fed to `classify_row` for every
    // grandchild row scanned below.
    let mut parent_ref_field_ids: Vec<u64> = by_table
        .values()
        .flat_map(|(_, refs)| refs.iter().map(|l| l.parent_ref_field))
        .collect();
    parent_ref_field_ids.sort_unstable();
    parent_ref_field_ids.dedup();

    let mut parent_values: shamir_collections::TFxMap<u64, shamir_collections::TFxSet<QueryValue>> =
        shamir_collections::TFxMap::default();
    for &f in &parent_ref_field_ids {
        parent_values.insert(f, shamir_collections::TFxSet::default());
    }

    for id in parent_ids {
        let bytes = match parent_table.read_one_tx_bytes(*id, Some(tx)).await {
            Ok(Some(b)) => b,
            Ok(None) => continue,
            Err(e) => {
                return Err(BatchError::QueryError {
                    alias: alias.to_string(),
                    message: format!(
                        "fk_actions: grandchild ref_field collection re-read failed: {e}"
                    ),
                    code: Some("fk_actions".to_string()),
                });
            }
        };
        for &field_id in &parent_ref_field_ids {
            let key = shamir_types::core::interner::InternerKey::new(field_id);
            let path = std::slice::from_ref(&key);
            // Decode-corrupt cascaded row: fail closed instead of
            // silently dropping this row's value from the grandchild
            // discovery set (decode-error twin of the F-65/#891
            // read-error fix — see `extract_ref_field_value`'s doc).
            let qv = extract_ref_field_value(&bytes, path).map_err(|e| BatchError::QueryError {
                alias: alias.to_string(),
                message: format!("fk_actions: grandchild ref_field decode failed: {e}"),
                code: Some("fk_actions".to_string()),
            })?;
            if let Some(qv) = qv {
                #[expect(
                    clippy::unwrap_used,
                    reason = "guard: parent_values is initialized for every parent_ref_field"
                )]
                parent_values.get_mut(&field_id).unwrap().insert(qv);
            }
        }
    }

    if parent_values.values().all(|v| v.is_empty()) {
        return Ok(());
    }

    for (child_name, (child_table, refs)) in by_table {
        let has_values = refs.iter().any(|l| {
            parent_values
                .get(&l.parent_ref_field)
                .is_some_and(|v| !v.is_empty())
        });
        if !has_values {
            continue;
        }

        // Build probes for this grandchild (full numeric probe paths — see
        // `plan_cascade_recursive`; nested paths never truncated).
        let mut probes: Vec<(&[u64], &QueryValue, FkAction)> = Vec::new();
        for l in &refs {
            if let Some(vals) = parent_values.get(&l.parent_ref_field) {
                for v in vals {
                    probes.push((l.child_path.as_slice(), v, l.on_delete));
                }
            }
        }
        if probes.is_empty() {
            continue;
        }
        let field_label = match refs.first() {
            Some(l) => id_path_label(&child_table, &l.label).await,
            None => continue,
        };

        let mut gc_cascade_ids: Vec<RecordId> = Vec::new();
        let mut gc_setnull_ids: Vec<(RecordId, Vec<u64>)> = Vec::new();

        // F-40b (RI barrier): record this grandchild-table scan at ENTRY,
        // regardless of isolation — same recording as the direct-child scan
        // in `plan_cascade_recursive` above, closing the cross-transaction
        // race for the explicit-Snapshot path at this recursion level too.
        // Recorded BEFORE the index fast-path branch below so it fires
        // regardless of which sub-path executes (mirrors
        // `child_has_reference`'s entry-time ordering exactly).
        tx.record_ri_barrier(child_table.table_token());

        // F-53c: index fast-path — same shape as the direct-child scan in
        // `plan_cascade_recursive` above (see that site's comment for the
        // rationale). See `index_candidate_ids`'s doc for the ordering
        // contract (RI barrier must already be recorded).
        let all_paths_single_segment = probes.iter().all(|p| p.0.len() == 1);
        let index_probes: Vec<(u64, &QueryValue)> = probes
            .iter()
            .filter(|p| p.0.len() == 1)
            .map(|(path, value, _)| (path[0], *value))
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
                    message: format!("fk_actions: grandchild index lookup failed: {e}"),
                    code: Some("fk_actions".to_string()),
                })?
        } else {
            None
        };

        if let Some(candidate_ids) = fast_path {
            for id in candidate_ids {
                let bytes = match child_table.read_one_tx_bytes(id, Some(tx)).await {
                    Ok(Some(b)) => b,
                    Ok(None) => continue,
                    Err(e) => {
                        return Err(BatchError::QueryError {
                            alias: alias.to_string(),
                            message: format!(
                                "fk_actions: grandchild index fast-path re-read failed: {e}"
                            ),
                            code: Some("fk_actions".to_string()),
                        });
                    }
                };
                classify_row(
                    id,
                    bytes.as_ref(),
                    &probes,
                    &mut gc_cascade_ids,
                    &mut gc_setnull_ids,
                );
            }
        } else {
            let batch_size = 1000;
            let stream = child_table.list_stream_tx(Some(tx), batch_size);
            futures::pin_mut!(stream);
            while let Some(batch_result) = stream.next().await {
                let batch = batch_result.map_err(|e| BatchError::QueryError {
                    alias: alias.to_string(),
                    message: format!("fk_actions: grandchild scan failed: {e}"),
                    code: Some("fk_actions".to_string()),
                })?;
                for (id, cow) in batch {
                    let bytes: Bytes = cow_to_bytes(cow).map_err(|e| BatchError::QueryError {
                        alias: alias.to_string(),
                        message: format!("fk_actions: grandchild scan serialize: {e}"),
                        code: Some("fk_actions".to_string()),
                    })?;
                    classify_row(
                        id,
                        bytes.as_ref(),
                        &probes,
                        &mut gc_cascade_ids,
                        &mut gc_setnull_ids,
                    );
                }
            }
        }

        for &id in &gc_cascade_ids {
            if dedup.try_delete(&child_name, id) {
                mutations.push(PendingMutation::Delete {
                    table: child_table.clone(),
                    id,
                });
            }
        }
        for (id, child_path) in &gc_setnull_ids {
            // Leaf segment is the scalar field validators describe; flat
            // path → leading segment.
            let leaf_field = child_path.last().copied().unwrap_or(0);
            if !field_is_nullable(&child_table, leaf_field).await {
                return Err(BatchError::query_coded(
                    alias,
                    "set_null_requires_nullable",
                    format!(
                        "SET NULL FK on '{}.{}' requires a nullable field",
                        child_table.name(),
                        field_label
                    ),
                ));
            }
            if dedup.try_set_null(&child_name, *id, child_path) {
                mutations.push(PendingMutation::SetNull {
                    table: child_table.clone(),
                    id: *id,
                    child_path: child_path.clone(),
                    field_label: field_label.to_string(),
                });
            }
        }

        // Recurse deeper if there are cascaded grandchildren.
        if !gc_cascade_ids.is_empty() {
            let next = TableRef::with_repo(&parent_table_ref.repo, &child_name);
            on_heap(|| {
                plan_cascade_for_ids(
                    resolver,
                    &next,
                    &child_table,
                    &gc_cascade_ids,
                    alias,
                    depth + 1,
                    mutations,
                    dedup,
                    path_guard.visited_mut(),
                    tx,
                )
            })
            .await?;
        }
    }

    Ok(())
}
