//! Write-path helpers for TableManager.
//!
//! Contains free helper functions used during write execution
//! (computed-field resolution, interning utilities) and the
//! index-backed lookup helpers used by execute_update / execute_delete / execute_set.

use crate::table_manager::TableManager;
use futures::StreamExt;
use shamir_engine_query::query::filter::eval::{compile_filter, FilterNode};
use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_engine_query::query::filter::{Filter, FilterValue};
use shamir_engine_validator::validator::{TransformSpec, ValidatorFailure};
use shamir_funclib::registry::ScalarRegistry;
use shamir_funclib::scalar_resolver::{ScalarResolver, UserScalarLayer};
use shamir_query_types::read::FieldTarget;
use shamir_query_types::write::DVal;
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::rejected_fault::RejectedFault;
use shamir_types::core::interner::{Interner, InternerKey};
use shamir_types::record_view::scalar_ref_cmp;
use shamir_types::record_view::RecordRef;
use shamir_types::types::common::{new_map, TMap};
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::{InnerValue, QueryValue};
use std::collections::BTreeSet;
use std::sync::Arc;

/// Convert a [`ValidatorFailure`] into a [`DbError`](shamir_storage::error::DbError).
pub(super) fn validator_failure_to_db_error(
    failure: ValidatorFailure,
) -> shamir_storage::error::DbError {
    match failure {
        ValidatorFailure::Failed(errors) => {
            // Numeric only (§15): no names, the SDK renders prose locally.
            shamir_storage::error::DbError::ValidatorRejected(
                errors
                    .into_iter()
                    .map(|error| {
                        let fault = error.0;
                        RejectedFault {
                            code: fault.code as u64,
                            repo: fault.repo,
                            path: fault.path.map_or_else(Vec::new, |path| {
                                path.segments().iter().map(|id| id.get()).collect()
                            }),
                        }
                    })
                    .collect(),
            )
        }
        ValidatorFailure::Missing { id } => shamir_storage::error::DbError::ValidatorInvalid(
            format!("validator {} not found in registry (fail-closed)", id),
        ),
        ValidatorFailure::Invocation { id, reason } => {
            shamir_storage::error::DbError::ValidatorInvalid(format!(
                "validator {} invocation failed: {}",
                id, reason
            ))
        }
    }
}

// ============================================================================
// Computed write values ("установка знаний" via inline `$fn`)
// ============================================================================

// ============================================================================
// Literal DEFAULT stamp (Phase ②.4c — insert path)
// ============================================================================

/// Stamp literal default values onto ABSENT fields of a record (Phase ②.4c).
///
/// For each `(path, default)` rule:
/// - **MVP scope: single-segment paths only.** Multi-segment paths
///   (`["address","zip"]`) are silently skipped (future work — nested
///   default stamping needs a recursive walker; none of the current ②.4b
///   surface exercises nested defaults).
/// - **ABSENCE = the field key is NOT present in the record map.** A field
///   explicitly present as `Null` is NOT absent — it is an explicit value
///   and is never overwritten (the keystone replay-safe invariant from
///   DDL-EVOLUTION-PLAN §②.4a variant B).
/// - If absent, `field` is inserted with `default.clone()`. The stamp is
///   therefore idempotent: re-applying on an already-stamped record is a
///   no-op (the key is now present).
///
/// Non-map records are returned unchanged (defaults are field-scoped). The
/// caller is expected to fast-skip when `defaults` is empty (the common hot
/// path — tables without a `default` rule).
pub(super) fn apply_defaults(
    rec: &mut QueryValue,
    interner: &Interner,
    defaults: &[(shamir_query_types::read::IdPath, QueryValue)],
) {
    let m = match rec {
        QueryValue::Map(m) => m,
        _ => return,
    };
    for (path, default) in defaults {
        // MVP: single-segment path only (a multi-segment default is a
        // future enhancement). The field id is spelled through the repo
        // dictionary — an unregistered default field is skipped, never
        // interned here.
        if path.segments().len() != 1 {
            continue;
        }
        let field = match path
            .segments()
            .first()
            .and_then(|id| interner.get_str(&InternerKey::new(id.get())))
        {
            Some(f) => f.to_string(),
            None => {
                continue;
            }
        };
        // ABSENCE check: only stamp when the key is missing. Present-as-Null
        // is an explicit value — do NOT overwrite.
        if !m.contains_key(&field) {
            m.insert(field.clone(), default.clone());
        }
    }
}

