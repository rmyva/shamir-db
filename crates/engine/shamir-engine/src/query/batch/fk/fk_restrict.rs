//! Phase D.1 — `ON DELETE RESTRICT` gate for the batch delete path.
//!
//! Before a `BatchOp::Delete` dispatches to `execute_delete_tx`, this gate
//! checks whether any child table has a foreign-key constraint referencing the
//! parent table being deleted from with `on_delete = Restrict`.  If a child
//! row still references one of the parent rows about to be deleted, the
//! operation is rejected with `fk_restrict`.
//!
//! ## TOCTOU caveat
//!
//! F-28 Step 2 closes the **in-tx** read-your-own-writes gap (D1): the row
//! probes below (`collect_parent_values`, `any_child_references`) read via
//! `TableManager::list_stream_tx(Some(tx), ..)`, which overlays the calling
//! transaction's own staged writes on top of the committed stream — a
//! staged-but-uncommitted delete of a child row is hidden, a staged insert is
//! injected. This closes the deterministic bug where a transactional
//! `[delete child; delete parent]` batch under `on_delete = Restrict` was
//! wrongly rejected because the check saw the child as still committed.
//!
//! ## Cross-transaction race — CLOSED (F-28 Step 5, S3-C)
//!
//! The **cross-transaction** race — a genuinely concurrent OTHER transaction
//! inserting a new child reference between this check and the eventual
//! commit of the parent delete — is now closed via targeted Serializable
//! isolation + SSI footprint widening (S3-C, decided in the Step 3 spike,
//! `docs/dev-artifacts/research/f28-s3-mechanism-decision.md`):
//!
//! - **Parent side**: `query_runner.rs`'s implicit DELETE arm checks
//!   `FkReverseCache::is_fk_parent_with_delete_action` and opens the implicit tx as
//!   `Serializable` (instead of `Snapshot`) when this table is an FK parent
//!   with a non-`NoAction` `on_delete` action. Under Serializable,
//!   `any_child_references`'s `list_stream_tx` call above records a real
//!   `PredicateDep::TableScan` — including when the field id can't be
//!   resolved (the scan still runs; see that function's doc).
//! - **Child side**: the engine's insert/update/set staging path
//!   (`query_runner.rs`'s `require_footprint_if_fk_child`) calls
//!   `tx.require_footprint_for` on any write into a table flagged as an FK
//!   child, regardless of that writer's OWN isolation level — so a plain
//!   Snapshot insert into the child table still publishes a footprint the
//!   Serializable delete's Phase 2-bis phantom check can conflict against.
//!
//! With both sides wired, the race resolves to: the racing insert commits
//! first and the delete's commit aborts with `PhantomConflict` (surfaced as
//! `tx_conflict`, with a bounded internal retry for the common
//! already-resolved case — see `query_runner.rs`'s `retry_on_tx_conflict`);
//! or the delete's own check/commit wins the race and the insert (if it
//! runs after) observes the parent already gone. Neither interleaving can
//! leave "delete succeeded AND a dangling child reference exists" — see
//! `crates/engine/shamir-engine/src/query/batch/tests/fk_race_closure_tests.rs`
//! for the deterministic end-to-end proof.
//!
//! Residual scope: this closes the race for the **implicit** (autocommit)
//! delete path, which is where F-28's brief scoped the fix. An EXPLICIT
//! transaction that stays Snapshot for its own reasons does not get an
//! automatic upgrade here — a caller wanting Serializable protection for an
//! explicit tx opens it as `Serializable` itself (`begin_tx`), which this
//! same machinery already protects once wired.

use bytes::Bytes;
use futures::StreamExt;

use shamir_query_types::admin::FkAction;
use shamir_query_types::batch::BatchError;
use shamir_query_types::filter::Filter;
use shamir_types::record_view::{scalar_ref_numeric_eq, RecordRef, RecordView, ScalarRef};
use shamir_types::types::numeric_key::numeric_eq_values;
use shamir_types::types::value::{InnerValue, QueryValue};

use super::local_fk_refs::{id_path_label, local_fk_refs_for, LocalFkRef};
use super::reverse_fk_scan::build_reverse_fk_entries;
use crate::query::batch::BatchResolver;
use crate::query::filter::{compile_filter, FilterContext, FilterNode};
use crate::query::TableRef;
use crate::repo::fk_reverse_cache::ReverseFkEntry;
use crate::table::record_cow::RecordCow;
use crate::table::TableManager;

