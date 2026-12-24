#[cfg(test)]
use crate::engine::function::NetGateway;
use crate::engine::function::{DbGateway, DbGatewayError};
use crate::engine::query::batch::{BatchError, BatchLimits, BatchOp, BatchRequest, BatchResponse};
use crate::engine::query::read::ReadQuery;
use crate::engine::query::write::InsertOp;
use crate::engine::query::{Filter, FilterValue, TableRef};
use crate::types::value::QueryValue;
use crate::{access::Actor, shamir_db::execute::CALLER_POLICY, shamir_db::shamir_db::ShamirDb};
use async_trait::async_trait;
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::write::dict::{
    named_row, named_scalar_row, DictionarySnapshot, FieldNames, SlotLabels,
};
use shamir_query_builder::write::DictError;
use shamir_query_types::batch::{BatchTreeVisitor, ExecPolicy};
use shamir_query_types::read::{FieldId, OpSlot, QueryRecord, ScopeTable};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::preflight::check_batch_request_body;
use shamir_query_types::write::DVal;
use shamir_types::core::interner::quota::{
    MAX_REPO_REGISTRATION_BYTES, MAX_REPO_REGISTRATION_NAMES,
};
use std::rc::Rc;
#[cfg(test)]
use std::sync::Arc;

use super::guest_insert;
use super::guest_ops;

/// [`DbGateway`] implementation that routes through [`ShamirDb::execute`].
///
/// Each method builds a single-op [`BatchRequest`] and submits it via
/// `execute`, which commits independently (autocommit-per-op).
///
/// # Re-entrancy note
///
/// This gateway is created only for function invocations. `execute` rejects
/// any `Call` in the request tree before dispatch: invoking a function from
/// here would create a fresh `FnCtx` and reset the active call stack, depth,
/// and fuel accounting. The batch executor independently rejects `Call` ops
/// inside transactional batches. Gateway operations execute independently;
/// they do not inherit an enclosing transaction.
pub(in crate::shamir_db::shamir_db::db) struct FacadeDbGateway {
    pub(in crate::shamir_db::shamir_db::db) shamir: ShamirDb,
    pub(in crate::shamir_db::shamir_db::db) db_name: String,
    /// Effective actor of the invoking function (caller, or function owner
    /// under setuid).  The gateway runs the function's DB access AS this
    /// actor so per-table ACLs apply — NOT as System.
    pub(in crate::shamir_db::shamir_db::db) actor: Actor,
}

impl FacadeDbGateway {
    /// Convert a [`QueryValue`] scalar into a [`FilterValue`] for use in a
    /// `Filter::Eq` predicate. Unsupported values retain the field-specific
    /// error classification expected by the function gateway.
    fn qv_to_filter_value(val: &QueryValue, field: &str) -> Result<FilterValue, String> {
        match val {
            QueryValue::Null => Ok(FilterValue::Null),
            QueryValue::Bool(v) => Ok(FilterValue::Bool(*v)),
            QueryValue::Int(v) => Ok(FilterValue::Int(*v)),
            QueryValue::F64(v) => Ok(FilterValue::Float(*v)),
            QueryValue::Str(v) => Ok(FilterValue::String(v.clone())),
            QueryValue::Bin(v) => Ok(FilterValue::Binary(v.clone())),
            QueryValue::List(_) => Err(format!("unsupported key value List for field {field}")),
            QueryValue::Map(_) => Err(format!("unsupported key value Map for field {field}")),
            QueryValue::Set(_) => Err(format!("unsupported key value Set for field {field}")),
            QueryValue::Dec(_) => Err(format!("unsupported key value Dec for field {field}")),
            QueryValue::Big(_) => Err(format!("unsupported key value Big for field {field}")),
        }
    }

    /// Execute as the function's actor under the policy of the calling
    /// request; a direct embedded invocation has no server policy.
    async fn run(&self, request: &BatchRequest) -> Result<BatchResponse, BatchError> {
        let policy = CALLER_POLICY
            .try_with(ExecPolicy::clone)
            .unwrap_or(ExecPolicy::EMBEDDED);
        self.shamir
            .execute_with_policy(self.actor.clone(), &self.db_name, request, policy)
            .await
    }