// ============================================================================
// Declarative TRANSFORM stamp (Phase ③.2b — insert path)
// ============================================================================

/// Apply declarative transform rules to a record BEFORE encode (③.2b/③.2d).
///
/// # `is_insert` gate (③.2d)
///
/// - [`TransformSpec::AutoNow`] — runs on **every** write (INSERT and UPDATE):
///   unconditionally overwrites the field with `QueryValue::Int(now_ns as i64)`.
///   This is the `updated_at` semantic; the server clock is always authoritative.
/// - [`TransformSpec::AutoNowAdd`] and [`TransformSpec::ComputedDefault`] — run
///   **only on INSERT** (`is_insert == true`): absence-guarded, so explicitly-
///   supplied values (including explicit `Null`) are preserved.  On UPDATE the
///   partial `set`-map does not contain `created_at`, so stamping it there would
///   be wrong — gating on `is_insert` prevents that.
///
/// # Other semantics
///
/// - **MVP scope: single-segment paths only.** Multi-segment paths are
///   silently skipped (matching `apply_defaults` MVP — future work).
/// - [`TransformSpec::ComputedDefault`]: on evaluation error the stamp is
///   skipped (fail-open — the record is written without the field), consistent
///   with the scalar-bridge fail-open precedent from Phase B.  The skip is
///   surfaced via a `warn!` log naming the field path and the error so an
///   operator can discover a typo'd or failing default expression.  The record
///   map at the time of evaluation is passed as the `literal` context so `$ref`
///   can address sibling fields already stamped by `apply_defaults`.
///
/// Non-map records are returned unchanged (transforms are field-scoped).
/// The caller is expected to fast-skip when `transforms` is empty (the
/// common hot path — no transforms declared).
pub(crate) fn apply_transforms(
    rec: &mut QueryValue,
    interner: &Interner,
    transforms: &[(shamir_query_types::read::IdPath, TransformSpec)],
    scalars: &ScalarRegistry,
    now_ns: u64,
    is_insert: bool,
) {
    let m = match rec {
        QueryValue::Map(m) => m,
        _ => return,
    };
    for (path, spec) in transforms {
        // MVP: single-segment path only (multi-segment is a future
        // enhancement). Field id spelled through the repo dictionary —
        // unregistered transform fields are skipped, never interned here.
        if path.segments().len() != 1 {
            continue;
        }
        let field = match path
            .segments()
            .first()
            .and_then(|id| interner.get_str(&InternerKey::new(id.get())))
        {
            Some(f) => f.to_string(),
            None => {
                continue;
            }
        };
        match spec {
            TransformSpec::AutoNow => {
                // Unconditional on every write: overwrites any caller-supplied
                // value.  Server clock is authoritative for `updated_at`.
                m.insert(field.clone(), QueryValue::Int(now_ns as i64));
            }
            TransformSpec::AutoNowAdd => {
                // INSERT-only (is_insert gate) + absence-guarded: preserve an
                // explicitly-supplied value.  On UPDATE the partial set-map does
                // not contain `created_at` — skipping avoids a wrong stamp.
                if is_insert && !m.contains_key(field.as_str()) {
                    m.insert(field.clone(), QueryValue::Int(now_ns as i64));
                }
            }
            TransformSpec::ComputedDefault(expr) => {
                // INSERT-only (is_insert gate) + absence-guarded: only fill
                // missing fields on INSERT.
                if is_insert && !m.contains_key(field.as_str()) {
                    // Snapshot the current map as the literal context for
                    // $ref resolution.  Cloning here is bounded by the number
                    // of ComputedDefault transforms (rare at schema-level) and
                    // avoids a self-borrow conflict between `m` (mut) and the
                    // literal slice passed to eval_write_value.
                    let literal: TMap<String, QueryValue> = m.clone();
                    // Fail-open on error: skip the stamp (the record is
                    // written without the field) rather than aborting the
                    // write.  This matches the scalar-bridge fail-open
                    // precedent (Phase B, ValidatorCtx::scalars =
                    // None → skip).  A future strict mode could surface the
                    // error as a ValidatorFailure, but ComputedDefault is a
                    // best-effort default, not a hard integrity constraint —
                    // that role belongs to CHECK rules.  The skip is logged
                    // at warn-level so a failing/typo'd default expression is
                    // discoverable rather than completely silent.
                    match eval_write_value(expr, &literal, scalars, interner) {
                        Ok(v) => {
                            m.insert(field.clone(), v);
                        }
                        Err(e) => {
                            log::warn!(
                                "computed default for field '{}' failed to \
                                 evaluate, skipping stamp (fail-open): {e}",
                                field
                            );
                        }
                    }
                }
            }
        }
    }
}

