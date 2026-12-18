//! Cache operations on [`Client`] — the async roundtrip glue between the
//! in-memory [`FieldMap`](crate::interner_cache::FieldMap) cache and the
//! server's `interner_dump` / `interner_touch` admin ops.
//!
//! These methods build their requests through the typed builder
//! (`shamir_query_builder::ddl::interner_*`), issue them via the existing
//! [`Client::execute`](crate::Client::execute) path, and merge the server's
//! `(name, id)` answer into the per-`(db, repo)` cache. Parsing the admin
//! payload out of `QueryResult.records` uses the QueryValue-native accessors
//! (`as_value()` / `QueryValue::get` / `as_u64` / `as_str` / `as_array`);
//! no deserialisation is involved on the read path — only QueryValue accessors.
//!
//! Full dumps and ambient deltas establish completeness; touches add sparse mappings.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::sync::Arc;

use serde::Deserialize;
use shamir_collections::{TFxMap, TMap};
use shamir_query_builder::batch::{Batch, Handle};
use shamir_query_builder::ddl;
#[cfg(test)]
use shamir_query_types::batch::{BatchOp, QueryEntry};
use shamir_query_types::batch::{BatchRequest, BatchResponse};
#[cfg(test)]
use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::read::{FieldId, OpSlot, QueryRecord, QueryResult};
use shamir_query_types::write::DVal;
#[cfg(test)]
use shamir_query_types::write::{DeleteOp, UpdateOp};
use shamir_types::codecs::interned::record_view_deintern_with;
use shamir_types::record_view::{RecordValue, RecordView};
use shamir_types::types::value::{InnerValue, QueryValue};

use crate::error::{client_batch_error, ClientError};
use crate::Client;

#[cfg(test)]
#[path = "../tests/interner/ops_tests.rs"]
mod tests;

/// Parsed `interner_dump` admin payload.
///
/// Wire shape (server handler `admin_interner.rs`):
/// ```text
/// { "interner_dump": "<repo>", "epoch": <u64>, "entries": [[id, name], ...] }
/// ```
/// (`entries` is id-first.)
#[derive(Debug)]
struct DumpPayload {
    epoch: u64,
    entries: Vec<(u64, String)>,
}

/// Parsed `interner_touch` admin payload.
///
/// Wire shape (server handler `admin_interner.rs`):
/// ```text
/// { "interner_touch": "<repo>", "epoch": <u64>, "mappings": [[name, id], ...] }
/// ```
/// (`mappings` is name-first — note the asymmetry with `entries`.)
#[derive(Debug)]
struct TouchPayload {
    epoch: u64,
    mappings: Vec<(String, u64)>,
}

/// Extract the first record of a `QueryResult` as a `QueryValue`, or return
/// a protocol error if the admin payload is absent.
///
/// `Direct` rows are returned borrowed (the common post-Stage-A path for
/// admin ops); numeric tag-22 rows have their id-keyed `DVal` map resolved
/// through the repo's `FieldMap` into a name-keyed `QueryValue` map.
fn first_record_value<'a>(
    resp: &'a BatchResponse,
    slot: OpSlot,
    field_map: &crate::interner_cache::FieldMap,
) -> Result<Cow<'a, QueryValue>, ClientError> {
    let label = format!("op slot {}", slot.0);
    let result = resp.results.get(&slot).ok_or_else(|| {
        ClientError::Protocol(format!("interner admin op: missing result for {label}"))
    })?;
    result
        .records
        .first()
        .map(|r| row_value(r, field_map))
        .ok_or_else(|| {
            ClientError::Protocol(format!("interner admin op: empty records for {label}"))
        })
}

/// View a record row as a `QueryValue`: borrowed for `Direct`, or a
/// name-keyed map resolved through `field_map` for a numeric tag-22 row.
pub(crate) fn row_value<'a>(
    record: &'a QueryRecord,
    field_map: &crate::interner_cache::FieldMap,
) -> Cow<'a, QueryValue> {
    match record {
        QueryRecord::Direct(value) => Cow::Borrowed(value),
        QueryRecord::Full(DVal::Map(fields), _) => Cow::Owned(dval_row_map(fields, field_map)),
        other => other.as_value(),
    }
}