    /// Resolve the [`RepoInstance`] the gateway targets, or a refusal.
    async fn repo_instance(
        &self,
        repo: &str,
    ) -> Result<shamir_engine::repo::repo_instance::RepoInstance, String> {
        let db = self
            .shamir
            .get_db(&self.db_name)
            .ok_or_else(|| format!("Database '{}' not found", self.db_name))?;
        db.get_repo(repo)
            .ok_or_else(|| format!("Repository '{}.{}' not found", self.db_name, repo))
    }

    /// Build a [`FieldResolver`] scope for the given textual spellings from
    /// the repo's published dictionary (the repo interner). A spelling not
    /// yet in the dictionary is registered through the same touch path,
    /// quotas and durability ordinary clients use (FK1 §B.4/B.5; owner
    /// question #2327: request inputs may mint) — `register_missing_spellings`
    /// is the single flip point for forbidding guest registration. A
    /// read-only actor is refused the registration (the touch path checks
    /// Write on the repo), never silently served.
    async fn field_resolver(
        &self,
        repo: &str,
        fields: &[String],
    ) -> Result<Rc<dyn FieldResolver>, DbGatewayError> {
        // Before any name is looked up: whether a repository's dictionary
        // holds it is not for a caller who may not read the dictionary.
        if !fields.is_empty() {
            self.authorize_dictionary(repo, false).await?;
        }
        let mut dict = LocalFieldDictionary::new();
        let mut missing: Vec<String> = Vec::new();
        {
            let instance = self
                .repo_instance(repo)
                .await
                .map_err(DbGatewayError::Execution)?;
            let mgr = instance
                .repo_interner()
                .await
                .map_err(|e| DbGatewayError::Execution(e.to_string()))?;
            let interner = mgr
                .get()
                .await
                .map_err(|e| DbGatewayError::Execution(e.to_string()))?;
            for field in fields {
                match interner.get_ind(field.as_str()) {
                    Some(key) => {
                        let id = FieldId::new(key.id()).ok_or_else(|| {
                            DbGatewayError::Execution(format!("interned id for {field:?} is zero"))
                        })?;
                        dict.touch(field, id).map_err(|e| {
                            DbGatewayError::Execution(format!(
                                "field dictionary touch failed for {field:?}: {e}"
                            ))
                        })?;
                    }
                    None => missing.push(field.clone()),
                }
            }
        }
        if !missing.is_empty() {
            for (id, name) in self.register_missing_spellings(repo, &missing).await? {
                let id = FieldId::new(id).ok_or_else(|| {
                    DbGatewayError::Execution(format!("interned id for {name:?} is zero"))
                })?;
                dict.touch(&name, id).map_err(|e| {
                    DbGatewayError::Execution(format!(
                        "field dictionary touch failed for {name:?}: {e}"
                    ))
                })?;
            }
        }
        for field in fields {
            if dict.field(field.as_str()).is_err() {
                return Err(DbGatewayError::Execution(format!(
                    "unknown field spelling {field:?}"
                )));
            }
        }
        Ok(Rc::new(dict))
    }

    // OWNER QUESTION #2327 STILL OPEN: this is the only place a direct
    // intrinsic (`db_get`/`db_query` filter) can mint new field ids. Flip
    // to fail-closed by returning the refusal here WITHOUT calling
    // `touch_fields_payload`. Recommendation: keep allowing (the touch
    // path enforces Write on the repo, registration limits and quota).
    /// Register the missing request spellings through the ordinary touch
    /// path and return the `(id, name)` pairs it assigned.
    async fn register_missing_spellings(
        &self,
        repo: &str,
        missing: &[String],
    ) -> Result<Vec<(u64, String)>, DbGatewayError> {
        let blob = QueryValue::List(
            missing
                .iter()
                .map(|name| QueryValue::Str(name.clone()))
                .collect(),
        )
        .to_bytes()
        .map_err(|e| DbGatewayError::Execution(format!("field touch names encode error: {e}")))?;
        let payload = self.touch_fields_payload(repo, blob.as_ref()).await?;
        let snapshot = DictionarySnapshot::decode(repo, &payload).map_err(|e| {
            DbGatewayError::Execution(format!(
                "field touch reply for repo {repo:?} failed to decode: {e}"
            ))
        })?;
        Ok(snapshot.pairs)
    }

