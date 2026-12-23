use shamir_engine_query::query::write::{InsertedRecord, SetOp, WriteResult};
use shamir_storage::error::DbResult;
use shamir_types::codecs::interned::{
    merge_storage_bytes, query_value_to_inner_with, query_value_to_storage_bytes,
    record_view_to_query_value,
};
use shamir_types::record_view::RecordView;
use shamir_types::types::value::{InnerValue, QueryValue, Value};
use std::time::Instant;

use crate::validator_bound::ValidatorFkCtx;
use shamir_engine_validator::validator::WriteOp;
use shamir_types::access::Actor;

use crate::read::numeric_row::query_value_to_dval_with;
use crate::table_manager::TableManager;
use crate::write::write_helpers::{
    intern_via_layered, make_layered_interner, reject_non_finite, validator_failure_to_db_error,
};
use crate::TableResolver;
impl TableManager {
    /// tx-aware SET (upsert).
    ///
    /// Locates an existing record by key fields, then either merges-updates
    /// (existing) or inserts (new record). The MERGE branch is tree-free
    /// (W3d, the SET counterpart of W3c's `execute_update_tx` cutover):
    ///
    /// - the existing record's raw storage bytes are read once via the
    ///   tx-aware byte read (`read_one_tx_bytes`);
    /// - the merge runs through `merge_storage_bytes(old_bytes, set_map)` —
    ///   byte-identical to `merge_inner_maps(existing, set_map).to_bytes()`;
    /// - change-detection is a byte compare (`new_bytes == old_bytes`);
    /// - index ops are planned through `update_tx_bytes` (zero-copy
    ///   `RecordView` lenses for old/new — no `InnerValue` tree decode);
    /// - validators run through `run_validators_qv` with `old_qv` de-interned
    ///   from the old bytes via `RecordView`, and `new_qv = old_qv + resolved
    ///   value overlay` (string-keyed — sidesteps de-interning overlay-minted
    ///   key ids, the W3c keystone pattern);
    /// - result is `record_view_to_query_value(old_view) + resolved value
    ///   overlay` wrapped as `InsertedRecord::Direct` (same keystone).
    ///
    /// The INSERT branch encodes the value via `query_value_to_storage_bytes`
    /// and stages it through `insert_tx_many_bytes` — the same tree-free
    /// machinery `execute_insert_tx` uses (no `InnerValue` record tree).
    pub async fn execute_set_tx(
        &self,
        op: &SetOp,
        tx: &mut shamir_tx::TxContext,
        resolver: Option<&dyn TableResolver>,
        actor: &Actor,
        repo: u64,
    ) -> DbResult<WriteResult> {
        let start = Instant::now();
        let batch_size = 1000;
        let interner = self.interner().get().await?;

        // Decode the ID-keyed `DVal` value (resolving inline executable
        // operands against its literal siblings) into the name-keyed overlay
        // shape (local adapter — ids must already be registered; unregistered
        // ids are a validation error, never minted).
        let resolved_dval = crate::write::write_helpers::resolve_computed_dval(&op.value, interner)
            .map_err(shamir_storage::error::DbError::Validation)?;
        let mut resolved_value: std::borrow::Cow<'_, QueryValue> = std::borrow::Cow::Owned(
            crate::write::write_helpers::dval_to_query_value_named(&resolved_dval, interner)
                .map_err(shamir_storage::error::DbError::Validation)?,
        );
        // Derive the scalar key fields from `op.key` and run the existing-record
        // lookup FIRST. `key_fields` depends only on `op.key` (never on the
        // transformed value). The MERGE-vs-INSERT decision it returns then
        // drives `is_insert` for `apply_transforms` below — this is
        // load-bearing because `AutoNowAdd` (created_at) and `ComputedDefault`
        // are INSERT-only: running them with is_insert=true on a MERGE would
        // stamp a fresh created_at into the merge overlay whenever the caller
        // omits it, silently overwriting the existing row's real creation time.
        // The key is an ID-keyed `DVal` document (FK1 §9): every entry is one
        // target field id with a literal scalar value — never interned here.
        let key_fields: Vec<(Vec<u64>, InnerValue)> = match &op.key {
            shamir_query_types::write::DVal::Map(map) => {
                let mut fields = Vec::with_capacity(map.len());
                for (id, v) in map {
                    let inner_v = crate::write::write_helpers::dval_scalar_to_inner(v)
                        .map_err(shamir_storage::error::DbError::Validation)?;
                    fields.push((vec![id.get()], inner_v));
                }
                fields
            }
            _ => {
                return Err(shamir_storage::error::DbError::Validation(
                    "SET key must be a map object".to_string(),
                ))
            }
        };

