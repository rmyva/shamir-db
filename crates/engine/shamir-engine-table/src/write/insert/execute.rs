use super::on_conflict::OnConflictCtx;
use crate::table_manager::TableManager;
use crate::validator_bound::{BatchFkCache, ValidatorFkCtx};
use crate::write::set::execute::project_query_value_by_ids;
use crate::write::write_helpers::{reject_non_finite, validator_failure_to_db_error, NON_FINITE};
use crate::TableResolver;
use bytes::Bytes;
use rustc_hash::FxHashMap;
use shamir_engine_query::query::write::{InsertOp, InsertedRecord, WriteResult};
use shamir_engine_validator::validator::WriteOp;
use shamir_query_types::wire::codec::wire_decode;
use shamir_query_types::wire::nesting_limit_in;
use shamir_query_types::write::DVal;
use shamir_storage::error::{DbError, DbResult};
use shamir_types::access::Actor;
use shamir_types::codecs::interned::{record_view_to_query_value, validate_keys_resolve_interner};
use shamir_types::core::interner::InternerKey;
use shamir_types::record_view::RecordView;
use shamir_types::types::record_id::RecordId;
use std::cell::RefCell;
use std::sync::OnceLock;
use std::time::Instant;

#[cfg(test)]
thread_local! {
    /// Full decodes of insert rows made on this thread.
    pub(crate) static ROW_DECODES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The one full decode of an insert row; its result is handed on.
fn decode_row(bytes: &[u8]) -> Result<DVal, impl std::fmt::Display> {
    #[cfg(test)]
    ROW_DECODES.with(|count| count.set(count.get() + 1));
    wire_decode::<DVal>(bytes)
}

/// Refuses a record nested past its decode bound as such, whatever other
/// check tripped on it first.
fn refuse_deep_record(record: &[u8]) -> DbResult<()> {
    let Err(error) = wire_decode::<DVal>(record) else {
        return Ok(());
    };
    match nesting_limit_in(&error.to_string()) {
        Some(limit) => Err(DbError::NestingTooDeep { limit }),
        None => Ok(()),
    }
}

/// #2128 — reserved filter markers that must NEVER appear as record map keys
/// on the id-keyed insert path. Spellings are authoritative from the
/// name-keyed `FilterValue` decoder (`filter_value_decoder.rs`). Detection
/// resolves each key id via the LIVE reverse interner (`get_str`) and
/// compares EXACT names — no snapshot of marker ids is taken (a snapshot
/// would race with concurrent interning and could miss or mislabel ids).
const IDMSGPACK_RESERVED_MARKERS: [&str; 7] = [
    "$ref", "$query", "$fn", "$expr", "$cond", "$param", "$event",
];

/// #2128: resolve `id` to its reserved-marker spelling, memoizing the live
/// reverse-interner lookup (`Interner::get_str` — a no-mint read; ids never
/// change names) once per distinct id across this op. Exact-name comparison
/// only.
pub(crate) fn reserved_marker_for_id(
    id: u64,
    interner: &shamir_types::core::interner::Interner,
    name_cache: &RefCell<FxHashMap<u64, Option<std::sync::Arc<str>>>>,
) -> Option<&'static str> {
    let mut cache = name_cache.borrow_mut();
    if let Some(cached) = cache.get(&id) {
        let name = cached.as_deref();
        return IDMSGPACK_RESERVED_MARKERS
            .iter()
            .find(|marker| Some(**marker) == name)
            .copied();
    }
    let resolved = interner.get_str(&InternerKey::new(id));
    let marker = IDMSGPACK_RESERVED_MARKERS
        .iter()
        .find(|candidate| Some(**candidate) == resolved.as_deref())
        .copied();
    cache.insert(id, resolved);
    marker
}

