use super::plan::OnUpdateRef;
use bytes::Bytes;
use futures::StreamExt;

use shamir_query_types::admin::FkAction;
use shamir_query_types::batch::BatchError;
use shamir_query_types::filter::Filter;
use shamir_types::record_view::{RecordRef, RecordView};
use shamir_types::types::value::{InnerValue, QueryValue};

use crate::query::batch::fk::reverse_fk_scan::build_reverse_fk_entries;
use crate::query::batch::BatchResolver;
use crate::query::filter::{compile_filter, FilterContext, FilterNode};
use crate::query::TableRef;
use crate::table::TableManager;

use super::helpers::{
    cow_to_bytes, filter_matches, inner_value_scalar_to_qv, qv_scalar_to_inner,
    record_field_matches_any_by_id, record_field_matches_by_id,
};

// ── Discovery ────────────────────────────────────────────────────────────────

/// Discover all child tables in the repo that have a FK pointing at
/// `parent_table` with `on_update != NoAction`, already narrowed to the
/// references relevant to THIS update's `set_field_ids`.
///
/// (#1181): reads through the repo's cached reverse-FK map
/// (`RepoCore::fk_reverse_cache`) instead of re-running the O(tables)
/// `repo.list_table_names()` + `collect_fk_refs()` scan on every UPDATE —
/// mirrors `fk_actions::discover_action_refs` / `fk_restrict::discover_restrict_refs`,
/// sharing the SAME cache (and the same underlying scan): a cache miss (never
/// built, or invalidated by a schema mutation since the last build) pays that
/// scan exactly once and seeds every parent table's entry in the repo, not
/// just this one. The cache carries every `on_update` action; this filters
/// for what the UPDATE path needs.
///
/// The set-fields membership check (`set_field_ids.contains`) is applied as
/// the FIRST predicate in the filter chain, before the `on_update` check and
/// before any child-table work — for
/// the common no-op update (touching no FK-referenced field), every cached
/// entry is rejected by this cheap local-set lookup alone.
///
/// NUMERIC IDS (design §C): the cached entry is schema-authoritative — child
/// table, `IdPath` child path, numeric parent `ref_field` id and the
/// `on_update` action all come verbatim from the child's own FK declaration,
/// so no child table resolution (and no name decoding) happens here. A
/// never-interned child/ref `FieldId` (cached as the `""` marker) is neither
/// rejected nor dropped — it flows into the RI scan/barrier downstream by its
/// schema-authoritative numeric id.
pub(crate) async fn discover_on_update_refs(
    resolver: &dyn BatchResolver,
    parent_table_ref: &TableRef,
    _parent_table: &TableManager,
    set_field_ids: &shamir_collections::TFxSet<u64>,
    _tx: &shamir_tx::TxContext,
) -> Result<Vec<OnUpdateRef>, BatchError> {
    let repo = resolver
        .resolve_repo(&parent_table_ref.repo)
        .await
        .map_err(|e| BatchError::QueryError {
            alias: String::new(),
            message: format!("fk_on_update: resolve_repo({}): {e}", parent_table_ref.repo),
            code: Some("fk_on_update".to_string()),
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
            message: format!("fk_on_update: reverse-FK scan failed: {e}"),
            code: Some("fk_on_update".to_string()),
        })?
        .by_parent(&parent_table_ref.table);

    let mut refs = Vec::new();
    for e in all_for_parent
        .iter()
        .filter(|e| e.on_update != FkAction::NoAction)
        .filter(|e| set_field_ids.contains(&e.parent_ref_field.get()))
    {
        // The cached entry is schema-authoritative (design §C): child table,
        // numeric child path, parent ref_field id and the on_update action
        // all come verbatim from the child's own FK declaration, so no child
        // table resolution is needed here — a no-op update (its set fields
        // matching no cached ref_field, filtered above) resolves nothing.
        refs.push(OnUpdateRef {
            child_table: e.child_table.clone(),
            child_field: e.child_field.clone(),
            // Full numeric child path from the child's own FK declaration —
            // never truncated. Only a single-segment path may use an index
            // fast-path downstream; nested paths fall back to the full
            // `scalar_at(path)` scan.
            child_path: e.child_field.segments().iter().map(|id| id.get()).collect(),
            parent_ref_field_id: e.parent_ref_field.get(),
            action: e.on_update,
        });
    }
    Ok(refs)
}

// ── Scan helpers (mirrors fk_restrict.rs / fk_actions.rs) ────────────────────