        let found = self
            .lookup_existing_for_set(&key_fields, batch_size)
            .await?;

        // Phase ②.4c / ③.2b — literal defaults and declarative transforms
        // apply AFTER the key lookup: the MERGE-vs-INSERT decision (`found`)
        // drives the transform `is_insert` gate (AutoNowAdd/ComputedDefault
        // are INSERT-only — running them on a MERGE would stamp a fresh
        // created_at into the merge overlay). Defaults keep their original
        // unconditional stamping on the SET value. Stamped on the name-keyed
        // adapter view by registered spellings (ids resolved, never minted).
        {
            let defaults = self.schema_defaults();
            if !defaults.is_empty() {
                crate::write::write_helpers::apply_defaults(
                    resolved_value.to_mut(),
                    interner,
                    &defaults,
                );
            }
            let transforms = self.schema_transforms();
            if !transforms.is_empty() {
                let now_ns: u64 = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos() as u64;
                crate::write::write_helpers::apply_transforms(
                    resolved_value.to_mut(),
                    interner,
                    &transforms,
                    shamir_wasm_host::builtin_scalars(),
                    now_ns,
                    found.is_none(),
                );
                // A computed default an INSERT refuses (a decimal, an integer
                // no uint64 holds) is not stored as text here either.
                query_value_to_dval_with(resolved_value.as_ref(), &|_| Some(1))?;
            }
        }
        reject_non_finite(&resolved_value)?;

        // Intern the (now correctly transformed) value's field names through
        // the tx overlay, then release the immutable borrow on `tx` before the
        // mutable staging calls. Two artefacts come out of this block:
        //   * `set_map` — the interned-key InnerValue overlay that
        //     `merge_storage_bytes` patches onto the old bytes (the same shape
        //     W3c's update path builds).
        //   * `new_bytes_fresh` — INSERT-branch bytes: the resolved value
        //     encoded directly via the tree-free storage encoder (same call
        //     `execute_insert_tx` makes).
        // NOTE: `resolved_value` is the name-keyed adapter view of the
        // ID-keyed `DVal` operand; every spelling was resolved FROM a
        // registered id, so the layered-interner re-encode below never
        // mints a new key.
        let (set_map, new_bytes_fresh, new_inner) = {
            let layered = make_layered_interner(interner, tx);
            let intern_fn = intern_via_layered(&layered);

            let new_inner = query_value_to_inner_with(&resolved_value, &intern_fn)
                .map_err(shamir_storage::error::DbError::from)?;
            let set_map = match &new_inner {
                InnerValue::Map(m) => m.clone(),
                _ => {
                    return Err(shamir_storage::error::DbError::Validation(
                        "SET value must be a map object".to_string(),
                    ))
                }
            };

            let new_bytes_fresh = query_value_to_storage_bytes(&resolved_value, &intern_fn)
                .map_err(shamir_storage::error::DbError::from)?;

            (set_map, new_bytes_fresh, new_inner)
        };

        // #1205: `new_inner` (built above, `layered`'s borrow of `tx` now
        // ended) is byte-identical to what `new_bytes_fresh` encodes AND is
        // the source `set_map` was cloned from — capturing its ids ONCE
        // here covers both the MERGE branch (`set_map` patched onto old
        // bytes below) and the INSERT branch (`new_bytes_fresh` staged
        // as-is), no extra decode needed.
        shamir_tx::collect_referenced_ids(&new_inner, &mut tx.referenced_interner_ids);

        // Check whether any Upsert validators are registered BEFORE the
        // merge/insert branch, mirroring `execute_update_tx`'s
        // `has_update_validators`. Both the MERGE and INSERT branches call
        // `run_validators_qv(WriteOp::Upsert, ...)` — gating on this avoids
        // the per-call de-intern when no Upsert validator is bound (audit
        // `2026-07-06-perf-hot-paths.md` §1.3).
        //
        // Note: this checks `WriteOp::Upsert` (NOT `WriteOp::Update`) because
        // both branches below invoke `run_validators_qv` with `WriteOp::Upsert`;
        // a `WriteOp::Update`-bound validator does NOT fire on the upsert path.
        let has_upsert_validators = {
            let bindings = self.validator_bindings();
            bindings.iter().any(|b| b.ops.contains(&WriteOp::Upsert))
        };