/// #2128: recursively inspect every resolved map key id in `view` (top-level
/// fields, nested maps, maps nested inside arrays), resolving each id via
/// the live reverse interner against the exact reserved marker names,
/// WITHOUT decoding the record to `QueryValue`. On the first match, fail
/// with a typed `DbError::Validation` carrying the reserved marker name and
/// the zero-based index of the offending input record within
/// `op.records_idmsgpack`.
pub(crate) fn reject_reserved_marker_keys(
    view: &RecordView<'_>,
    interner: &shamir_types::core::interner::Interner,
    name_cache: &RefCell<FxHashMap<u64, Option<std::sync::Arc<str>>>>,
    record_index: usize,
) -> Result<(), shamir_storage::error::DbError> {
    for (key, value) in view.fields() {
        let id = key.id();
        if let Some(marker) = reserved_marker_for_id(id, interner, name_cache) {
            return Err(shamir_storage::error::DbError::Validation(format!(
                "execute_insert_tx (id-keyed): reserved filter marker '{marker}' used as a record key (record {record_index})"
            )));
        }
        match value {
            shamir_types::record_view::RecordValue::Map(nested) => {
                reject_reserved_marker_keys(&nested, interner, name_cache, record_index)?;
            }
            shamir_types::record_view::RecordValue::Arr(seq) => {
                reject_reserved_marker_keys_in_seq(&seq, interner, name_cache, record_index)?;
            }
            _ => {}
        }
    }
    Ok(())
}

/// Recurse through (possibly nested) array elements, rejecting reserved
/// marker keys inside any map found at ANY depth — arrays of arrays of maps
/// included.
fn reject_reserved_marker_keys_in_seq(
    seq: &shamir_types::record_view::RawSeq<'_>,
    interner: &shamir_types::core::interner::Interner,
    name_cache: &RefCell<FxHashMap<u64, Option<std::sync::Arc<str>>>>,
    record_index: usize,
) -> Result<(), shamir_storage::error::DbError> {
    for elem in seq.iter() {
        match elem {
            shamir_types::record_view::RecordValue::Map(nested) => {
                reject_reserved_marker_keys(&nested, interner, name_cache, record_index)?;
            }
            shamir_types::record_view::RecordValue::Arr(inner) => {
                reject_reserved_marker_keys_in_seq(&inner, interner, name_cache, record_index)?;
            }
            _ => {}
        }
    }
    Ok(())
}

pub(crate) fn reject_nonliteral_values(
    value: &shamir_query_types::write::DVal,
    field: Option<shamir_query_types::read::FieldId>,
    record_index: usize,
) -> Result<(), shamir_storage::error::DbError> {
    let offending = |marker: &str| {
        let at = field
            .map(|f| format!("field id {}", f.get()))
            .unwrap_or_else(|| "the record top level".to_owned());
        shamir_storage::error::DbError::Validation(format!(
            "execute_insert_tx (id-keyed): record {record_index} {at} carries a {marker}; \
             pre-encoded records accept literal values only"
        ))
    };
    match value {
        shamir_query_types::write::DVal::Float(float) if !float.is_finite() => Err(
            DbError::Validation(format!("record {record_index}: {NON_FINITE}")),
        ),
        shamir_query_types::write::DVal::Executable(_) => {
            Err(offending("executable operand (ext tag +1)"))
        }
        shamir_query_types::write::DVal::ReflectiveKey { .. } => {
            Err(offending("reflective key (ext tag +2)"))
        }
        shamir_query_types::write::DVal::Array(values) => values
            .iter()
            .try_for_each(|child| reject_nonliteral_values(child, field, record_index)),
        shamir_query_types::write::DVal::Map(values) => {
            values.iter().try_for_each(|(key, child)| {
                if matches!(
                    child,
                    shamir_query_types::write::DVal::Executable(_)
                        | shamir_query_types::write::DVal::ReflectiveKey { .. }
                ) {
                    reject_nonliteral_values(child, Some(*key), record_index)
                } else {
                    reject_nonliteral_values(child, field, record_index)
                }
            })
        }
        _ => Ok(()),
    }
}