/// Scan the parent table for rows matching `where_clause` and extract the
/// DISTINCT values of the given `ref_fields`.
///
/// `None` for `where_clause` means match-all (mirrors `execute_update_tx`'s
/// treatment of an absent WHERE).
///
/// Returns a map: `ref_field_id -> TFxSet<QueryValue>` — deduped, so that many
/// matched parent rows sharing the same ref_field value collapse to one
/// downstream probe instead of one per row (previously this pushed every
/// matched row's value into a `Vec`, including duplicates, despite the doc
/// claiming "distinct values").
///
/// The ids come straight from the child schema's FK declarations
/// (`local_fk_refs_for`) — no name→id interner resolution is performed here,
/// so a never-interned schema id is still extracted by its numeric key.
pub(super) async fn collect_parent_values(
    table: &TableManager,
    where_clause: Option<&Filter>,
    ctx: &FilterContext<'_>,
    ref_field_ids: &[u64],
    tx: &shamir_tx::TxContext,
) -> shamir_storage::error::DbResult<
    shamir_collections::TFxMap<u64, shamir_collections::TFxSet<QueryValue>>,
> {
    let interner = table.interner().get().await?;
    let callback = where_clause
        .map(|f| compile_filter(f, interner))
        .unwrap_or(FilterNode::True);
    let batch_size = 1000;

    let mut result: shamir_collections::TFxMap<u64, shamir_collections::TFxSet<QueryValue>> =
        shamir_collections::TFxMap::default();
    for &field_id in ref_field_ids {
        result.insert(field_id, shamir_collections::TFxSet::default());
    }

    // F-28 Step 2: tx-aware scan — overlays this tx's own staged writes so an
    // old parent value changed/removed EARLIER in the same tx is correctly
    // hidden/reflected (read-your-own-writes), closing D1 for this probe.
    let stream = table.list_stream_tx(Some(tx), batch_size);
    futures::pin_mut!(stream);
    while let Some(batch_result) = stream.next().await {
        let batch = batch_result?;
        for (_id, cow) in batch {
            let bytes: Bytes = cow_to_bytes(cow)?;

            if !filter_matches(&bytes, &callback, ctx) {
                continue;
            }

            for &field_id in ref_field_ids {
                let key = shamir_types::core::interner::InternerKey::new(field_id);
                let path = std::slice::from_ref(&key);
                // Decode-corrupt row: fail closed instead of silently
                // dropping this row's value from the RESTRICT/CASCADE/
                // SET NULL candidate set (decode-error twin of the
                // F-65/#891 read-error fix — see
                // `extract_ref_field_value`'s doc).
                if let Some(qv) = extract_ref_field_value(&bytes, path)? {
                    #[expect(
                        clippy::unwrap_used,
                        reason = "guard: result entry is pre-populated for every field in ref_field_ids"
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
/// corruption. Returns `Err(DbError::Codec)` only when BOTH decode attempts
/// fail on the raw bytes: a genuinely corrupt parent row must abort the
/// scan, not be silently dropped from the candidate value set — the
/// decode-error twin of the F-65/#891 read-error fail-closed fix (see
/// `fk_indexed_action_read_error_tests.rs`).
fn extract_ref_field_value(
    bytes: &Bytes,
    path: &[shamir_types::core::interner::InternerKey],
) -> shamir_storage::error::DbResult<Option<QueryValue>> {
    // Numeric-path parity: `scalar_at` deliberately yields `None` for
    // `Big`/`Dec` leaves, which silently dropped stored Big parent keys from
    // the candidate set. `materialize_at` yields an owned `InnerValue` for
    // exactly those leaves, so extract through it (FULL path, never
    // truncated) and convert every supported scalar variant — including
    // `Big` and `Dec` — to an exact `QueryValue`. Corrupt rows still fail
    // closed below.
    if let Ok(view) = RecordView::new(bytes) {
        view.get_with_err(path[0].clone())
            .map_err(|error| shamir_storage::error::DbError::Codec(error.to_string()))?;
        return Ok(view
            .materialize_at(path)
            .and_then(|leaf| inner_value_scalar_to_qv(&leaf)));
    }
    match InnerValue::from_bytes(bytes.clone()) {
        Ok(tree) => Ok(tree
            .materialize_at(path)
            .and_then(|leaf| inner_value_scalar_to_qv(&leaf))),
        Err(e) => Err(shamir_storage::error::DbError::Codec(format!(
            "fk_on_update: parent row decode failed (RecordView and InnerValue \
             both failed): {e}"
        ))),
    }
}

/// Check whether any row in `child_table` has `field` equal to ANY member of
/// `values` — a single pass over the child table testing the whole (deduped)
/// old-value set for one FK field.
///
/// Replaces the previous per-value `child_has_reference`, which was called
/// once PER (old-value, child_field) pair from the RESTRICT branch above
/// and, whenever the field lacked a supporting index, ran a full
/// `list_stream_tx` scan of the child table EVERY time — O(distinct values ×
/// child-table size) instead of O(child-table size). The per-value INDEXED
/// lookup path is unchanged in shape (one `lookup_by_index` call per value —
/// already O(log n) each, not the fan-out this fixes); only the no-index
/// fallback collapses to exactly one scan, and each scanned row is decoded
/// exactly once and tested against every value instead of being
/// independently re-scanned-and-decoded once per value.
///
/// Mirrors `fk_restrict::any_child_references`: index-fast / scan-fallback,
/// PLUS (F-28 Step 2) a staged-overlay probe on the index fast-path's empty
/// result, since a staged-but-not-yet-committed insert/update is never
/// reflected in the index (indexing happens at commit).
pub(super) async fn any_child_references(
    table: &TableManager,
    field_path: &[u64],
    values: &[&QueryValue],
    tx: &shamir_tx::TxContext,
) -> shamir_storage::error::DbResult<bool> {
    // F-40b (RI barrier): record this child-table scan REGARDLESS of
    // isolation — mirrors `fk_restrict.rs::any_child_references`'s recording
    // at function entry, before the index fast-path, so an EXPLICIT
    // `Snapshot`-isolation parent UPDATE (which never populates
    // `predicate_set`) still gets a commit-time re-check (`pre_commit.rs`
    // Phase 2-bis) against concurrent committers that touched this child
    // table. Fires even when a supporting index short-circuits the scan
    // below.
    tx.record_ri_barrier(table.table_token());

    // F-28 Step 2 note: the probe id comes from the child schema's FK
    // declaration (`local_fk_refs_for`), not from a name lookup, so the old
    // layered base+overlay interner resolution is unnecessary here — a
    // schema `FieldId` is valid regardless of when (or whether) its name was
    // interned.
    let Some(lead_seg) = field_path.first() else {
        return Ok(false);
    };
    let key = shamir_types::core::interner::InternerKey::new(*lead_seg);
    let full_path: Vec<shamir_types::core::interner::InternerKey> = field_path
        .iter()
        .map(|&seg| shamir_types::core::interner::InternerKey::new(seg))
        .collect();

    // Fast path: one `lookup_by_index` call per value (schema id → single-
    // field index coverage). PARITY GUARD: only attempted for a
    // SINGLE-SEGMENT path — a leading-segment index hit does not imply a
    // match at a nested `scalar_at(field_path)`, so nested paths fall
    // through to the full numeric scan below. Falls through to the single
    // full-scan fallback the moment ANY value can't be resolved via the
    // index.
    let idx_name = if field_path.len() == 1 {
        table.find_single_field_index(&[key.id()])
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
            // P0-3a (#1011): `None` = DROP in its drain→sweep window — the
            // index is momentarily unusable, so fall through to the full
            // scan below instead of treating it as "no match" (which would
            // wrongly let a FK-referencing child row pass the check).
            match table
                .index_manager_ref()
                .lookup_by_index(idx_name, std::slice::from_ref(&inner_value))
                .await?
            {
                Some(ids) => {
                    if !ids.is_empty() {
                        return Ok(true);
                    }
                    // Index says no match — authoritative for the COMMITTED
                    // store, but cannot rule out a same-tx staged insert/update.
                    // The staged probe rechecks the FULL path (single-segment
                    // here by the guard above), not just the leading segment.
                    if staged_field_matches(tx, table.table_token(), &key, &full_path, value) {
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
    // set — each row is decoded exactly once and tested against every
    // value, instead of once per value. Tx-aware: overlays this tx's own
    // staged writes (read-your-own-writes, closing D1 for this probe).
    //
    // F-28 Step 5 (memo §2.4): construct `list_stream_tx` UNCONDITIONALLY —
    // it records the Serializable `TableScan` predicate synchronously at
    // construction time (before this line returns). The schema id above is
    // always available (never-interned or not), so the scan runs and only
    // the numeric match decides the result.
    let batch_size = 1000;
    let stream = table.list_stream_tx(Some(tx), batch_size);
    futures::pin_mut!(stream);
    while let Some(batch_result) = stream.next().await {
        let batch = batch_result?;
        for (_, cow) in batch {
            let bytes: Bytes = cow_to_bytes(cow)?;
            if record_field_matches_any_by_id(bytes.as_ref(), &full_path, values) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// F-28 Step 2: does this tx's own staged (uncommitted) write_set for
/// `target_token` contain a row where `field_id == value`? Mirrors
/// `fk_restrict::staged_field_matches` / `ValidatorDb::staged_field_matches`.
fn staged_field_matches(
    tx: &shamir_tx::TxContext,
    target_token: u64,
    lead_key: &shamir_types::core::interner::InternerKey,
    field_path: &[shamir_types::core::interner::InternerKey],
    value: &QueryValue,
) -> bool {
    let Some(staging) = tx.write_set.get(&target_token) else {
        return false;
    };
    // The leading-segment field index narrows staged candidates; the exact
    // FULL-PATH recheck preserves semantics (never truncated to the leading
    // segment).
    staging
        .probe_field(lead_key, value)
        .iter()
        .any(|(_, bytes)| record_field_matches_by_id(bytes.as_ref(), field_path, value))
}