    /// One record's id-keyed storage MessagePack BIN for a guest insert
    /// document (FK1 §8). Unlike the read-path resolver this MINTS ids for
    /// new spellings via `touch_ind` — the batch runner's commit_tx persists
    /// the dictionary delta uniformly.
    async fn record_idmsgpack(
        &self,
        repo: &str,
        doc: &QueryValue,
    ) -> Result<shamir_query_types::write::ByteBuf, DbGatewayError> {
        let repo_instance = self
            .repo_instance(repo)
            .await
            .map_err(DbGatewayError::Execution)?;
        let mgr = repo_instance
            .repo_interner()
            .await
            .map_err(|e| DbGatewayError::Execution(e.to_string()))?;
        let interner = mgr
            .get()
            .await
            .map_err(|e| DbGatewayError::Execution(e.to_string()))?;
        let intern_key =
            |name: &str| shamir_types::codecs::interned::common::intern_string_key(interner, name);
        shamir_types::codecs::interned::query_value_to_storage_bytes(doc, &intern_key)
            .map(shamir_query_types::write::ByteBuf::from)
            .map_err(|e| DbGatewayError::Execution(e.to_string()))
    }

    /// Authorize one store-resource access for `repo`; a denial is a
    /// [`DbGatewayError::Permission`] carrying the `access_denied` code
    /// (same resource path and action semantics as the admin interner ops).
    /// Reading the dictionary of `repo`, or (`registers`) adding names to it.
    async fn authorize_dictionary(
        &self,
        repo: &str,
        registers: bool,
    ) -> Result<(), DbGatewayError> {
        let (actor, db) = (&self.actor, &self.db_name);
        let outcome = if registers {
            self.shamir
                .authorize_dictionary_write(actor, db, repo)
                .await
        } else {
            self.shamir.authorize_dictionary_read(actor, db, repo).await
        };
        outcome.map_err(|e| DbGatewayError::Permission {
            message: e.to_string(),
            code: Some("access_denied".to_string()),
            source: Box::new(e),
        })
    }

    /// The reverse dictionary (FK1 §B.2/B.4) for reply-row conversion:
    /// published id → spelling, read directly off the repo interner (no
    /// write admission — reading the interner never mints).
    async fn reply_names(&self, repo: &str) -> Result<FieldNames, DbGatewayError> {
        let instance = self
            .repo_instance(repo)
            .await
            .map_err(DbGatewayError::Execution)?;
        let mgr = instance
            .repo_interner()
            .await
            .map_err(|e| DbGatewayError::Execution(e.to_string()))?;
        let interner = mgr
            .get()
            .await
            .map_err(|e| DbGatewayError::Execution(e.to_string()))?;
        let snapshot = interner
            .dictionary_snapshot(0)
            .map_err(|e| DbGatewayError::Execution(e.to_string()))?;
        let pairs = snapshot
            .entries
            .iter()
            .map(|(key, name)| {
                FieldId::new(key.id())
                    .map(|id| (id, name.as_str()))
                    .ok_or_else(|| {
                        DbGatewayError::Execution(
                            "response field has no spelling in the repository dictionary"
                                .to_string(),
                        )
                    })
            })
            .collect::<Result<Vec<_>, DbGatewayError>>()?;
        FieldNames::from_pairs(pairs).map_err(Self::dict_error)
    }

    /// Scrub a [`DictError`] into a guest-facing gateway error: the
    /// in-process interner is live, so an unknown id has no spelling and
    /// the message must NEVER contain a numeric id.
    fn dict_error(e: DictError) -> DbGatewayError {
        match e {
            DictError::UnknownFieldId(_) | DictError::InvalidFieldId(_) => {
                DbGatewayError::Execution(
                    "response field has no spelling in the repository dictionary".to_string(),
                )
            }
            DictError::UnknownOutputSlot(_) => {
                DbGatewayError::Execution("guest reply cannot carry projected rows".to_string())
            }
            other => DbGatewayError::Execution(other.to_string()),
        }
    }

    /// Convert one numeric reply row to its name-keyed [`QueryValue`]
    /// through the reverse dictionary.
    fn named_reply_row(
        record: &QueryRecord,
        names: &FieldNames,
    ) -> Result<QueryValue, DbGatewayError> {
        match record {
            QueryRecord::Full(DVal::Map(_), _) | QueryRecord::Projection(_, _) => {
                named_row(record, names, &SlotLabels::default())
                    .map(QueryValue::Map)
                    .map_err(Self::dict_error)
            }
            QueryRecord::Full(_, _) | QueryRecord::Result(_, _) => {
                named_scalar_row(record, names).map_err(Self::dict_error)
            }
            QueryRecord::Direct(value) => Ok(value.clone()),
            QueryRecord::Inserted(record) => Ok(record.fields.clone()),
            _ => Err(DbGatewayError::Execution(
                "unsupported reply row".to_string(),
            )),
        }
    }