/// Pre-delete RESTRICT gate.
///
/// Scans the repo for child tables whose schema declares a foreign key
/// referencing `parent_table` with `on_delete = Restrict`.  If any child row
/// still references a parent row matched by the delete's `where_clause`, the
/// delete is rejected.
///
/// Returns `Ok(())` to proceed with the delete, or `Err(BatchError)` to reject.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn check_fk_restrict(
    resolver: &dyn BatchResolver,
    parent_table_ref: &TableRef,
    parent_table: &TableManager,
    delete_where: &Filter,
    ctx: &FilterContext<'_>,
    alias: &str,
    tx: &shamir_tx::TxContext,
) -> Result<(), BatchError> {
    // 1. Discover reverse-FK references with Restrict.
    let restrict_refs = discover_restrict_refs(resolver, parent_table_ref).await?;
    if restrict_refs.is_empty() {
        return Ok(());
    }

    // 1b. Resolve each cached child table and re-derive the NUMERIC FK
    //     declarations from the child's own schema (`local_fk_refs_for`).
    //     The cached name strings are never used as data — a never-interned
    //     child `FieldId` (cached as the `""` marker) still reaches the RI
    //     scan/barrier below via its schema-authoritative numeric path.
    let mut local_refs: Vec<(String, LocalFkRef)> = Vec::new();
    let mut child_tables: shamir_collections::TFxMap<String, crate::table::TableManager> =
        shamir_collections::TFxMap::default();
    for rref in &restrict_refs {
        let child_table_ref = TableRef::with_repo(&parent_table_ref.repo, &rref.child_table);
        let child_table =
            resolver
                .resolve(&child_table_ref)
                .await
                .map_err(|e| BatchError::QueryError {
                    alias: alias.to_string(),
                    message: format!(
                        "fk_restrict: cannot resolve child table '{}': {e}",
                        rref.child_table
                    ),
                    code: Some("fk_restrict".to_string()),
                })?;
        for lref in local_fk_refs_for(&child_table, &parent_table_ref.table)
            .into_iter()
            .filter(|l| l.on_delete == FkAction::Restrict)
        {
            child_tables
                .entry(rref.child_table.clone())
                .or_insert(child_table.clone());
            local_refs.push((rref.child_table.clone(), lref));
        }
    }
    if local_refs.is_empty() {
        return Ok(());
    }

    // 2. Collect the parent ref_field values from rows about to be deleted,
    //    keyed by the NUMERIC schema `ref_field` id (no name round-trip).
    let mut parent_ref_field_ids: Vec<u64> =
        local_refs.iter().map(|(_, r)| r.parent_ref_field).collect();
    parent_ref_field_ids.sort_unstable();
    parent_ref_field_ids.dedup();

    let parent_values =
        collect_parent_values(parent_table, delete_where, ctx, &parent_ref_field_ids, tx)
            .await
            .map_err(|e| {
                if crate::query::batch::exec_scope::is_request_cancelled(&e) {
                    return BatchError::Cancelled;
                }
                BatchError::QueryError {
                    alias: alias.to_string(),
                    message: format!("fk_restrict: parent scan failed: {e}"),
                    code: Some("fk_restrict".to_string()),
                }
            })?;

    if parent_values.is_empty() {
        return Ok(());
    }

    // 3. For each numeric restrict ref, run ONE pass over the child table
    //    testing every row's FK field against the whole (deduped) parent
    //    value set — see `any_child_references`'s doc.
    for (child_name, lref) in &local_refs {
        let values_for_field = match parent_values.get(&lref.parent_ref_field) {
            Some(v) if !v.is_empty() => v,
            _ => continue,
        };

        let child_field_path: Vec<shamir_types::core::interner::InternerKey> = lref
            .child_path
            .iter()
            .map(|&seg| shamir_types::core::interner::InternerKey::new(seg))
            .collect();
        let Some(child_table) = child_tables.get(child_name) else {
            continue;
        };

        let values: Vec<&QueryValue> = values_for_field.iter().collect();
        let exists = any_child_references(child_table, &child_field_path, &values, tx)
            .await
            .map_err(|e| {
                if crate::query::batch::exec_scope::is_request_cancelled(&e) {
                    return BatchError::Cancelled;
                }
                BatchError::QueryError {
                    alias: alias.to_string(),
                    message: format!("fk_restrict: child scan failed: {e}"),
                    code: Some("fk_restrict".to_string()),
                }
            })?;

        if exists {
            // Display label: resolved through the child table's interner
            // (numeric fallback for a never-interned child field — the
            // numeric ids above, not this label, drive the actual check).
            let label = match restrict_refs.iter().find(|r| r.child_table == *child_name) {
                Some(r) => id_path_label(child_table, &r.child_field).await,
                None => "<unpublished field>".to_string(),
            };
            return Err(BatchError::query_coded(
                alias,
                "fk_restrict",
                format!(
                    "cannot delete from '{}': row is still referenced by '{}.{}'",
                    parent_table_ref.table, child_name, label,
                ),
            ));
        }
    }

    Ok(())
}