/// Resolve a numeric tag-22 row's id-keyed `DVal` map into a name-keyed
/// `QueryValue` map. Ids missing from `field_map` fall back to their
/// decimal spelling rather than being silently dropped.
fn dval_row_map(
    fields: &TMap<FieldId, DVal>,
    field_map: &crate::interner_cache::FieldMap,
) -> QueryValue {
    let mut map = shamir_collections::new_map();
    for (id, value) in fields {
        let key = field_map
            .name_of(id.get())
            .unwrap_or_else(|| id.get().to_string());
        map.insert(key, dval_to_value(value));
    }
    QueryValue::Map(map)
}

/// Convert a `DVal` operand tree into its `QueryValue` view. Executable
/// operand nodes and reflective keys carry no literal value here and
/// resolve to `Null` (interner-admin payloads are literal data).
fn dval_to_value(dval: &DVal) -> QueryValue {
    match dval {
        DVal::Null => QueryValue::Null,
        DVal::Bool(v) => QueryValue::Bool(*v),
        DVal::Int(v) => QueryValue::Int(*v),
        // Not produced by interner-admin payloads (all scalars there are
        // signed); carried as Null rather than mis-typed.
        DVal::Uint(_) => QueryValue::Null,
        DVal::Float(v) => QueryValue::F64(*v),
        DVal::Binary(v) => QueryValue::Bin(v.clone()),
        DVal::String(v) => QueryValue::Str(v.clone()),
        DVal::Array(items) => QueryValue::List(items.iter().map(dval_to_value).collect()),
        DVal::Map(fields) => {
            let mut map = shamir_collections::new_map();
            for (id, value) in fields {
                map.insert(id.get().to_string(), dval_to_value(value));
            }
            QueryValue::Map(map)
        }
        DVal::Executable(_) | DVal::ReflectiveKey { .. } => QueryValue::Null,
    }
}

fn parse_dump_payload(v: &QueryValue, alias: &str) -> Result<DumpPayload, ClientError> {
    let epoch = v
        .get("epoch")
        .and_then(QueryValue::as_u64)
        .ok_or_else(|| ClientError::Protocol(format!("interner_dump: missing epoch ({alias})")))?;
    let entries_v = v.get("entries").ok_or_else(|| {
        ClientError::Protocol(format!("interner_dump: missing entries ({alias})"))
    })?;
    let entries = parse_id_first_pairs(entries_v, "interner_dump.entries", alias)?;
    Ok(DumpPayload { epoch, entries })
}

fn parse_touch_payload(v: &QueryValue, alias: &str) -> Result<TouchPayload, ClientError> {
    let epoch = v
        .get("epoch")
        .and_then(QueryValue::as_u64)
        .ok_or_else(|| ClientError::Protocol(format!("interner_touch: missing epoch ({alias})")))?;
    let mappings_v = v.get("mappings").ok_or_else(|| {
        ClientError::Protocol(format!("interner_touch: missing mappings ({alias})"))
    })?;
    let mappings = parse_name_first_pairs(mappings_v, "interner_touch.mappings", alias)?;
    Ok(TouchPayload { epoch, mappings })
}

/// Parse `[[id, name], ...]` pairs (dump's `entries` — id-first).
fn parse_id_first_pairs(
    v: &QueryValue,
    ctx: &str,
    alias: &str,
) -> Result<Vec<(u64, String)>, ClientError> {
    let arr = v
        .as_array()
        .ok_or_else(|| ClientError::Protocol(format!("{ctx} not an array ({alias})")))?;
    let mut out = Vec::with_capacity(arr.len());
    for pair in arr {
        let p = pair.as_array().ok_or_else(|| {
            ClientError::Protocol(format!("{ctx} element not an array ({alias})"))
        })?;
        if p.len() != 2 {
            return Err(ClientError::Protocol(format!(
                "{ctx} element not a 2-tuple ({alias})"
            )));
        }
        let id = p[0]
            .as_u64()
            .ok_or_else(|| ClientError::Protocol(format!("{ctx} id not u64 ({alias})")))?;
        let name = p[1]
            .as_str()
            .ok_or_else(|| ClientError::Protocol(format!("{ctx} name not string ({alias})")))?;
        out.push((id, name.to_string()));
    }
    Ok(out)
}