    /// Convert every row of one reply with the repo's reverse dictionary.
    fn named_reply_rows(
        records: &[QueryRecord],
        names: &FieldNames,
    ) -> Result<Vec<QueryValue>, DbGatewayError> {
        records
            .iter()
            .map(|record| Self::named_reply_row(record, names))
            .collect()
    }

    /// Encoded [`DictionarySnapshot`] payload for `repo`, carrying entries
    /// with id > `since` from the live dictionary (FK1 §B.2/B.4). Read
    /// sufficient — the gateway never mints. A `since` above the
    /// contiguous dictionary is an execution refusal.
    async fn dictionary_payload(&self, repo: &str, since: u64) -> Result<Vec<u8>, DbGatewayError> {
        self.authorize_dictionary(repo, false).await?;
        let instance = self
            .repo_instance(repo)
            .await
            .map_err(DbGatewayError::Execution)?;
        let permit = instance
            .write_domain()
            .admit()
            .await
            .map_err(|e| DbGatewayError::Execution(e.to_string()))?;
        let fence = instance
            .dictionary_incarnation_admitted(&permit)
            .await
            .map_err(|e| DbGatewayError::Execution(e.to_string()))?;
        let mgr = instance
            .repo_interner()
            .await
            .map_err(|e| DbGatewayError::Execution(e.to_string()))?;
        let interner = mgr
            .get()
            .await
            .map_err(|e| DbGatewayError::Execution(e.to_string()))?;
        let snapshot = interner.dictionary_snapshot(since).map_err(|_| {
            DbGatewayError::Execution(
                "dictionary cursor is ahead of the contiguous dictionary".to_string(),
            )
        })?;
        let pairs = snapshot
            .entries
            .iter()
            .map(|(key, name)| (key.id(), name.as_str().to_owned()))
            .collect();
        DictionarySnapshot {
            repo: repo.to_owned(),
            inc: fence.incarnation,
            watermark: snapshot.watermark,
            pairs,
        }
        .encode()
        .map_err(|e| DbGatewayError::Execution(e.to_string()))
    }

    /// Register field NAMES minting ids server-side (FK1 §B.4): the same
    /// registration limits, quota accounting and durable persistence as
    /// the admin interner-touch op, with the reply naming every requested
    /// spelling. Registration-limit violations name the offending FIELD.
    async fn touch_fields_payload(
        &self,
        repo: &str,
        names_blob: &[u8],
    ) -> Result<Vec<u8>, DbGatewayError> {
        let value = QueryValue::from_bytes(names_blob).map_err(|e| {
            DbGatewayError::Execution(format!("touch_fields: names decode error: {e}"))
        })?;
        let raw = match value {
            QueryValue::List(items) => {
                let mut raw: Vec<String> = Vec::with_capacity(items.len());
                for item in items {
                    match item {
                        QueryValue::Str(name) => raw.push(name),
                        _ => {
                            return Err(DbGatewayError::Execution(
                                "touch_fields: names must be strings".to_string(),
                            ))
                        }
                    }
                }
                raw
            }
            _ => {
                return Err(DbGatewayError::Execution(
                    "touch_fields: names must be a list of strings".to_string(),
                ))
            }
        };
        let names = guest_insert::normalize_registration_names(raw)?;
        self.authorize_dictionary(repo, true).await?;
        let instance = self
            .repo_instance(repo)
            .await
            .map_err(DbGatewayError::Execution)?;
        let permit = instance
            .write_domain()
            .admit()
            .await
            .map_err(|e| DbGatewayError::Execution(e.to_string()))?;
        let fence = instance
            .dictionary_incarnation_admitted(&permit)
            .await
            .map_err(|e| DbGatewayError::Execution(e.to_string()))?;
        let mgr = instance
            .repo_interner()
            .await
            .map_err(|e| DbGatewayError::Execution(e.to_string()))?;
        let interner = mgr
            .get()
            .await
            .map_err(|e| DbGatewayError::Execution(e.to_string()))?;
        let mut pairs: Vec<(u64, String)> = Vec::with_capacity(names.len());
        for name in &names {
            let usage = interner.quota_usage();
            let is_new = interner.get_ind(name).is_none();
            let bytes = u64::try_from(name.len()).unwrap_or(u64::MAX);
            if is_new
                && (usage.0 >= MAX_REPO_REGISTRATION_NAMES
                    || usage.1.saturating_add(bytes) > MAX_REPO_REGISTRATION_BYTES)
            {
                mgr.persist()
                    .await
                    .map_err(|e| DbGatewayError::Execution(e.to_string()))?;
                return Err(registration_quota_error(name));
            }
            match interner.touch_ind(name) {
                Ok(touch) => {
                    let id = touch.into_key().id();
                    if interner.require_issued_id(id).is_err() {
                        return Err(DbGatewayError::Execution(format!(
                            "field registration rejected: {name}"
                        )));
                    }
                    pairs.push((id, name.clone()));
                }
                Err(_) => {
                    mgr.persist()
                        .await
                        .map_err(|e| DbGatewayError::Execution(e.to_string()))?;
                    return Err(registration_quota_error(name));
                }
            }
        }
        mgr.persist()
            .await
            .map_err(|e| DbGatewayError::Execution(e.to_string()))?;
        DictionarySnapshot {
            repo: repo.to_owned(),
            inc: fence.incarnation,
            watermark: interner.max_published_id(),
            pairs,
        }
        .encode()
        .map_err(|e| DbGatewayError::Execution(e.to_string()))
    }