impl TableManager {
    /// FG-2/FG-7 optimistic-concurrency (CAS) check for
    /// `UpdateOp`/`DeleteOp::expected_version`: (1) immediate
    /// `MvccStore::version_of` comparison — ANY mismatch aborts the WHOLE
    /// op with `DbError::VersionConflict`; (2) SSI `record_read_shared`
    /// per row (Serializable-only); (3) unconditional `record_cas`,
    /// validated at commit by the Phase CAS on every entry path. No
    /// MvccStore: step 1 skipped, steps 2/3 still run.
    pub(crate) fn check_expected_version(
        &self,
        matched_ids: &[RecordId],
        expected: u64,
        tx: &shamir_tx::TxContext,
    ) -> DbResult<()> {
        let table_token = self.table_token();
        if let Some(mvcc) = self.mvcc_store_ref() {
            for id in matched_ids {
                let actual = mvcc.version_of(id.as_bytes());
                if actual != expected {
                    return Err(shamir_storage::error::DbError::VersionConflict(format!(
                        "table '{}': key {:?} expected version {} but found {}",
                        self.name(),
                        id.as_bytes(),
                        expected,
                        actual
                    )));
                }
            }
        }
        // Register each matched key as a tx read at `expected` so the
        // existing SSI validate_read_set re-check at commit catches a
        // concurrent write between this check and commit (Serializable
        // only — no-op otherwise).
        //
        // FG-7: ALSO record an independent CAS check, unconditional of
        // isolation level — validated at commit by `pre_commit_locked*`'s
        // new Phase CAS regardless of Snapshot/Serializable, closing the
        // race window on every entry path (implicit batch, explicit
        // Snapshot, explicit Serializable).
        for id in matched_ids {
            tx.record_read_shared(table_token, id.to_bytes(), expected);
            tx.record_cas(table_token, id.to_bytes(), expected);
        }
        Ok(())
    }