/// Parse `[[name, id], ...]` pairs (touch's `mappings` — name-first).
fn parse_name_first_pairs(
    v: &QueryValue,
    ctx: &str,
    alias: &str,
) -> Result<Vec<(String, u64)>, ClientError> {
    let arr = v
        .as_array()
        .ok_or_else(|| ClientError::Protocol(format!("{ctx} not an array ({alias})")))?;
    let mut out = Vec::with_capacity(arr.len());
    for pair in arr {
        let p = pair.as_array().ok_or_else(|| {
            ClientError::Protocol(format!("{ctx} element not an array ({alias})"))
        })?;
        if p.len() != 2 {
            return Err(ClientError::Protocol(format!(
                "{ctx} element not a 2-tuple ({alias})"
            )));
        }
        let name = p[0]
            .as_str()
            .ok_or_else(|| ClientError::Protocol(format!("{ctx} name not string ({alias})")))?;
        let id = p[1]
            .as_u64()
            .ok_or_else(|| ClientError::Protocol(format!("{ctx} id not u64 ({alias})")))?;
        out.push((name.to_string(), id));
    }
    Ok(out)
}

impl Client {
    /// Reference the interner cache registry (e.g. for builder planning).
    pub fn interner_cache(&self) -> &Arc<crate::interner_cache::InternerCacheRegistry> {
        &self.interner_cache
    }

    /// Pull the FULL current `(name, id)` dictionary for `(db, repo)` into the
    /// cache. Guards the first call with the per-`FieldMap` `OnceCell` so that
    /// concurrent first-callers share one dump roundtrip (stampede guard).
    /// Subsequent calls re-dump unconditionally (use [`refresh_repo`] for the
    /// delta path).
    pub async fn dump_repo(&self, db: &str, repo: &str) -> Result<(), ClientError> {
        let fm = self.interner_cache().get_or_create(db, repo);

        // The OnceCell coalesces concurrent initial dumps; later callers run
        // this operation unconditionally, as required by dump_repo's contract.
        fm.ensure_populated(|| {
            let fm = Arc::clone(&fm);
            let db = db.to_string();
            let repo = repo.to_string();
            async move {
                let fm = fm.clone();
                let mut batch = Batch::new();
                let handle: Handle = batch.op("_ic_dump", ddl::interner_dump().repo(&repo));
                let slot = OpSlot(handle.slot());
                let req = batch.try_build().map_err(client_batch_error)?;
                match self.execute(&db, req).await {
                    Ok(resp) => match first_record_value(&resp, slot, &fm)
                        .and_then(|v| parse_dump_payload(&v, "_ic_dump"))
                    {
                        Ok(payload) => {
                            for (id, name) in &payload.entries {
                                fm.insert_entry(name, *id);
                            }
                            fm.set_complete_epoch(payload.epoch);
                        }
                        Err(e) => return Err(e),
                    },
                    Err(e) => return Err(e),
                }
                Ok(())
            }
        })
        .await?;
        Ok(())
    }

    /// Delta refresh: pull only entries with id > the cache's completeness watermark
    /// and merge them. The response establishes the next complete watermark.
    pub async fn refresh_repo(&self, db: &str, repo: &str) -> Result<(), ClientError> {
        let fm = self.interner_cache().get_or_create(db, repo);
        let epoch = fm.epoch();
        let mut batch = Batch::new();
        let handle: Handle = batch.op("_ic_refresh", ddl::interner_dump().repo(repo).since(epoch));
        let slot = OpSlot(handle.slot());
        let resp = self
            .execute(db, batch.try_build().map_err(client_batch_error)?)
            .await?;
        let payload_value = first_record_value(&resp, slot, &fm)?;
        let payload = parse_dump_payload(&payload_value, "_ic_refresh")?;
        for (id, name) in &payload.entries {
            fm.insert_entry(name, *id);
        }
        fm.set_complete_epoch(payload.epoch.max(epoch));
        Ok(())
    }