        let result_record = if let Some((id, _existing)) = found {
            // ----- MERGE branch (tree-free, mirrors W3c execute_update_tx) -----
            //
            // Read the existing record's raw storage bytes through the tx-aware
            // byte read. For the common implicit-tx path this returns the
            // committed bytes `lookup_existing_for_set` matched; for an
            // interactive tx it also reflects prior tx-staged writes to the
            // same record (read-your-writes — strictly safer than the old
            // committed-only tree lookup).
            let old_bytes = match self.read_one_tx_bytes(id, Some(&*tx)).await? {
                Some(bytes) => bytes,
                None if tx.implicit => {
                    // #2196 review fix: the implicit snapshot may simply be
                    // stale — a concurrent writer may have committed a row
                    // matching this key between snapshot creation and this
                    // read (the FIRST `lookup_existing_for_set` already found
                    // `found`; the snapshot read missing it means the snapshot
                    // is out of date). Surface the typed
                    // `ImplicitSetSnapshotRace` signal immediately and let the
                    // caller's bounded retry re-evaluate everything from a
                    // fresh snapshot. No second lookup here: the committed key
                    // may vanish between reads too — a fresh-snapshot retry
                    // then takes the insert path. For interactive txs the
                    // miss is genuine (read-your-writes found nothing) and
                    // still surfaces `NotFound`.
                    return Err(shamir_storage::error::DbError::ImplicitSetSnapshotRace);
                }
                None => {
                    return Err(shamir_storage::error::DbError::NotFound(format!(
                        "execute_set_tx: existing record vanished before merge: {id:?}"
                    )));
                }
            };

            // Byte-level merge: patch old_bytes with the interned set overlay.
            // Produces bytes identical to merge_inner_maps(existing, set_map).to_bytes().
            let new_bytes = merge_storage_bytes(&old_bytes, &set_map)?;

            // Change detection: a no-op set yields identical bytes (the merge
            // copies old value spans verbatim when no key is patched), so byte
            // equality is safe for this "patched from old" shape.
            let changed = new_bytes.as_ref() != old_bytes.as_ref();

            if changed {
                if has_upsert_validators {
                    // S3: run validators before staging — ID-BACKED, over the
                    // EXACT merged bytes that will be staged. `ViewFields`
                    // maps FieldIds straight to storage keys (no spelling), so
                    // tx-overlay-staged ids in previously staged old bytes
                    // resolve fine; the base-only interner is touched only by
                    // the WASM materialisation path (`to_query_value`), which
                    // fails closed (typed invocation fault) on overlay-only
                    // ids instead of misreading them.
                    let old_view = RecordView::new(old_bytes.as_ref()).map_err(|e| {
                        shamir_storage::error::DbError::Codec(format!(
                            "execute_set_tx: RecordView for validator old: {e}"
                        ))
                    })?;
                    let new_view = RecordView::new(new_bytes.as_ref()).map_err(|e| {
                        shamir_storage::error::DbError::Codec(format!(
                            "execute_set_tx: RecordView for validator new: {e}"
                        ))
                    })?;
                    self.run_validators_views(
                        WriteOp::Upsert,
                        Some(&new_view),
                        Some(&old_view),
                        actor,
                        tx,
                        ValidatorFkCtx {
                            repo,
                            repo_name: Some(op.set.repo.as_str()),
                            resolver,
                            // SET (upsert) handles one record per call — no
                            // batch-scoped FK membership cache to share.
                            fk_cache: None,
                        },
                    )
                    .await
                    .map_err(validator_failure_to_db_error)?;
                }

                // Stage the merged bytes + index ops through the zero-copy
                // lens path (no InnerValue tree decode, no value.to_bytes()).
                // #1205: `new_bytes`'s new content (`set_map`) had its ids
                // captured above, before this branch.
                self.update_tx_bytes(id, &old_bytes, new_bytes, &mut *tx, true)
                    .await?;
            }

            // Result: old record (base-interned keys — always safe to
            // decode) overlaid with the string-keyed resolved SET fields.
            // Decoding new_bytes via the base interner would fail when op.value
            // introduces brand-new field names interned only into the tx overlay.
            //
            // The validator path no longer builds a reusable QueryValue (it is
            // view-backed now), so old bytes are de-interned here once for the
            // result row (committed keys — always safe).
            let base_qv = {
                let old_view = RecordView::new(old_bytes.as_ref()).map_err(|e| {
                    shamir_storage::error::DbError::Codec(format!(
                        "execute_set_tx: RecordView for result: {e}"
                    ))
                })?;
                record_view_to_query_value(&old_view, interner)?
            };
            let mut m = match base_qv {
                Value::Map(m) => m,
                _ => shamir_types::types::common::new_map(),
            };
            if let Value::Map(overlay) = resolved_value.as_ref() {
                for (k, v) in overlay {
                    m.insert(k.clone(), v.clone());
                }
            }
            m.insert("_created".to_string(), QueryValue::Bool(false));
            InsertedRecord {
                id: None,
                fields: QueryValue::Map(m),
            }
        } else {
            // ----- INSERT branch (tree-free, mirrors execute_insert_tx) -----
            //
            // Validators run ID-BACKED over the exact staged bytes
            // (`new_bytes_fresh` — already encoded above).
            {
                let new_view = RecordView::new(new_bytes_fresh.as_ref()).map_err(|e| {
                    shamir_storage::error::DbError::Codec(format!(
                        "execute_set_tx: RecordView for validator new: {e}"
                    ))
                })?;
                self.run_validators_views(
                    WriteOp::Upsert,
                    Some(&new_view),
                    None,
                    actor,
                    tx,
                    ValidatorFkCtx {
                        repo,
                        repo_name: Some(op.set.repo.as_str()),
                        resolver,
                        // SET (upsert) handles one record per call — no
                        // batch-scoped FK membership cache to share.
                        fk_cache: None,
                    },
                )
                .await
                .map_err(validator_failure_to_db_error)?;
            }

            // Stage the pre-encoded bytes through the lens-driven batch insert
            // (single-element slice). No InnerValue record tree is built.
            let ids = self
                .insert_tx_many_bytes(std::slice::from_ref(&new_bytes_fresh), tx)
                .await?;
            // #1205: `new_bytes_fresh`'s ids were captured above (same
            // `new_inner` tree `set_map` was cloned from).
            self.mark_staged_ids_captured(tx);
            let id = ids.into_iter().next().ok_or_else(|| {
                shamir_storage::error::DbError::Internal(
                    "execute_set_tx: insert_tx_many_bytes returned no id".to_string(),
                )
            })?;
            // Result from the original resolved value (string-keyed — no
            // overlay-id reverse lookup). For map values, overlay _created
            // directly; for non-map, wrap in {_value, _created}.
            let mut m = match resolved_value.as_ref() {
                Value::Map(fields) => fields.clone(),
                other => {
                    let mut wrap = shamir_types::types::common::new_map();
                    wrap.insert("_value".to_string(), other.clone());
                    wrap
                }
            };
            m.insert("_created".to_string(), QueryValue::Bool(true));
            InsertedRecord {
                id: Some(id),
                fields: QueryValue::Map(m),
            }
        };

        Ok(WriteResult {
            affected: 1,
            records: vec![result_record],
            execution_time_us: start.elapsed().as_micros() as u64,
        })
    }
}

/// Apply an optional field projection to a de-interned `QueryValue::Map`,
/// selecting the rows' map keys by resolving each requested one-segment
/// field target's `FieldId` through the repo interner (`get_str` — a
/// no-mint read). This is a LOCAL result adapter: the decoded row map is
/// keyed by spellings, so the projection must spell the requested ids to
/// match; unresolved ids select nothing (never a synthesized key).
pub(crate) fn project_query_value_by_ids(
    value: QueryValue,
    interner: &shamir_types::core::interner::Interner,
    ids: &[u64],
) -> QueryValue {
    let Value::Map(src) = value else {
        return value;
    };
    let mut out: shamir_types::types::common::TMap<String, Value<String>> =
        shamir_types::types::common::new_map();
    for id in ids {
        let Some(key) = interner
            .get_str(&shamir_types::core::interner::InternerKey::new(*id))
            .map(|arc| arc.to_string())
        else {
            continue;
        };
        if let Some(v) = src.get(&key) {
            out.insert(key, v.clone());
        }
    }
    QueryValue::Map(out)
}