    /// tx-aware variant of INSERT: stages each id-keyed record via
    /// [`insert_tx_many_bytes`](Self::insert_tx_many_bytes) — no physical
    /// writes until `commit_tx` Phase 5. `op.records_idmsgpack` is the ONLY
    /// row channel (FK1 §8): each element is one BIN holding exactly one
    /// record value, maps keyed by `FieldId` storage keys. Same
    /// `WriteResult` shape; interner/counter persistence is skipped
    /// (commit_tx handles both uniformly for staged mutations).
    #[allow(clippy::too_many_arguments)]
    pub async fn execute_insert_tx(
        &self,
        op: &InsertOp,
        tx: &mut shamir_tx::TxContext,
        return_result: bool,
        resolver: Option<&dyn TableResolver>,
        actor: &Actor,
        repo: u64,
    ) -> DbResult<WriteResult> {
        let start = Instant::now();
        let interner = self.interner().get().await?;

        // `on_conflict` (atomic get-or-create) — resolve + validate the
        // target BEFORE anything is staged: typed `validation` errors,
        // zero side effects. See [`Self::resolve_on_conflict_target`].
        let conflict_target = self.resolve_on_conflict_target(op)?;
        if let Some(target) = conflict_target.as_ref() {
            // Per-record target-field presence check BEFORE any encode or
            // staging: typed `validation` error, ZERO side effects
            // (fail-closed, whole-op), on the INPUT records ($fn-injected
            // target fields are rejected like any other absent field).
            // Keys are `FieldId`s — checked by id against the raw bytes.
            for (i, buf) in op.records_idmsgpack.iter().enumerate() {
                let view = match RecordView::new(buf.as_ref()) {
                    Ok(view) => view,
                    Err(e) => {
                        refuse_deep_record(buf.as_ref())?;
                        return Err(DbError::Validation(format!(
                            "execute_insert_tx (id-keyed): malformed record bytes: {e}"
                        )));
                    }
                };
                for field in &target.fields {
                    if view.get_by_id(field.get()).is_none() {
                        refuse_deep_record(buf.as_ref())?;
                        return Err(DbError::Validation(format!(
                            "on_conflict record {i} is missing target field id {}",
                            field.get()
                        )));
                    }
                }
            }
            return self
                .execute_insert_tx_on_conflict(
                    OnConflictCtx {
                        op,
                        target,
                        return_result,
                        resolver,
                        actor,
                        repo,
                        start,
                    },
                    tx,
                )
                .await;
        }

        // #2128: idmsgpack PREFLIGHT — run the complete per-record
        // validation pass (structural `RecordView` map check,
        // `validate_keys_resolve_interner`, reserved-marker walk) BEFORE any
        // bytes are staged, so a failure can never leave partial staging
        // behind. The validated `RecordView`s are preserved and reused by
        // the staging pass and the RETURNING assembly below.
        //
        // #2128: live reverse-interner name cache, memoized once per
        // distinct key id across this op (`get_str` is a no-mint read;
        // ids do not change names).
        let name_cache: RefCell<FxHashMap<u64, Option<std::sync::Arc<str>>>> =
            RefCell::new(FxHashMap::default());
        // Each row is decoded once: the decode serves the computed operands,
        // the literal guard and the defaults/transforms stamp.
        let defaults = self.schema_defaults();
        let transforms = self.schema_transforms();
        let stamps = !defaults.is_empty() || !transforms.is_empty();
        // Set at most once per row, so that the views may borrow from it.
        let resolved_rows: Vec<OnceLock<Bytes>> = op
            .records_idmsgpack
            .iter()
            .map(|_| OnceLock::new())
            .collect();
        // Decoded map rows awaiting the stamp; empty on a rule-free table.
        let mut to_stamp: Vec<Option<DVal>> = Vec::new();
        let mut views: Vec<Option<RecordView>> = Vec::with_capacity(op.records_idmsgpack.len());
        // §8: rows re-encoded by the defaults/transforms stamp replace the
        // literal bytes here; resolved template rows also land here so the
        // staging pass uses their literal bytes.
        let mut stamped_rows: Vec<Option<Bytes>> = Vec::with_capacity(op.records_idmsgpack.len());
        for (record_index, buf) in op.records_idmsgpack.iter().enumerate() {
            // Resolve the inline executable operands (FK1 §9 templates) this
            // layer can evaluate against the row's literal sibling fields. A
            // row carrying an executable this layer does not evaluate (an
            // unbound `$param`, `$expr`, a `$ref` miss, …) stays untouched, so
            // the literal guard below refuses the whole op with the typed error
            // naming the field id. Literal rows keep their original bytes.
            let (decoded, resolved) = match decode_row(buf.as_ref()) {
                Ok(dval) if crate::write::write_helpers::dval_has_executable(&dval) => {
                    let resolved =
                        crate::write::write_helpers::resolve_computed_dval(&dval, interner)
                            .ok()
                            .and_then(|resolved| {
                                shamir_query_types::wire::codec::wire_encode(&resolved).ok()
                            })
                            .map(Bytes::from);
                    // Resolved rows are other bytes: they are decoded below.
                    let decoded = resolved.is_none().then_some(dval);
                    (decoded, resolved)
                }
                Ok(dval) => (Some(dval), None),
                Err(error) => match nesting_limit_in(&error.to_string()) {
                    Some(limit) => return Err(DbError::NestingTooDeep { limit }),
                    None => (None, None),
                },
            };
            let resolved = resolved.map(|bytes| resolved_rows[record_index].get_or_init(|| bytes));
            let row_bytes: &[u8] = match resolved {
                Some(bytes) => bytes.as_ref(),
                None => buf.as_ref(),
            };
            let decode = |decoded: Option<DVal>| match decoded {
                Some(dval) => Ok(dval),
                None => decode_row(row_bytes).map_err(|e| {
                    DbError::Validation(format!(
                        "execute_insert_tx (id-keyed): malformed record bytes: {e}"
                    ))
                }),
            };
            match RecordView::new(row_bytes) {
                Ok(view) => {
                    // 2. Security spine — reject if any key id is unresolved.
                    validate_keys_resolve_interner(&view, interner).map_err(|e| {
                        DbError::Validation(format!(
                            "execute_insert_tx (id-keyed): unresolved interner key — {e}"
                        ))
                    })?;
                    // 2a (#2128): reserved-filter-marker key rejection — a
                    // recursive, zero-copy `RecordView` walk over EVERY resolved
                    // key id (top-level fields, nested maps, maps inside arrays),
                    // each resolved through the live reverse interner and compared
                    // against the exact marker names. The full record is never
                    // decoded to `QueryValue` for this check. First hit rejects the
                    // whole op.
                    reject_reserved_marker_keys(&view, interner, &name_cache, record_index)?;
                    // fklg (#2345): the table layer admits literal rows
                    // only — the strict numeric codec decoded them; refuse
                    // any surviving executable/reflective EXT node (a caller
                    // that bypassed the batch runner's template resolution). A
                    // storage-walker-valid literal record is always
                    // `DVal`-decodable (wire §9 admits no other EXT tag), so a
                    // decode failure fails closed.
                    let dval = decode(decoded)?;
                    reject_nonliteral_values(&dval, None, record_index)?;
                    if stamps {
                        to_stamp.push(Some(dval));
                    }
                    views.push(Some(view));
                    stamped_rows.push(resolved_rows[record_index].get().cloned());
                }
                Err(_) => {
                    // §8: an already-admitted non-map record (scalar or
                    // array) stays a scalar/array — staged verbatim, never a
                    // synthetic named wrapper, and never sent to the
                    // map-only validator / marker walks.
                    let value = decode(decoded)?;
                    if matches!(value, shamir_query_types::write::DVal::Map(_)) {
                        return Err(DbError::Validation(format!(
                            "execute_insert_tx (id-keyed): record {record_index} is neither a \
                             map record nor an admitted non-map value"
                        )));
                    }
                    // fklg (#2345): a top-level executable/reflective EXT
                    // row is refused, never staged as data.
                    reject_nonliteral_values(&value, None, record_index)?;
                    if stamps {
                        // Non-map row: verbatim, no field-scoped stamp.
                        to_stamp.push(None);
                    }
                    views.push(None);
                    stamped_rows.push(resolved_rows[record_index].get().cloned());
                }
            }
        }

        // §8: defaults/transforms are applied BEFORE staging. A rule-free
        // table keeps the validated literal bytes verbatim (hot path). When
        // rules are declared, map rows are decoded → stamped → re-encoded;
        // a stamped key that is not registered fails closed instead of
        // silently interning.
        if stamps {
            let now_ns: u64 = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos() as u64;
            for (record_index, value) in to_stamp.into_iter().enumerate() {
                let Some(value @ DVal::Map(_)) = value else {
                    continue;
                };
                let mut rec =
                    crate::write::write_helpers::dval_to_query_value_named(&value, interner)
                        .map_err(|e| {
                            DbError::Validation(format!(
                                "execute_insert_tx (id-keyed): record {record_index}: {e}"
                            ))
                        })?;
                if !defaults.is_empty() {
                    crate::write::write_helpers::apply_defaults(&mut rec, interner, &defaults);
                }
                if !transforms.is_empty() {
                    crate::write::write_helpers::apply_transforms(
                        &mut rec,
                        interner,
                        &transforms,
                        shamir_wasm_host::builtin_scalars(),
                        now_ns,
                        true,
                    );
                }
                reject_non_finite(&rec)?;
                let dval = crate::read::numeric_row::query_value_to_dval(&rec, interner)?;
                let encoded = shamir_query_types::wire::codec::wire_encode(&dval)
                    .map_err(|e| DbError::Codec(e.to_string()))?;
                stamped_rows[record_index] = Some(Bytes::from(encoded));
            }
        }

        // S3: run validators on each record before staging. tx path: keys
        // resolve through the interner; the caller's `actor` is threaded so
        // a validator's cross-table reads run with the SAME privileges the
        // caller already used to reach this write (RI-7). `repo` is the
        // request-scoped repo scope slot (§B) — one context both for the
        // native adapter encoding and the WASM bridge decoding.
        //
        // L4-RV-ENGINE-3C71057D: one batch-scoped FK membership cache shared
        // by every per-row validator invocation below.
        let has_validators = {
            let bindings = self.validator_bindings();
            bindings.iter().any(|b| b.ops.contains(&WriteOp::Insert))
        };
        let fk_cache = BatchFkCache::new();
        if has_validators {
            for (record_index, view) in views.iter().enumerate() {
                let Some(view) = view else { continue };
                // Validators judge the row that will be STORED: when the
                // defaults/transforms stamp rewrote it, rebuild the lens over
                // the stamped bytes so a `required` field with a default is
                // not rejected as absent.
                let stamped_view = match stamped_rows[record_index].as_ref() {
                    Some(bytes) => Some(RecordView::new(bytes.as_ref()).map_err(|_| {
                        DbError::Validation(format!(
                            "execute_insert_tx (id-keyed): record {record_index}: stamped row is not a valid id-keyed map"
                        ))
                    })?),
                    None => None,
                };
                let validated = stamped_view.as_ref().unwrap_or(view);
                // ID-backed validation: the ViewFields lens reads the raw
                // id-keyed bytes directly — no QueryValue re-spelling. Non-map
                // rows (no lens) are not sent to the map-only validator.
                self.run_validators_views(
                    WriteOp::Insert,
                    Some(validated),
                    None,
                    actor,
                    tx,
                    ValidatorFkCtx {
                        repo,
                        repo_name: Some(op.insert_into.repo.as_str()),
                        resolver,
                        fk_cache: Some(&fk_cache),
                    },
                )
                .await
                .map_err(validator_failure_to_db_error)?;
            }
        }

        // W2d: lens-driven batched tx insert — validated bytes feed
        // `insert_tx_many_bytes` (zero-copy RecordView lens); stamped rows
        // replace the literal bytes, everything else stays verbatim.
        let mut staged: Vec<Bytes> = Vec::with_capacity(op.records_idmsgpack.len());
        for (record_index, view) in views.iter().enumerate() {
            // 2b (#1205): capture referenced ids for A8 off the SAME
            // zero-copy `RecordView` lens the preflight validated with.
            if let Some(view) = view {
                shamir_types::codecs::interned::collect_referenced_ids_from_view(
                    view,
                    &mut tx.referenced_interner_ids,
                );
            }
            match stamped_rows[record_index].take() {
                Some(encoded) => staged.push(encoded),
                None => staged.push(Bytes::copy_from_slice(
                    op.records_idmsgpack[record_index].as_ref(),
                )),
            }
        }
        let all_ids = self.insert_tx_many_bytes(&staged, tx).await?;
        if !staged.is_empty() {
            self.mark_staged_ids_captured(tx);
        }

        // Skip result-map assembly for fire-and-forget inserts
        // (return_result=false) — avoids per-row decode + map build on the
        // hot batch-insert path.
        let records = if return_result {
            let mut records: Vec<InsertedRecord> = Vec::with_capacity(all_ids.len());
            for (i, view) in views.iter().enumerate() {
                let qv = match view {
                    Some(_) => {
                        // Decode the STORED bytes, not the pre-stamp input.
                        let view = RecordView::new(staged[i].as_ref()).map_err(|e| {
                            DbError::Validation(format!(
                                "execute_insert_tx (id-keyed): malformed staged record bytes: {e}"
                            ))
                        })?;
                        record_view_to_query_value(&view, interner)?
                    }
                    // Non-map row: carry the admitted scalar/array value.
                    None => {
                        let dval: shamir_query_types::write::DVal =
                            shamir_query_types::wire::codec::wire_decode(staged[i].as_ref())
                                .map_err(|e| {
                                    DbError::Validation(format!(
                                        "execute_insert_tx (id-keyed): malformed record bytes: {e}"
                                    ))
                                })?;
                        crate::write::write_helpers::dval_to_query_value_named(&dval, interner)
                            .map_err(|e| {
                                DbError::Validation(format!(
                                    "execute_insert_tx (id-keyed): record {i}: {e}"
                                ))
                            })?
                    }
                };
                records.push(InsertedRecord {
                    id: Some(all_ids[i]),
                    fields: qv,
                });
            }
            // Optional RETURNING projection (InsertSelect.fields). When set,
            // restrict every returned row to the requested one-segment
            // field targets, compared by `FieldId` against the decoded map.
            if let Some(fields) = op.select.as_ref().and_then(|s| s.fields.as_ref()) {
                let ids: Vec<u64> = fields
                    .iter()
                    .filter_map(|t| match t {
                        shamir_query_types::read::FieldTarget::Source(p) => {
                            p.segments().first().map(|id| id.get())
                        }
                        _ => None,
                    })
                    .collect();
                for rec in records.iter_mut() {
                    rec.fields = project_query_value_by_ids(rec.fields.clone(), interner, &ids);
                }
            }
            records
        } else {
            Vec::new()
        };

        let affected = all_ids.len() as u64;
        Ok(WriteResult {
            affected,
            records,
            execution_time_us: start.elapsed().as_micros() as u64,
        })
    }
}