    /// Register `names` against the server's interner for `(db, repo)` and
    /// Returns mappings in input order. Sparse mappings are cached but do not
    /// establish completeness; incomplete server responses return a protocol error.
    ///
    /// Idempotent: the server returns the existing id for a name already
    /// interned, so re-touching is a cache-confirming no-op.
    pub async fn touch_fields(
        &self,
        db: &str,
        repo: &str,
        names: &[&str],
    ) -> Result<Vec<(String, u64)>, ClientError> {
        let fm = self.interner_cache().get_or_create(db, repo);
        // Filter to unknown names — skip the roundtrip entirely if everything
        // is already cached.
        let unknown: Vec<String> = fm.missing_names(names.iter().copied());
        if unknown.is_empty() {
            // Everything already cached; return the resolved mappings.
            return Ok(names
                .iter()
                .filter_map(|n| fm.id_of(n).map(|id| (n.to_string(), id)))
                .collect());
        }
        let mut batch = Batch::new();
        let handle: Handle = batch.op(
            "_ic_touch",
            ddl::interner_touch(unknown.iter().cloned()).repo(repo),
        );
        let slot = OpSlot(handle.slot());
        let resp = self
            .execute(db, batch.try_build().map_err(client_batch_error)?)
            .await?;
        let payload_value = first_record_value(&resp, slot, &fm)?;
        let payload = parse_touch_payload(&payload_value, "_ic_touch")?;
        // Cache all received pairs without moving the completeness watermark.
        for (name, id) in &payload.mappings {
            fm.insert_sparse_entry(name, *id);
        }
        let missing: Vec<&str> = unknown
            .iter()
            .filter(|name| fm.id_of(name).is_none())
            .map(String::as_str)
            .collect();
        if !missing.is_empty() {
            return Err(ClientError::Protocol(format!(
                "interner_touch omitted requested names: {}",
                missing.join(", ")
            )));
        }
        fm.set_observed_epoch(payload.epoch);
        // Return the full input set's resolved mappings (touches + already-known).
        Ok(names
            .iter()
            .filter_map(|n| fm.id_of(n).map(|id| (n.to_string(), id)))
            .collect())
    }

    /// Resolve a field name to its interner id from the cache. `None` if the
    /// name is not yet cached (call [`dump_repo`] / [`touch_fields`] first).
    ///
    /// §9.4 guard: `name` is an opaque STRING. `"42"` resolves to the field
    /// whose name is "42"; it is NEVER parsed to the integer 42. Ids come only
    /// from server responses inserted via [`FieldMap::insert_entry`].
    pub fn resolve_field(&self, db: &str, repo: &str, name: &str) -> Option<u64> {
        self.interner_cache().get_or_create(db, repo).id_of(name)
    }

    /// Reverse lookup: interner id → field name, from the cache.
    pub fn field_name(&self, db: &str, repo: &str, id: u64) -> Option<String> {
        self.interner_cache().get_or_create(db, repo).name_of(id)
    }

    /// Merge a response's `interner_delta` into the per-`(db, repo)` cache.
    ///
    /// Cold-v2 requests advertise completeness cursors; response deltas fill maps.
    pub(crate) fn merge_interner_delta(&self, db: &str, response: &BatchResponse) {
        for (repo, delta) in &response.interner_delta {
            let fm = self.interner_cache().get_or_create(db, repo);
            for (id, name) in &delta.entries {
                fm.insert_entry(name, *id);
            }
            fm.set_complete_epoch(delta.epoch);
        }
    }