/// Evaluate a [`FilterValue`] to a [`QueryValue`] in the write-time computed
/// context: literals map directly, `$ref` navigates `literal` (the record's
/// own literal fields) as a `QueryValue::Map` path,
/// and `$fn` dispatches recursively through the scalar registry.
///
/// C6 (#80): the `$fn` branch builds QueryValue args and keeps the funclib
/// result as QueryValue — the previous `inner→query→funclib→query→inner`
/// round-trip (old lines 152/159) is retired. The result flows straight
/// into the record map (already QueryValue per M2).
pub(super) fn eval_write_value(
    fv: &FilterValue,
    literal: &TMap<String, QueryValue>,
    scalars: &ScalarRegistry,
    interner: &Interner,
) -> Result<QueryValue, String> {
    match fv {
        FilterValue::Null => Ok(QueryValue::Null),
        FilterValue::Bool(b) => Ok(QueryValue::Bool(*b)),
        FilterValue::Int(i) => Ok(QueryValue::Int(*i)),
        FilterValue::Float(f) => Ok(QueryValue::F64(*f)),
        FilterValue::String(s) => Ok(QueryValue::Str(s.clone())),
        FilterValue::Binary(b) => Ok(QueryValue::Bin(b.clone())),
        FilterValue::FieldRef { path } => match path {
            FieldTarget::Source(id_path) => {
                let spelled: Vec<String> = id_path
                    .segments()
                    .iter()
                    .map(|id| {
                        interner
                            .get_str(&InternerKey::new(id.get()))
                            .map(|s| s.to_string())
                            .ok_or_else(|| format!("unregistered field id {}", id.get()))
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                qv_nav(literal, &spelled).cloned().ok_or_else(|| {
                    format!(
                        "$ref '{}' not found among literal fields",
                        spelled.join(".")
                    )
                })
            }
            // Output slots and record identity are request-local read-side
            // targets — never spellable names on the write path.
            _ => Err("write $ref must reference a source field".to_string()),
        },
        FilterValue::FnCall { call } => {
            // Args are QueryValue → straight to funclib; result kept as
            // QueryValue. Zero InnerValue, zero round-trip (C6 #80).
            let mut qv_args = Vec::with_capacity(call.args().len());
            for a in call.args() {
                let qv = eval_write_value(a, literal, scalars, interner)?;
                qv_args.push(qv);
            }
            // Preserve the supplied registry, including shadowing, while giving
            // the blocking task an owned entry rather than a borrowed registry.
            let result = if matches!(call.name(), "crypto/argon2id" | "argon2id") {
                if let Some(entry) = scalars.get(call.name()) {
                    let layer = Arc::new(UserScalarLayer::new());
                    layer.register(call.name(), entry.clone());
                    ScalarResolver::new(layer).call_offloaded(call.name(), &qv_args)
                } else {
                    scalars.call(call.name(), &qv_args)
                }
            } else {
                scalars.call(call.name(), &qv_args)
            };
            result.map_err(|e| format!("{}: {}", call.name(), e.code))
        }
        _ => Err("unsupported computed value variant".to_string()),
    }
}

/// Navigate a field path through a `QueryValue::Map` (`["address", "zip"]`).
///
/// Replaces the former `qv_nav` over a QueryValue map. The top-level map
/// is a `TMap<String, QueryValue>`; nested maps are `QueryValue::Map`.
pub(super) fn qv_nav<'a>(
    obj: &'a TMap<String, QueryValue>,
    path: &[String],
) -> Option<&'a QueryValue> {
    let first = path.first()?;
    let mut cur: &QueryValue = obj.get(first.as_str())?;
    for seg in &path[1..] {
        match cur {
            QueryValue::Map(m) => cur = m.get(seg.as_str())?,
            _ => return None,
        }
    }
    Some(cur)
}