    /// The request scope table entry for one repo route (FK1 §B.6): the repo
    /// name plus its live dictionary incarnation, sourced the same way the
    /// engine does — under write-domain admission, from the durable repo
    /// identity (`RepoWriteDomain` is the single source of the incarnation).
    /// A request without the scope entry for a written repo is refused by the
    /// engine (`unknown_repo_scope`), so every gateway-built request carries
    /// it.
    async fn scope_for(&self, repo: &str) -> Result<ScopeTable, String> {
        let instance = self.repo_instance(repo).await?;
        let permit = instance
            .write_domain()
            .admit()
            .await
            .map_err(|e| e.to_string())?;
        let fence = instance
            .dictionary_incarnation_admitted(&permit)
            .await
            .map_err(|e| e.to_string())?;
        Ok(ScopeTable {
            repo: repo.to_string(),
            incarnation: fence.incarnation.to_vec(),
        })
    }

    /// Convert a `QueryValue` key into a [`Filter`] suitable for a `ReadQuery`.
    ///
    /// Key convention:
    /// - `QueryValue::Map` → conjunction of `Eq` filters on each entry.
    /// - Scalar `QueryValue` (e.g. `Int`, `Str`) → `Eq` on the `"id"` field.
    ///
    /// Returns `None` for an empty map (match-all / no filter). Field
    /// spellings are lowered to `FieldTarget`s through the caller's
    /// dictionary `scope` — the numeric wire (FK1) carries ids only, so a
    /// textual spelling absent from the repo dictionary is a refusal.
    fn key_to_filter(
        scope: &dyn FieldResolver,
        key: &QueryValue,
    ) -> Result<Option<Filter>, String> {
        match key {
            QueryValue::Map(entries) => {
                if entries.is_empty() {
                    return Ok(None);
                }
                let filters: Vec<_> = entries
                    .iter()
                    .map(|(field, value)| {
                        shamir_query_builder::filter::eq(
                            scope,
                            vec![field.clone()],
                            Self::qv_to_filter_value(value, field)?,
                        )
                        .map_err(|e| e.to_string())
                    })
                    .collect::<Result<_, String>>()?;
                Ok(Some(if filters.len() == 1 {
                    filters.into_iter().next().expect("one filter")
                } else {
                    shamir_query_builder::filter::and(filters)
                }))
            }
            value => {
                let filter = shamir_query_builder::filter::eq(
                    scope,
                    "id",
                    Self::qv_to_filter_value(value, "id")?,
                )
                .map_err(|e| e.to_string())?;
                Ok(Some(filter))
            }
        }
    }

    /// Collect every textual field spelling a guest key needs lowered:
    /// each `QueryValue::Map` key, or the `"id"` convention target for a
    /// scalar key. A composite (`Map`) key is lowered per-entry only — its
    /// entries never include the `"id"` target, so an un-interned `"id"` does
    /// not refuse a composite-key `db_get`.
    fn filter_fields(key: &QueryValue) -> Vec<String> {
        match key {
            QueryValue::Map(entries) => entries.keys().cloned().collect(),
            _ => vec!["id".to_owned()],
        }
    }