    /// Explicit pre-touch write entry (Stage 5 mode a / S-client).
    ///
    /// Walks `batch`'s insert / set(upsert) / update records, collects the
    /// field names appearing as map keys (grouped by the repo named on each
    /// op's table-ref), calls [`touch_fields`] on the unknown ones (warming
    /// the cache so the subsequent write finds them already interned on the
    /// server), then:
    ///
    /// * **v2 server** (`server_query_version >= 2`): encodes each fully-literal
    ///   (no `$fn`) INSERT record via [`query_value_to_storage_bytes`] into
    ///   `InsertOp.records_idmsgpack`; the original string-keyed values are
    ///   REMOVED from `values` (so they are not double-sent). Records containing
    ///   a `$fn` marker stay on `values` unchanged. The server returns
    ///   id-keyed rows (there is no encoding knob any more); the client
    ///   de-interns them
    ///   transparently before returning (public API stays name-keyed). §9.4: key
    ///   interning goes through `FieldMap::id_of(name)` — `"42"` resolves to the
    ///   id the server assigned to the FIELD named "42", never the integer 42.
    ///
    /// * **v1 server** (`server_query_version < 2`) or `$fn` records: the records
    ///   stay on `values` UNCHANGED (today's behaviour). No id-keyed encoding.
    ///
    /// # Encoding
    /// The server always returns id-keyed rows; `deintern_response`
    /// translates them transparently, so all rows come back as name-keyed
    /// `QueryValue` to callers.
    pub async fn execute_with_touch(
        &self,
        db: &str,
        batch: BatchRequest,
    ) -> Result<BatchResponse, ClientError> {
        // Track source repos per assigned op slot; row decoding must not
        // probe peers. Field plans are lowered by the builder against its
        // pinned dictionary (records travel as id-keyed storage bytes in
        // `InsertOp.records_idmsgpack`), so there are no spellings left to
        // pre-touch here — explicit pre-registration stays available via
        // [`Client::touch_fields`].
        let mut result_repos: TFxMap<u64, String> = TFxMap::default();
        for (slot, entry) in &batch.queries {
            if let Some(table) = entry.op.table_ref() {
                result_repos.insert(slot.0, table.repo.clone());
            }
        }

        // FK1: there is no result-encoding knob any more — the server
        // always returns id-keyed rows and `deintern_response` de-interns
        // them transparently against the per-slot repo dictionary.

        // Track source repos per slot; row decoding must not probe peers.
        let response = self.execute(db, batch).await?;

        // De-intern using the dictionary associated with each result alias.
        deintern_response(self, db, response, &result_repos).await
    }
}

/// Finding 1.4: returns `true` if the batch carries any cross-query reference
/// that requires the server's INTERMEDIATE results to stay name-keyed — namely
/// a `$query` / `$param` [`FilterValue`] anywhere in a Read/Update/Delete
/// filter, or a sub-batch op (whose `bind` map and inner queries can carry
/// refs). Such batches used to skip the (now removed) id-encoding request; the
/// (`QueryRecord::IdBytes`) intermediates are opaque to path resolution.
///
/// Mirrors the TS client's `batchHasRefs`.
#[cfg(test)]
pub(crate) fn batch_has_refs(batch: &BatchRequest) -> bool {
    batch.queries.values().any(query_entry_has_refs)
}

/// `true` if a single [`QueryEntry`] carries a `$query`/`$param` ref —
/// either in its op (RV-CLIENT-5212ED16) or in its `when` guard, which is
/// evaluated against an empty synthetic record and can legally hold a
/// `$query` ref to an earlier alias's result. A ref-bearing guard resolves
/// missing data if that result was encoded as opaque IdBytes.
#[cfg(test)]
fn query_entry_has_refs(entry: &QueryEntry) -> bool {
    entry.when.as_ref().is_some_and(filter_has_refs) || op_has_refs(&entry.op)
}