/// Build a `LayeredInterner` that routes new field names to `tx.interner_overlay`.
pub(super) fn make_layered_interner<'a>(
    base: &'a shamir_types::core::interner::Interner,
    tx: &'a shamir_tx::TxContext,
) -> shamir_tx::LayeredInterner<'a> {
    shamir_tx::LayeredInterner::Layered {
        base,
        overlay: &tx.interner_overlay,
        next_overlay_id: &tx.next_overlay_id,
    }
}

/// Produce a closure that interns a field name via `layered`, returning
/// an [`InternerKey`](shamir_types::core::interner::InternerKey).
pub(super) fn intern_via_layered<'a>(
    layered: &'a shamir_tx::LayeredInterner<'a>,
) -> impl Fn(
    &str,
) -> Result<shamir_types::core::interner::InternerKey, shamir_types::codecs::CodecError>
       + 'a {
    move |key: &str| {
        // RU8: Direct mode can hit the base quota — propagate the typed
        // error through CodecError::Interner (DbError keeps the wire code).
        let id = layered
            .try_touch_sync(key)
            .map_err(shamir_types::codecs::CodecError::from)?;
        Ok(shamir_types::core::interner::InternerKey::new(id))
    }
}

impl TableManager {
    /// **Opt C (write-path index planning).** Try to satisfy `filter`
    /// via an index lookup the same way `read` does — same planner
    /// (`try_plan_index_scan`), same residual-filter handling.
    ///
    /// Returns:
    ///   - `Ok(Some(records))` — index plan applied, returns the
    ///     matching records (already filtered by residual if any)
    ///   - `Ok(None)` — no index plan applies, caller must do a scan
    ///   - `Err(_)` — actual storage / planner error
    ///
    /// Used by `execute_update` and `execute_delete` to short-circuit
    /// the previous always-scan behaviour when a covering index exists.
    pub(super) async fn lookup_records_via_index(
        &self,
        filter: &Filter,
        ctx: &FilterContext<'_>,
    ) -> DbResult<Option<Vec<(RecordId, InnerValue)>>> {
        let interner = self.interner().get().await?;
        let Some((idx_name, lookup_sets, residual)) = self.try_plan_index_scan(filter, interner)
        else {
            return Ok(None);
        };

        // Union the matching record IDs across every value-set the
        // planner produced (Eq → 1 set, In → N sets).
        let mut record_ids: BTreeSet<RecordId> = BTreeSet::new();
        for values in lookup_sets {
            match self
                .index_manager_ref()
                .lookup_planned(idx_name, &values)
                .await?
            {
                // `None`: the index is being dropped or rebuilt, or is no
                // longer the planned one. Signal "no index plan" so the
                // caller (`execute_update`/`execute_delete`) falls back to its
                // full scan, instead of returning a partial (wrong) row set.
                Some(ids) => record_ids.extend(ids.iter().copied()),
                None => return Ok(None),
            }
        }

        // Compile the residual filter once (if any) so we evaluate it
        // per-record without re-compilation.
        let residual_cb: Option<FilterNode> =
            residual.as_ref().map(|f| compile_filter(f, interner));

        // NOTE (audit 3c-C2): stale index entries (id present in index but
        // absent from data_store) are silently skipped via `let … else {
        // continue }`. The old per-`get` loop propagated NotFound as an
        // error; now a stale pointer degrades gracefully. This path is not
        // cheaply unit-reachable without manually corrupting the info_store
        // behind the IndexManager's back (requires raw Store + IndexManager
        // cross-layer setup heavier than justified for a guard-scope fix).
        let mut result = Vec::with_capacity(record_ids.len());
        let id_vec: Vec<RecordId> = record_ids.into_iter().collect();
        // FINAL-A: use the seam-level get_many (reads from the log when
        // an MvccStore is attached) instead of the raw data_store path.
        let records = self.get_many(&id_vec).await?;
        for (id, record_opt) in id_vec.into_iter().zip(records) {
            let Some(record) = record_opt else { continue };
            let matches = match &residual_cb {
                Some(cb) => cb.matches(&record, ctx),
                None => true,
            };
            if matches {
                result.push((id, record));
            }
        }
        Ok(Some(result))
    }