    fn table_ref(repo: &str, table: &str) -> TableRef {
        if repo == "main" {
            TableRef::new(table)
        } else {
            TableRef::with_repo(repo, table)
        }
    }

    /// Construct a read through the query builder, preserving today's defaults.
    fn read_query(repo: &str, table: &str, filter: Option<Filter>) -> Result<ReadQuery, String> {
        let query = if repo == "main" {
            shamir_query_builder::Query::from(table)
        } else {
            shamir_query_builder::Query::with_repo(repo, table)
        };
        let query = match filter {
            Some(filter) => query.where_(filter),
            None => query,
        };
        query.build().map_err(|e| e.to_string())
    }

    /// Assemble the one-operation request with EVERY batch field set to
    /// today's value explicitly (RV-DB-C2DCAC96): via builder setters where
    /// they exist, else by overriding the built [`BatchRequest`] fields. The
    /// scope table entry for `repo` is attached after build (FK1 §B.6): the
    /// engine refuses any write whose repo route is missing from the scope
    /// table (`unknown_repo_scope`).
    async fn request(&self, repo: &str, alias: &str, op: BatchOp) -> Result<BatchRequest, String> {
        let mut batch = shamir_query_builder::batch::Batch::new();
        batch.id(0);
        batch.return_only([alias]);
        match op {
            BatchOp::Read(query) => {
                batch.query(alias, query);
            }
            BatchOp::Insert(insert) => {
                batch.insert(alias, insert);
            }
            _ => unreachable!("gateway request operation kind is fixed"),
        }
        let mut request = batch.build();
        // The builder has no "unset to None" setters; these four plus the
        // transaction flags default to None/false in Batch::new() and must
        // stay exactly that, so they are pinned explicitly here.
        request.name = None;
        request.transactional = false;
        request.isolation = None;
        request.visibility_wait = None;
        request.durability = None;
        request.index_visibility = None;
        request.return_all = false;
        request.limits = BatchLimits::default();
        request.scopes = vec![self.scope_for(repo).await?];
        Ok(request)
    }
}

/// Classify the gateway failure while retaining the original batch error.
///
/// `unknown_table` deliberately has NO arm: a table-Read ACL denial and an
/// absent table both carry that code (read-refusal parity — see
/// `Authorized::authorize` and `validate_tables`), so both classify as the
/// same generic [`DbGatewayError::ExecutionSource`] and a guest cannot tell
/// the two apart from the error KIND.
pub(crate) fn classify_batch_error(e: BatchError) -> DbGatewayError {
    match &e {
        BatchError::QueryError {
            message,
            code: Some(code),
            ..
        } if code == "not_found" => DbGatewayError::NotFound {
            message: message.clone(),
            code: e.code().map(str::to_owned),
            source: Box::new(e),
        },
        BatchError::QueryError {
            message,
            code: Some(code),
            ..
        } if code == "access_denied" => DbGatewayError::Permission {
            message: message.clone(),
            code: e.code().map(str::to_owned),
            source: Box::new(e),
        },
        _ => DbGatewayError::ExecutionSource {
            message: e.to_string(),
            code: e.code().map(str::to_owned),
            source: Box::new(e),
        },
    }
}

/// Registration refusal that keeps the structured quota code, so the guest
/// host reports the quota fault instead of folding it to `Internal`.
fn registration_quota_error(name: &str) -> DbGatewayError {
    DbGatewayError::ExecutionSource {
        message: format!("field registration quota exceeded for {name:?}"),
        code: Some("interner_quota_exceeded".to_string()),
        source: Box::new(std::io::Error::other("field registration quota exceeded")),
    }
}

#[async_trait]
impl DbGateway for FacadeDbGateway {
    async fn get(
        &self,
        repo: &str,
        table: &str,
        key: QueryValue,
    ) -> Result<Option<QueryValue>, DbGatewayError> {
        // `field_resolver` returns an `Rc<dyn FieldResolver>` (non-`Send`);
        // scope it so it is dropped before the first `.await` and the
        // `#[async_trait]` future stays `Send`.
        let filter = {
            let scope = self
                .field_resolver(repo, &Self::filter_fields(&key))
                .await?;
            Self::key_to_filter(&scope, &key).map_err(DbGatewayError::Execution)?
        };
        let query = Self::read_query(repo, table, filter).map_err(DbGatewayError::Execution)?;
        let request = self
            .request(repo, "r", BatchOp::Read(query))
            .await
            .map_err(DbGatewayError::Execution)?;
        let response = self.run(&request).await.map_err(classify_batch_error)?;
        let names = self.reply_names(repo).await?;
        Ok(response
            .results
            .get(&OpSlot(0))
            .and_then(|r| r.records.first())
            .map(|record| Self::named_reply_row(record, &names))
            .transpose()?)
    }