/// Discover all child tables in the repo that have a FK pointing at
/// `parent_table` with `on_delete = Restrict`.
///
/// F-28 Step 4 (#831): reads through the repo's cached reverse-FK map
/// (`RepoCore::fk_reverse_cache`) instead of re-running the O(tables)
/// `collect_fk_refs()` scan on every call — a cache miss (never built, or
/// invalidated by a schema mutation since the last build) pays that scan
/// exactly once and seeds every parent table's entry in the repo, not just
/// this one.
async fn discover_restrict_refs(
    resolver: &dyn BatchResolver,
    parent_table_ref: &TableRef,
) -> Result<Vec<ReverseFkEntry>, BatchError> {
    let repo = resolver
        .resolve_repo(&parent_table_ref.repo)
        .await
        .map_err(|e| BatchError::QueryError {
            alias: String::new(),
            message: format!("fk_restrict: resolve_repo({}): {e}", parent_table_ref.repo),
            code: Some("fk_restrict".to_string()),
        })?;

    let repo_name = parent_table_ref.repo.clone();
    let all_for_parent = repo
        .fk_reverse_cache()
        .get_or_build_snapshot(|| {
            // F-36: `Fn` (re-callable) build closure so a
            // generation-mismatched scan can retry under the same
            // single-flight lock. Clone `repo_name` per call.
            let repo_name = repo_name.clone();
            async move { build_reverse_fk_entries(resolver, &repo_name).await }
        })
        .await
        .map_err(|e| BatchError::QueryError {
            alias: String::new(),
            message: format!("fk_restrict: reverse-FK scan failed: {e}"),
            code: Some("fk_restrict".to_string()),
        })?
        .by_parent(&parent_table_ref.table);

    Ok(all_for_parent
        .iter()
        .filter(|e| e.on_delete == FkAction::Restrict)
        .cloned()
        .collect())
}

/// Scan the parent table for rows matching `where_clause` and extract the
/// DISTINCT values of the given numeric `ref_field` ids.
///
/// Returns a map: `ref_field_id -> TFxSet<QueryValue>` — deduped, so that many
/// matched parent rows sharing the same ref_field value collapse to one
/// downstream probe instead of one per row (previously this pushed every
/// matched row's value into a `Vec`, including duplicates, despite the doc
/// claiming "distinct values").
///
/// The ids come straight from the child schema's FK declarations
/// (`local_fk_refs_for`) — no name→id interner resolution is performed here,
/// so a schema-authoritative id that is not interned is still extracted by
/// its numeric key (a never-interned id simply matches no stored rows).
async fn collect_parent_values(
    table: &TableManager,
    where_clause: &Filter,
    ctx: &FilterContext<'_>,
    ref_field_ids: &[u64],
    tx: &shamir_tx::TxContext,
) -> shamir_storage::error::DbResult<
    shamir_collections::TFxMap<u64, shamir_collections::TFxSet<QueryValue>>,