    /// Locate the record matching `key_fields` for `execute_set`.
    ///
    /// **Opt B (write-path index lookup).** If the key has exactly one
    /// field AND there is a regular single-field index covering it,
    /// the lookup goes through `IndexManager::lookup_by_index` —
    /// O(log n) instead of the O(n) full-table scan that the original
    /// implementation always did.
    ///
    /// Falls back to the original full scan when:
    ///   - the key has more than one field (composite index lookup is
    ///     a future extension), or
    ///   - no matching index exists.
    pub(super) async fn lookup_existing_for_set(
        &self,
        key_fields: &[(Vec<u64>, InnerValue)],
        batch_size: usize,
    ) -> DbResult<Option<(shamir_types::types::record_id::RecordId, InnerValue)>> {
        // Index fast-path — single-field key with a covering regular index.
        if key_fields.len() == 1 {
            let (path, value) = &key_fields[0];
            if let Some(idx_name) = self.plan_single_field_index(path) {
                // P0-3a (#1011): `None` = DROP in its drain→sweep window — the
                // index is momentarily unusable, so fall through to the full
                // scan below instead of returning `Ok(None)` (which the INSERT
                // path treats as "no such record exists" — a wrongly-accepted
                // duplicate / wrongly-overwritten key).
                if let Some(ids) = self
                    .index_manager_ref()
                    .lookup_planned(idx_name, std::slice::from_ref(value))
                    .await?
                {
                    if let Some(&id) = ids.iter().next() {
                        let inner = self.get(id).await?;
                        return Ok(Some((id, inner)));
                    }
                    // Index says: no record with this key → don't scan,
                    // INSERT path.
                    return Ok(None);
                }
            }
        }

        // Fallback: full scan. Worst-case O(n); short-circuits on the
        // first match.
        let stream = self.list_stream(batch_size);
        futures::pin_mut!(stream);
        while let Some(batch_result) = stream.next().await {
            let batch = batch_result?;
            for (id, cow) in batch {
                let record = cow.into_inner()?;
                let all_match = key_fields
                    .iter()
                    .all(|(path, expected)| holds_key(&record, path, expected));
                if all_match {
                    return Ok(Some((id, record)));
                }
            }
        }
        Ok(None)
    }
}

/// Whether `record` holds the upsert key value `expected` at `path`.
fn holds_key(record: &InnerValue, path: &[u64], expected: &InnerValue) -> bool {
    // Stage 3: go through RecordRef::scalar_at + scalar_ref_cmp
    // instead of resolve_field + compare_values. The path is
    // &[u64]; scalar_at takes &[InternerKey]. Convert on the
    // stack (paths are 1-3 segments).
    let ipath: smallvec::SmallVec<[InternerKey; 4]> =
        path.iter().map(|&id| InternerKey::new(id)).collect();
    match record.scalar_at(&ipath) {
        Some(s) => scalar_ref_cmp(s, expected) == Some(std::cmp::Ordering::Equal),
        // A big integer is no borrowed scalar.
        None => {
            matches!(expected, InnerValue::Big(_))
                && record.materialize_at(&ipath).as_ref() == Some(expected)
        }
    }
}