    async fn insert(
        &self,
        repo: &str,
        table: &str,
        doc: QueryValue,
    ) -> Result<QueryValue, DbGatewayError> {
        guest_insert::validate_document_registration_names(&doc)?;
        self.authorize_dictionary(repo, true).await?;
        let probe = self
            .request(
                repo,
                "i",
                BatchOp::Insert(InsertOp {
                    insert_into: Self::table_ref(repo, table),
                    records_idmsgpack: Vec::new(),
                    select: None,
                    on_conflict: None,
                }),
            )
            .await
            .map_err(DbGatewayError::Execution)?;
        self.shamir
            .authorize_batch(&probe, self.actor.clone(), &self.db_name)
            .await
            .map_err(classify_batch_error)?;
        let instance = self
            .repo_instance(repo)
            .await
            .map_err(DbGatewayError::Execution)?;
        if !instance.has_table(table) {
            return Err(DbGatewayError::Execution(format!(
                "insert: table '{table}' not found in repository '{repo}'"
            )));
        }
        let insert = InsertOp {
            insert_into: Self::table_ref(repo, table),
            records_idmsgpack: vec![self.record_idmsgpack(repo, &doc).await?],
            select: None,
            on_conflict: None,
        };
        let request = self
            .request(repo, "i", BatchOp::Insert(insert))
            .await
            .map_err(DbGatewayError::Execution)?;
        let response = self.run(&request).await.map_err(classify_batch_error)?;
        let result = match response.results.get(&OpSlot(0)) {
            Some(r) => r,
            None => {
                return Err(DbGatewayError::Execution(
                    "insert: no result returned".to_string(),
                ))
            }
        };
        let names = self.reply_names(repo).await?;
        match result.records.first() {
            Some(record) => Ok(Self::named_reply_row(record, &names)?),
            None => Err(DbGatewayError::Execution(
                "insert: empty result".to_string(),
            )),
        }
    }

    async fn query(
        &self,
        repo: &str,
        table: &str,
        filter: Option<QueryValue>,
    ) -> Result<Vec<QueryValue>, DbGatewayError> {
        // `field_resolver` returns an `Rc<dyn FieldResolver>` (non-`Send`);
        // scope it so it is dropped before the first `.await` and the
        // `#[async_trait]` future stays `Send`.
        let filter = {
            let scope = self
                .field_resolver(
                    repo,
                    &filter.as_ref().map(Self::filter_fields).unwrap_or_default(),
                )
                .await?;
            filter
                .as_ref()
                .map(|key| Self::key_to_filter(&scope, key))
                .transpose()
                .map_err(DbGatewayError::Execution)?
                .flatten()
        };
        let query = Self::read_query(repo, table, filter).map_err(DbGatewayError::Execution)?;
        let request = self
            .request(repo, "q", BatchOp::Read(query))
            .await
            .map_err(DbGatewayError::Execution)?;
        let response = self.run(&request).await.map_err(classify_batch_error)?;
        let names = self.reply_names(repo).await?;
        Ok(response
            .results
            .get(&OpSlot(0))
            .map(|r| Self::named_reply_rows(&r.records, &names))
            .transpose()?
            .unwrap_or_default())
    }

    /// FK1 §B.2: the encoded dictionary snapshot payload of `repo` —
    /// exactly the `{1:Inc, 2:W, 3:[[F,name]…]}` wire shape. Read
    /// sufficient: the gateway never mints ids on this path.
    async fn dictionary(&self, repo: &str) -> Result<Vec<u8>, DbGatewayError> {
        self.dictionary_payload(repo, 0).await
    }

    /// FK1 §B.4: mint ids for the requested field-name spellings (the
    /// server mints; a read-only principal is refused by the write gate)
    /// and reply with the sparse [`DictionarySnapshot`] delta containing
    /// exactly the requested names, ids in request order.
    async fn touch_fields(&self, repo: &str, names_blob: &[u8]) -> Result<Vec<u8>, DbGatewayError> {
        self.touch_fields_payload(repo, names_blob).await
    }