> {
    let interner = table.interner().get().await?;
    let callback = compile_filter(where_clause, interner);
    let batch_size = 1000;

    let mut result: shamir_collections::TFxMap<u64, shamir_collections::TFxSet<QueryValue>> =
        shamir_collections::TFxMap::default();
    for &field_id in ref_field_ids {
        result.insert(field_id, shamir_collections::TFxSet::default());
    }

    // F-28 Step 2: tx-aware scan — overlays this tx's own staged writes so a
    // parent row deleted/updated EARLIER in the same tx is correctly hidden/
    // reflected (read-your-own-writes), closing D1 for this probe.
    let stream = table.list_stream_tx(Some(tx), batch_size);
    futures::pin_mut!(stream);
    while let Some(batch_result) = stream.next().await {
        let batch = batch_result?;
        for (_id, cow) in batch {
            let bytes: Bytes = cow_to_bytes(cow)?;

            if !filter_matches(&bytes, &callback, ctx)? {
                continue;
            }

            // Extract the ref_field values from the matched row.
            for &field_id in ref_field_ids {
                let key = shamir_types::core::interner::InternerKey::new(field_id);
                let path = std::slice::from_ref(&key);
                // Decode-corrupt row: fail closed instead of silently
                // dropping this row's value from the RESTRICT candidate
                // set (decode-error twin of the F-65/#891 read-error
                // fix — see `extract_ref_field_value`'s doc).
                if let Some(qv) = extract_ref_field_value(&bytes, path)? {
                    #[expect(
                        clippy::unwrap_used,
                        reason = "guard: result is initialized for every ref_field before this scan"
                    )]
                    result.get_mut(&field_id).unwrap().insert(qv);
                }
            }
        }
    }

    Ok(result)
}

/// Decode a row's bytes (`RecordView`, falling back to `InnerValue` for
/// non-map records — same two-step decode `record_field_matches_by_id`
/// uses) and extract the scalar at `path` as an owned `QueryValue`.
///
/// Returns `Ok(None)` when the record decodes fine but the field is absent
/// at `path` — a legitimate "this row doesn't have that field" outcome, not
/// corruption. Returns `Err(DbError::Codec)` when the value body cannot be
/// decoded: a genuinely corrupt parent row must abort the RESTRICT scan,
/// not be silently dropped from the candidate value set — the decode-error
/// twin of the F-65/#891 read-error fail-closed fix (see
/// `fk_indexed_action_read_error_tests.rs`).
fn extract_ref_field_value(
    bytes: &Bytes,
    path: &[shamir_types::core::interner::InternerKey],
) -> shamir_storage::error::DbResult<Option<QueryValue>> {
    // Numeric-path parity (F-65 twin): `scalar_at` deliberately yields `None`
    // for `Big`/`Dec` leaves, which silently dropped stored Big parent keys
    // from the RESTRICT candidate set. `materialize_at` yields an owned
    // `InnerValue` for exactly those leaves (see `RecordRef::materialize_at`),
    // so extract through it and convert every supported scalar variant —
    // including `Big` and `Dec` — to an exact `QueryValue`. The FULL path is
    // materialized (never truncated to the leading segment), and a corrupt
    // row still fails closed below.
    if let Ok(view) = RecordView::new(bytes) {
        view.get_with_err(path[0].clone())
            .map_err(|error| shamir_storage::error::DbError::Codec(error.to_string()))?;
        return Ok(view
            .materialize_at(path)
            .and_then(|leaf| inner_value_scalar_to_qv(&leaf)));
    }
    let tree = InnerValue::from_bytes(bytes.clone()).map_err(|e| {
        shamir_storage::error::DbError::Codec(format!("fk_restrict: parent row decode failed: {e}"))
    })?;
    Ok(tree
        .materialize_at(path)
        .and_then(|leaf| inner_value_scalar_to_qv(&leaf)))
}

/// Convert a materialized `InnerValue` scalar leaf (including `Big`/`Dec`,
/// which `scalar_at` deliberately maps to `None`) to an exact `QueryValue`.
/// Containers and non-scalar variants return `None`.
fn inner_value_scalar_to_qv(leaf: &InnerValue) -> Option<QueryValue> {
    match leaf {
        InnerValue::Null => Some(QueryValue::Null),
        InnerValue::Bool(b) => Some(QueryValue::Bool(*b)),
        InnerValue::Int(i) => Some(QueryValue::Int(*i)),
        InnerValue::F64(f) => Some(QueryValue::F64(*f)),
        InnerValue::Str(s) => Some(QueryValue::Str(s.clone())),
        InnerValue::Bin(b) => Some(QueryValue::Bin(b.clone())),
        InnerValue::Dec(d) => Some(QueryValue::Dec(*d)),
        InnerValue::Big(b) => Some(QueryValue::Big(b.clone())),
        _ => None,
    }
}