/// Convert a write-operand `DVal` document into the name-keyed `QueryValue`
/// shape the local merge/overlay machinery consumes, spelling each `FieldId`
/// through the repo interner (`get_str` — a no-mint read). This is a LOCAL
/// adapter at the write boundary: the wire operand is ID-keyed, the merge
/// overlay and result rows are de-interned maps. Unregistered ids are a
/// validation error — never interned here, never invented.
///
/// `Executable` operands (EXT +1) and reflective keys (EXT +2) are refused:
/// executable write nodes need the scoped evaluation lane, which this local
/// adapter does not implement.
pub(super) fn dval_to_query_value_named(
    value: &shamir_query_types::write::DVal,
    interner: &Interner,
) -> Result<QueryValue, String> {
    use shamir_query_types::write::DVal as DV;
    let spell = |id: shamir_query_types::read::FieldId| -> Result<String, String> {
        interner
            .get_str(&InternerKey::new(id.get()))
            .map(|arc| arc.to_string())
            .ok_or_else(|| format!("unregistered field id {}", id.get()))
    };
    Ok(match value {
        DV::Null => QueryValue::Null,
        DV::Bool(v) => QueryValue::Bool(*v),
        DV::Int(v) => QueryValue::Int(*v),
        DV::Uint(v) => QueryValue::from(*v),
        DV::Float(v) => QueryValue::F64(*v),
        DV::Binary(v) => QueryValue::Bin(v.clone()),
        DV::String(v) => QueryValue::Str(v.clone()),
        DV::Array(values) => QueryValue::List(
            values
                .iter()
                .map(|v| dval_to_query_value_named(v, interner))
                .collect::<Result<Vec<_>, _>>()?,
        ),
        DV::Map(values) => {
            let mut m = shamir_types::types::common::new_map();
            for (id, v) in values {
                m.insert(spell(*id)?, dval_to_query_value_named(v, interner)?);
            }
            QueryValue::Map(m)
        }
        DV::Executable(_) => {
            return Err(
                "executable write operands are not supported on this local path".to_string(),
            )
        }
        DV::ReflectiveKey { .. } => {
            return Err("reflective key operands are not supported on this local path".to_string())
        }
    })
}

/// The refusal of a stored `NaN` or infinity: not every client can print or
/// send such a value back.
pub(super) const NON_FINITE: &str = "a non-finite float (NaN or infinity) cannot be stored";

/// Refuses a value about to be written that holds a non-finite float.
pub(super) fn reject_non_finite(value: &QueryValue) -> Result<(), DbError> {
    fn finite(value: &QueryValue) -> bool {
        match value {
            QueryValue::F64(float) => float.is_finite(),
            QueryValue::List(items) => items.iter().all(finite),
            QueryValue::Set(items) => items.iter().all(finite),
            QueryValue::Map(entries) => entries.values().all(finite),
            _ => true,
        }
    }
    if finite(value) {
        Ok(())
    } else {
        Err(DbError::Validation(NON_FINITE.to_owned()))
    }
}

/// True when any executable (`EXT +1`) operand appears anywhere in `value`.
pub(super) fn dval_has_executable(value: &DVal) -> bool {
    match value {
        DVal::Executable(_) => true,
        DVal::Map(map) => map.values().any(dval_has_executable),
        DVal::Array(values) => values.iter().any(dval_has_executable),
        _ => false,
    }
}

fn field_spelling(
    id: shamir_query_types::read::FieldId,
    interner: &Interner,
) -> Result<String, String> {
    interner
        .get_str(&InternerKey::new(id.get()))
        .map(|arc| arc.to_string())
        .ok_or_else(|| format!("unregistered field id {}", id.get()))
}