    /// FK1 §B.2: snapshot payload entries with id > `since` from the live
    /// dictionary; a cursor above the contiguous dictionary is refused.
    async fn refresh(&self, repo: &str, since: u64) -> Result<Vec<u8>, DbGatewayError> {
        self.dictionary_payload(repo, since).await
    }

    async fn execute(&self, request: &[u8]) -> Result<Vec<u8>, DbGatewayError> {
        check_batch_request_body(request).map_err(|e| DbGatewayError::ExecutionSource {
            message: format!("execute: request refused: {e}"),
            code: None,
            source: Box::new(e),
        })?;
        let mut req: BatchRequest =
            wire_decode(request).map_err(|e| DbGatewayError::ExecutionSource {
                message: format!("execute: request decode error: {e}"),
                code: None,
                source: Box::new(e),
            })?;
        guest_ops::check_guest_ops(&req)?;
        // FK1 §B.6: bind every repo route the guest request targets to its
        // live dictionary incarnation. The engine refuses any write whose
        // repo route is absent from the scope table (`unknown_repo_scope`),
        // and the gateway never mints a scope for a repo it cannot resolve —
        // an unknown repo fails at this lookup instead of inside the runner.
        let mut repos: Vec<String> = Vec::new();
        for visit in BatchTreeVisitor::new(&req.queries) {
            let repo = match &visit.entry.op {
                BatchOp::Read(query) => query.from.repo.clone(),
                BatchOp::Insert(op) => op.insert_into.repo.clone(),
                BatchOp::Update(op) => op.update.repo.clone(),
                BatchOp::Set(op) => op.set.repo.clone(),
                BatchOp::Delete(op) => op.delete_from.repo.clone(),
                _ => continue,
            };
            if !repos.contains(&repo) {
                repos.push(repo);
            }
        }
        let mut scopes = Vec::with_capacity(repos.len());
        for repo in &repos {
            scopes.push(
                self.scope_for(repo)
                    .await
                    .map_err(DbGatewayError::Execution)?,
            );
        }
        req.scopes = scopes;
        let response = self.run(&req).await.map_err(classify_batch_error)?;
        wire_encode(&response).map_err(|e| DbGatewayError::ExecutionSource {
            message: format!("execute: response encode error: {e}"),
            code: None,
            source: Box::new(e),
        })
    }
}

#[cfg(test)]
impl ShamirDb {
    /// Build a [`NetGateway`] scoped to `fn_name`'s effective egress reach:
    /// the function's `net_grants` INTERSECTED with the DB-wide
    /// `net_allowlist` (a function can never exceed the DB's own ceiling).
    ///
    /// Always returns a gateway so that allowlist-denial is a catchable
    /// runtime error, not a "no net gateway" trap.
    ///
    /// # Empty `net_grants` semantics
    ///
    /// Task #609: empty `net_grants` now means NO egress, matching
    /// `secret_grants`'s restrictive-by-default precedent. No
    /// backward-compatibility constraint applies (pre-release). A
    /// non-empty `net_grants` list narrows the function to LESS than the DB
    /// default — there is no way to grant a function MORE than the DB
    /// ceiling.
    ///
    /// # Intersection is literal-string, not pattern-aware (known limitation)
    ///
    /// The intersection below matches `net_grants` entries against
    /// `net_allowlist` entries by EXACT STRING equality, not by resolving
    /// either side against an actual host the way `check_host_allowed`'s
    /// `glob_matches` does at fetch time. Concretely: if the DB allowlist
    /// has the wildcard pattern `"*.example.com"` and a function's
    /// `net_grants` names a concrete host like `"api.example.com"`, the two
    /// strings don't match, so the intersection is EMPTY and the function is
    /// denied ALL egress — even though `api.example.com` is both covered by
    /// the DB's wildcard and clearly what the grant intended. This fails
    /// CLOSED (never grants more than intended), so it's not a security
    /// hole, but it means an operator narrowing a wildcard DB allowlist to a
    /// concrete per-function host must currently spell `net_grants` with
    /// the exact same pattern string as it appears in `net_allowlist` — a
    /// real usability gap, not fixed by this task (see task #544's closing
    /// report / a follow-up would need to intersect via pattern-subsumption
    /// rather than string equality).
    pub(crate) fn build_net_gateway(&self, fn_name: &str) -> Arc<dyn NetGateway> {
        let meta = self.function_meta.get(fn_name);
        self.net_allowlist
            .gateway(meta.as_ref().map(|m| m.net_grants.as_slice()))
    }
}

#[cfg(test)]
mod tests;