/// `true` if a single [`BatchOp`] carries a `$query`/`$param` ref or a
/// sub-batch. Recurses into nested sub-batches.
#[cfg(test)]
fn op_has_refs(op: &BatchOp) -> bool {
    match op {
        BatchOp::Read(q) => q.r#where.as_ref().is_some_and(filter_has_refs),
        BatchOp::Update(UpdateOp { where_clause, .. }) => {
            where_clause.as_ref().is_some_and(filter_has_refs)
        }
        BatchOp::Delete(DeleteOp { where_clause, .. }) => filter_has_refs(where_clause),
        // A sub-batch always depends on server-side name-keyed intermediates
        // (its `bind` map + inner queries reference the outer scope), so treat
        // any sub-batch as ref-bearing unconditionally.
        BatchOp::Batch(_) => true,
        // A ForEach loop is data-dependent like a sub-batch: its `over`
        // expression can be a `$query` ref to an earlier alias (RV-CLIENT-
        // 5212ED16) and its body executes K times against name-keyed values.
        BatchOp::ForEach(fe) => {
            fv_has_refs(&fe.over) || fe.batch.queries.values().any(query_entry_has_refs)
        }
        _ => false,
    }
}

/// `true` if a filter tree contains a `$query`/`$param` [`FilterValue`].
#[cfg(test)]
fn filter_has_refs(f: &Filter) -> bool {
    match f {
        Filter::Eq { value, .. }
        | Filter::Ne { value, .. }
        | Filter::Gt { value, .. }
        | Filter::Gte { value, .. }
        | Filter::Lt { value, .. }
        | Filter::Lte { value, .. }
        | Filter::Contains { value, .. }
        | Filter::FieldEq { value, .. } => fv_has_refs(value),
        Filter::In { values, .. }
        | Filter::NotIn { values, .. }
        | Filter::ContainsAny { values, .. }
        | Filter::ContainsAll { values, .. } => values.iter().any(fv_has_refs),
        Filter::Between { from, to, .. } => fv_has_refs(from) || fv_has_refs(to),
        Filter::And { filters } | Filter::Or { filters } => filters.iter().any(filter_has_refs),
        Filter::Not { filter } => filter_has_refs(filter),
        Filter::Computed {
            expr_args, value, ..
        } => {
            fv_has_refs(value)
                || expr_args
                    .as_ref()
                    .is_some_and(|args| args.iter().any(fv_has_refs))
        }
        // Value-vs-value comparison (RV-CLIENT-236DAD0A): both operands are
        // independently resolved via `$query`/`$param`/`$fn`/literal — the
        // ONLY comparison shape meaningful inside a `when` guard. Either
        // operand can carry a ref to an earlier alias's result.
        Filter::ValueCompare { left, right, .. } => fv_has_refs(left) || fv_has_refs(right),
        // Pattern / null / existence / index-accel operators carry no
        // FilterValue positions that can hold a $query / $param ref.
        _ => false,
    }
}

/// `true` if a [`FilterValue`] is (or recursively contains) a `$query` /
/// `$param` reference.
///
/// Recurses into `$fn`/`$expr`/`$cond` argument positions (found in @fl
/// review of task #497): `execute_with_touch` is a public API accepting an
/// arbitrary caller-built `BatchRequest` — `FilterValue::query_ref()` +
/// `FnCall::complex()`/`FilterExpr::new()`/`Cond::new()` are all public
/// builder constructors, so a caller can legally construct a
/// `$fn`/`$expr`/`$cond`-wrapped `$query`/`$param` ref. A flat (non-
/// recursing) check would silently reintroduce the finding-1.4 bug for that
/// shape. Mirrors the TS client's `hasQueryRef`, which recurses into every
/// nested object.
#[cfg(test)]
fn fv_has_refs(fv: &FilterValue) -> bool {
    match fv {
        FilterValue::QueryRef { .. } | FilterValue::Param { .. } => true,
        FilterValue::Array(items) => items.iter().any(fv_has_refs),
        FilterValue::FnCall { call } => call.args().iter().any(fv_has_refs),
        FilterValue::Expr { expr } => expr.args.iter().any(fv_has_refs),
        FilterValue::Cond { cond } => {
            filter_has_refs(&cond.condition)
                || fv_has_refs(&cond.then)
                || fv_has_refs(&cond.or_else)
        }
        _ => false,
    }
}