/// Check whether any row in `child_table` has the field at numeric
/// `field_path` equal to ANY member of `values` — a single pass over the
/// child table testing the whole (deduped) parent-value set.
///
/// `field_path` carries schema-authoritative `FieldId` segments (from the
/// child's own FK declaration via `local_fk_refs_for`) — never a name, so a
/// never-interned child field still reaches the RI scan/barrier below and is
/// matched by its numeric key.
///
/// Replaces the previous per-value `child_has_reference`, which was called
/// once PER parent value from `check_fk_restrict` and, whenever the field
/// lacked a supporting index, ran a full `list_stream_tx` scan of the child
/// table EVERY time — O(distinct values × child-table size) instead of
/// O(child-table size). The per-value INDEXED lookup path is unchanged in
/// shape (one `lookup_by_index` call per value — already O(log n) each, not
/// the fan-out this fixes); only the no-index fallback collapses to exactly
/// one scan, and each scanned row is decoded exactly once and tested against
/// every value instead of being independently re-scanned-and-decoded once
/// per value.
///
/// Mirrors `ValidatorDb::exists_in_table` semantics: index lookup if covered,
/// else full scan with field match — PLUS (F-28 Step 2) a staged-overlay
/// probe of this tx's own `write_set` for the child table, since a
/// staged-but-not-yet-committed insert/update is never reflected in the index
/// (indexing happens at commit) and the fallback scan below is already
/// tx-aware via `list_stream_tx`.
async fn any_child_references(
    table: &TableManager,
    field_path: &[shamir_types::core::interner::InternerKey],
    values: &[&QueryValue],
    tx: &shamir_tx::TxContext,
) -> shamir_storage::error::DbResult<bool> {
    // F-28 Step 2 note: the field ids come from the child table's own schema
    // (`local_fk_refs_for`), not from a name→id lookup, so the old layered
    // base+overlay resolution is unnecessary here — a schema id is valid
    // regardless of when (or whether) its name was interned.
    //
    // Lane-D: the child-table scan stream — and its Serializable
    // `TableScan` predicate, recorded synchronously at construction inside
    // `list_stream_tx` — is constructed BEFORE the field-id lookup below and
    // before the RI barrier, so the predicate is registered, and observable,
    // independently of the barrier, including on the never-interned-field
    // bail-out and the index fast-path early return.
    let batch_size = 1000;
    let stream = table.list_stream_tx(Some(tx), batch_size);

    // F-28 Step 2: the probe ids come straight from the child schema's FK
    // declaration (`local_fk_refs_for`), not from a name lookup, so the old
    // base+overlay interner resolution is unnecessary here — a schema
    // `FieldId` is valid regardless of when (or whether) its name was
    // interned.
    //
    // Derived BEFORE the RI barrier below (still after the scan-stream
    // construction, which keeps the predicate registration separately
    // observable ahead of everything else).
    let Some(lead_key) = field_path.first() else {
        return Ok(false);
    };

    // F-40b (RI barrier): record this child-table scan REGARDLESS of
    // isolation, so an EXPLICIT `Snapshot`-isolation parent delete — which
    // never records a Serializable `predicate_set` entry — still gets a
    // commit-time re-check (`pre_commit.rs` Phase 2-bis) against concurrent
    // committers that touched this child table. This closes the
    // cross-transaction FK TOCTOU race for the explicit-Snapshot path.
    // Recorded after the predicate registration AND the field-id derivation
    // above, but NOT gated on resolvability: a never-interned schema id here
    // is a legitimate unpublished field, and skipping the barrier
    // would let a concurrent re-interning insert commit a dangling child
    // reference on the explicit-Snapshot path.
    tx.record_ri_barrier(table.table_token());

    // Fast path: one `lookup_by_index` call per value (only meaningful for a
    // base id — an overlay-only id was never indexed and never will be
    // pre-commit). Falls through to the single full-scan fallback below the
    // moment ANY value can't be resolved via the index — matching the old
    // per-value function's per-call behavior exactly (each value either
    // fully resolves via the index, or the scan below re-checks it).
    // Parity guard: the fast path below probes the index for the LEADING
    // segment only, while the scan fallback checks `scalar_at(field_path)` —
    // the full path. For a nested child FK path, a leading-segment index hit
    // would not imply a match at the full nested path, so only attempt the
    // index fast-path when `field_path` is a single segment; nested paths
    // fall through to the full numeric scan (barrier and staged behavior
    // above are unaffected).
    let idx_name = if field_path.len() == 1 {
        table.find_single_field_index(&[lead_key.id()])
    } else {
        None
    };
    if let Some(idx_name) = idx_name {
        let mut index_conclusive = true;
        for &value in values {
            let Some(inner_value) = qv_scalar_to_inner(value) else {
                index_conclusive = false;
                break;
            };
            // P0-3a (#1011): `None` = DROP in its drain→sweep window —
            // the index is momentarily unusable, so fall through to the
            // full scan below instead of treating it as "no match"
            // (which would wrongly let a RESTRICT-violating child row
            // pass).
            match table
                .index_manager_ref()
                .lookup_by_index(idx_name, std::slice::from_ref(&inner_value))
                .await?
            {
                Some(ids) => {
                    if !ids.is_empty() {
                        return Ok(true);
                    }
                    // Index says no match — authoritative for the
                    // COMMITTED store, but cannot rule out a same-tx
                    // staged insert/update (never in the index until
                    // commit). Mirrors `ValidatorDb::exists_in_table`'s
                    // staged-overlay fallback.
                    if staged_field_matches(tx, table.table_token(), lead_key, value)? {
                        return Ok(true);
                    }
                }
                None => {
                    index_conclusive = false;
                    break;
                }
            }
        }
        if index_conclusive {
            return Ok(false);
        }
        // else: fall through to the full scan for correctness (it
        // harmlessly re-checks any value already ruled out via index).
    }

    // Fallback: ONE full scan with field match against the WHOLE `values`
    // set — each row is decoded exactly once and tested against every value,
    // instead of once per value (closes both the fan-out scan AND the
    // redundant per-probe re-decode). Tx-aware: overlays this tx's own
    // staged writes so a staged insert/update/delete on the child table is
    // correctly reflected (read-your-own-writes, closing D1 for this probe).
    //
    // F-28 Step 5 (memo §2.4): the `list_stream_tx` construction above MUST
    // be unconditional — the schema `FieldId` above is always available
    // (never-interned or not) — because it records the Serializable
    // `TableScan` predicate at CONSTRUCTION time
    // (before the stream is even polled; see `TableManager::list_stream_tx`).
    futures::pin_mut!(stream);
    while let Some(batch_result) = stream.next().await {
        let batch = batch_result?;
        for (_, cow) in batch {
            let bytes: Bytes = cow_to_bytes(cow)?;
            if record_field_matches_any_by_id(bytes.as_ref(), field_path, values)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// F-28 Step 2: does this tx's own staged (uncommitted) write_set for
/// `target_token` contain a row where `field_id == value`? Mirrors
/// `ValidatorDb::staged_field_matches` — needed here because the index
/// fast-path never sees a staged-but-uncommitted insert (indexing happens at
/// commit only).
fn staged_field_matches(
    tx: &shamir_tx::TxContext,
    target_token: u64,
    field_id: &shamir_types::core::interner::InternerKey,
    value: &QueryValue,
) -> shamir_storage::error::DbResult<bool> {
    let Some(staging) = tx.write_set.get(&target_token) else {
        return Ok(false);
    };
    // The field index narrows staged candidates; exact recheck preserves semantics.
    for (_, bytes) in staging.probe_field(field_id, value) {
        if record_field_matches_by_id(bytes.as_ref(), field_id, value)? {
            return Ok(true);
        }
    }
    Ok(false)
}

// ── Helpers ──────────────────────────────────────────────────────────────────

fn cow_to_bytes(cow: RecordCow) -> shamir_storage::error::DbResult<Bytes> {
    match cow {
        RecordCow::Borrowed(b) => Ok(b),
        RecordCow::Owned(tree) => tree.to_bytes().map_err(|e| {
            shamir_storage::error::DbError::Codec(format!("fk_restrict scan serialize: {e}"))
        }),
    }
}

fn filter_matches(
    bytes: &Bytes,
    callback: &FilterNode,
    ctx: &FilterContext<'_>,
) -> shamir_storage::error::DbResult<bool> {
    match InnerValue::from_bytes(bytes.clone()) {
        Ok(tree) => Ok(callback.matches(&tree, ctx)),
        Err(error) => Err(shamir_storage::error::DbError::Codec(format!(
            "fk_restrict row decode failed: {error}"
        ))),
    }
}

fn qv_scalar_to_inner(qv: &QueryValue) -> Option<InnerValue> {
    match qv {
        QueryValue::Null => Some(InnerValue::Null),
        QueryValue::Bool(b) => Some(InnerValue::Bool(*b)),
        QueryValue::Int(i) => Some(InnerValue::Int(*i)),
        QueryValue::F64(f) => Some(InnerValue::F64(*f)),
        QueryValue::Str(s) => Some(InnerValue::Str(s.clone())),
        QueryValue::Bin(b) => Some(InnerValue::Bin(b.clone())),
        QueryValue::Dec(d) => Some(InnerValue::Dec(*d)),
        QueryValue::Big(b) => Some(InnerValue::Big(b.clone())),
        _ => None,
    }
}

/// Keyed by an already-resolved `InternerKey` instead of a field name — the
/// field id must come from the child schema's FK declaration
/// ([`local_fk_refs_for`](super::local_fk_refs::local_fk_refs_for)) —
/// schema-authoritative numeric ids, not a by-name interner lookup, since the
/// matched row may be tx-overlay-sourced (`list_stream_tx`).
fn record_field_matches_by_id(
    record_bytes: &[u8],
    field_id: &shamir_types::core::interner::InternerKey,
    value: &QueryValue,
) -> shamir_storage::error::DbResult<bool> {
    let path = std::slice::from_ref(field_id);
    let tree = InnerValue::from_bytes(Bytes::copy_from_slice(record_bytes)).map_err(|e| {
        shamir_storage::error::DbError::Codec(format!("fk_restrict child row decode failed: {e}"))
    })?;
    if let Some(actual) = tree.scalar_at(path) {
        return Ok(scalar_ref_matches_qv(&actual, value));
    }
    // `Big`/`Dec` leaves: `scalar_at` is `None` by design — materialize the
    // leaf and apply the ONE-RULE exact equality (`numeric_eq_values`),
    // preserving `scalar_ref_numeric_eq` semantics for ordinary scalars.
    Ok(tree
        .materialize_at(path)
        .is_some_and(|leaf| materialized_leaf_matches_qv(&leaf, value)))
}

/// Like [`record_field_matches_by_id`], but tests a SINGLE decoded row
/// against every member of `values` — the row is decoded exactly once
/// regardless of how many values are probed, closing the redundant
/// per-probe re-decode `any_child_references`'s old per-value shape caused.
///
/// `field_path` carries numeric schema `FieldId` segments (see
/// `local_fk_refs_for`) — no name resolution involved.
fn record_field_matches_any_by_id(
    record_bytes: &[u8],
    field_path: &[shamir_types::core::interner::InternerKey],
    values: &[&QueryValue],
) -> shamir_storage::error::DbResult<bool> {
    let tree = InnerValue::from_bytes(Bytes::copy_from_slice(record_bytes)).map_err(|e| {
        shamir_storage::error::DbError::Codec(format!("fk_restrict child row decode failed: {e}"))
    })?;
    if let Some(actual) = tree.scalar_at(field_path) {
        return Ok(values.iter().any(|v| scalar_ref_matches_qv(&actual, v)));
    }
    // `Big`/`Dec` leaves: see `record_field_matches_by_id`.
    Ok(tree.materialize_at(field_path).is_some_and(|leaf| {
        values
            .iter()
            .any(|v| materialized_leaf_matches_qv(&leaf, v))
    }))
}

/// Exact ONE-RULE equality between a materialized `InnerValue` leaf
/// (converted to `QueryValue`) and a probe `QueryValue` — the typed twin of
/// `scalar_ref_numeric_eq` for leaves the borrowed lens cannot represent
/// (`Big`/`Dec`). Non-scalar leaves never match.
fn materialized_leaf_matches_qv(leaf: &InnerValue, value: &QueryValue) -> bool {
    inner_value_scalar_to_qv(leaf).is_some_and(|actual| numeric_eq_values(&actual, value))
}

pub(crate) fn scalar_ref_matches_qv(actual: &ScalarRef<'_>, value: &QueryValue) -> bool {
    // Delegate to the EXACT numeric equality predicate (`scalar_ref_numeric_eq`,
    // RV-FUNCLIB-5FA455F7 S2) so that a parent key stored as `Int(5)` matches a
    // child FK field stored as `F64(5.0)` (and vice-versa) while Int↔Big stays
    // exact beyond 2^53 and NaN matches nothing.
    scalar_ref_numeric_eq(*actual, value)
}