fn resolve_computed_nested(
    value: &DVal,
    literal: &TMap<String, QueryValue>,
    scalars: &ScalarRegistry,
    interner: &Interner,
) -> Result<DVal, String> {
    match value {
        DVal::Executable(fv) => {
            let resolved = eval_write_value(fv, literal, scalars, interner)?;
            crate::read::numeric_row::query_value_to_dval(&resolved, interner)
                .map_err(|e| e.to_string())
        }
        DVal::Map(values) => {
            let mut out = new_map();
            for (id, child) in values {
                out.insert(
                    *id,
                    resolve_computed_nested(child, literal, scalars, interner)?,
                );
            }
            Ok(DVal::Map(out))
        }
        DVal::Array(values) => values
            .iter()
            .map(|child| resolve_computed_nested(child, literal, scalars, interner))
            .collect::<Result<Vec<_>, _>>()
            .map(DVal::Array),
        other => Ok(other.clone()),
    }
}

/// Resolve inline executable (`EXT +1`) operands in an id-keyed write
/// document (FK1 §9). Top-level executable fields are evaluated against the
/// document's literal sibling fields (fail-closed); literal entries are
/// preserved. Documents without executables are returned unchanged.
pub(super) fn resolve_computed_dval(value: &DVal, interner: &Interner) -> Result<DVal, String> {
    if !dval_has_executable(value) {
        return Ok(value.clone());
    }
    let scalars = shamir_wasm_host::builtin_scalars();
    match value {
        DVal::Map(values) => {
            let mut literal: TMap<String, QueryValue> = new_map();
            for (id, child) in values {
                let key = field_spelling(*id, interner)?;
                if matches!(child, DVal::Executable(_)) {
                    continue;
                }
                literal.insert(key, dval_to_query_value_named(child, interner)?);
            }
            let mut out = new_map();
            for (id, child) in values {
                let resolved = match child {
                    DVal::Executable(fv) => {
                        let key = field_spelling(*id, interner)?;
                        let qv = eval_write_value(fv, &literal, scalars, interner)
                            .map_err(|e| format!("computed field '{key}': {e}"))?;
                        crate::read::numeric_row::query_value_to_dval(&qv, interner)
                            .map_err(|e| e.to_string())?
                    }
                    other => resolve_computed_nested(other, &literal, scalars, interner)?,
                };
                out.insert(*id, resolved);
            }
            Ok(DVal::Map(out))
        }
        DVal::Executable(fv) => {
            let literal: TMap<String, QueryValue> = new_map();
            let qv = eval_write_value(fv, &literal, scalars, interner)
                .map_err(|e| format!("computed value: {e}"))?;
            crate::read::numeric_row::query_value_to_dval(&qv, interner).map_err(|e| e.to_string())
        }
        other => Ok(other.clone()),
    }
}

/// Convert a scalar literal `DVal` operand into its stored `InnerValue`
/// scalar (used for SET/UPDATE key fields). Non-scalar or executable
/// operands are refused — keys are scalar-only.
pub(super) fn dval_scalar_to_inner(
    value: &shamir_query_types::write::DVal,
) -> Result<InnerValue, String> {
    use shamir_query_types::write::DVal as DV;
    Ok(match value {
        DV::Null => InnerValue::Null,
        DV::Bool(v) => InnerValue::Bool(*v),
        DV::Int(v) => InnerValue::Int(*v),
        DV::Uint(v) => match QueryValue::from(*v) {
            QueryValue::Big(big) => InnerValue::Big(big),
            _ => return Err("an unsigned key field must exceed i64::MAX".to_string()),
        },
        DV::Float(v) => InnerValue::F64(*v),
        DV::String(v) => InnerValue::Str(v.clone()),
        DV::Binary(v) => InnerValue::Bin(v.clone()),
        _ => return Err("key fields must be literal scalars".to_string()),
    })
}