/// `result_repos` is indexed by assigned op slot, so shared numeric ID spaces cannot cross repositories.
async fn deintern_response(
    client: &Client,
    db: &str,
    mut response: BatchResponse,
    result_repos: &TFxMap<u64, String>,
) -> Result<BatchResponse, ClientError> {
    // Track which repos have been refreshed in this call to avoid double-refresh.
    let mut refreshed: TFxMap<String, ()> = TFxMap::default();

    // Pre-resolve maps once per op slot. This avoids constructing owned cache
    // keys for every encoded row while preserving repository provenance.
    let field_maps: TFxMap<u64, (String, Arc<crate::interner_cache::FieldMap>)> = result_repos
        .iter()
        .map(|(slot, repo)| {
            (
                *slot,
                (
                    repo.clone(),
                    client.interner_cache().get_or_create(db, repo),
                ),
            )
        })
        .collect();
    for (slot, result) in &mut response.results {
        if let Some((repo, field_map)) = field_maps.get(&slot.0) {
            deintern_query_result(client, db, repo, result, field_map, &mut refreshed).await?;
        }
    }
    Ok(response)
}

/// De-intern all `QueryRecord::IdBytes` rows in `result` in place; a
/// numeric tag-22 row (id-keyed `DVal` map) is resolved through the repo's
/// `FieldMap` into a name-keyed `Direct` row in place.
async fn deintern_query_result(
    client: &Client,
    db: &str,
    repo: &str,
    result: &mut QueryResult,
    field_map: &Arc<crate::interner_cache::FieldMap>,
    refreshed: &mut TFxMap<String, ()>,
) -> Result<(), ClientError> {
    for record in &mut result.records {
        if let QueryRecord::IdBytes(ref bytes) = *record {
            let mut value = try_deintern_map(bytes.as_ref(), field_map)?;
            if value.is_none() && !refreshed.contains_key(repo) {
                client.refresh_repo(db, repo).await?;
                refreshed.insert(repo.to_string(), ());
                value = try_deintern_map(bytes.as_ref(), field_map)?;
            }
            let qv = value.ok_or_else(|| {
                ClientError::Protocol(format!(
                    "de-intern: id-keyed row could not be resolved after refresh_repo (db={db})"
                ))
            })?;
            *record = QueryRecord::Direct(qv);
        } else if let QueryRecord::Full(DVal::Map(fields), _) = &*record {
            *record = QueryRecord::Direct(dval_row_map(fields, field_map));
        }
    }
    Ok(())
}
fn try_deintern_map(
    bytes: &[u8],
    field_map: &crate::interner_cache::FieldMap,
) -> Result<Option<QueryValue>, ClientError> {
    let invalid = || ClientError::Protocol("de-intern: malformed id-keyed row".into());
    let mut decoder = rmp_serde::Deserializer::new(std::io::Cursor::new(bytes));
    decoder.set_max_depth(128);
    InnerValue::deserialize(&mut decoder).map_err(|_| invalid())?;
    if decoder.get_ref().position() != bytes.len() as u64 {
        return Err(invalid());
    }
    let view = RecordView::new(bytes).map_err(|_| invalid())?;
    if !complete_map(&view) {
        return Err(invalid());
    }
    let resolver = |id: u64| field_map.name_of(id);
    Ok(record_view_deintern_with(&view, &resolver).ok())
}

fn complete_map(view: &RecordView<'_>) -> bool {
    let mut ids = BTreeSet::new();
    for (key, value) in view.fields() {
        if !ids.insert(key.id()) || !complete_value(&value) {
            return false;
        }
    }
    ids.len() == view.len()
}

fn complete_value(value: &RecordValue<'_>) -> bool {
    match value {
        RecordValue::Map(view) => complete_map(view),
        RecordValue::Arr(seq) => {
            let mut count = 0;
            for value in seq.iter() {
                if !complete_value(&value) {
                    return false;
                }
                count += 1;
            }
            count == seq.len()
        }
        _ => true,
    }
}

#[cfg(test)]
mod hostile_input;
