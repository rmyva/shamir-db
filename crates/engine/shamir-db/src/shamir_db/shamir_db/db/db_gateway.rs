#[cfg(test)]
use crate::engine::function::NetGateway;
use crate::engine::function::{DbGateway, DbGatewayError};
use crate::engine::query::batch::{BatchError, BatchLimits, BatchOp, BatchRequest};
use crate::engine::query::read::ReadQuery;
use crate::engine::query::write::InsertOp;
use crate::engine::query::{Filter, FilterValue, TableRef};
use crate::types::value::QueryValue;
use crate::{access::Actor, shamir_db::shamir_db::ShamirDb, DbError};
use async_trait::async_trait;
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_types::batch::BatchTreeVisitor;
use shamir_query_types::read::{FieldId, OpSlot, ScopeTable};
use std::rc::Rc;
#[cfg(test)]
use std::sync::Arc;

/// Outcome of a root function invocation, preserving the stable code of the
/// failure that actually ESCAPED it — nothing is stored outside this error.
///
/// `invoke_function_root` builds it by matching the returned
/// [`crate::engine::function::FunctionError`] through its `code()` accessor,
/// so a plain/compute/user failure is [`InvokeFailure::Other`] even if an
/// earlier gateway call in the same invocation was refused. Concurrent or
/// interleaved operations cannot interfere because no shared slot exists.
///
/// Notes on the boundaries (defined here, once):
/// - An inner transactional `db_execute` whose gateway call returns an `Ok`
///   aborted [`crate::engine::query::batch::BatchResponse`] does NOT set a
///   code: the abort is data the guest inspects. If the guest then raises its
///   own error, the outer `Call` carries that raise's code — which is none,
///   because a guest `throw` is not a gateway refusal.
/// - A gateway refusal the guest cannot handle is the ESCAPING failure, so its
///   code is the one reported. The shipped shamir language has no
///   exceptions/try-catch (`throw` is terminal), so there is no "handled
///   refusal followed by an unrelated failure" inside one invocation.
pub(crate) enum InvokeFailure {
    /// The escaping failure was a gateway refusal carrying `code`.
    Refused { code: String, error: DbError },
    /// Any other escaping failure; it carries no code.
    Other(DbError),
}

impl InvokeFailure {
    /// Stable code of the ESCAPING failure, if it was a gateway refusal.
    pub(crate) fn code(&self) -> Option<&str> {
        match self {
            InvokeFailure::Refused { code, .. } => Some(code),
            InvokeFailure::Other(_) => None,
        }
    }

    /// Consume the wrapper, yielding the underlying database error unchanged.
    pub(crate) fn into_db_error(self) -> DbError {
        match self {
            InvokeFailure::Refused { error, .. } | InvokeFailure::Other(error) => error,
        }
    }
}

impl std::fmt::Display for InvokeFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            InvokeFailure::Refused { error, .. } | InvokeFailure::Other(error) => {
                write!(f, "{error}")
            }
        }
    }
}

impl From<DbError> for InvokeFailure {
    fn from(error: DbError) -> Self {
        InvokeFailure::Other(error)
    }
}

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
pub(super) struct FacadeDbGateway {
    pub(super) shamir: ShamirDb,
    pub(super) db_name: String,
    /// Effective actor of the invoking function (caller, or function owner
    /// under setuid).  The gateway runs the function's DB access AS this
    /// actor so per-table ACLs apply — NOT as System.
    pub(super) actor: Actor,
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

    /// Build a [`FieldResolver`] scope for the given textual spellings by
    /// looking them up in the repo's published dictionary (the repo
    /// interner). Lookup-only: an unknown spelling is a refusal — the
    /// gateway never mints field ids on guest-supplied names.
    async fn field_resolver(
        &self,
        repo: &str,
        fields: &[String],
    ) -> Result<Rc<dyn FieldResolver>, String> {
        let repo_instance = self.repo_instance(repo).await?;
        let mgr = repo_instance
            .repo_interner()
            .await
            .map_err(|e| e.to_string())?;
        let interner = mgr.get().await.map_err(|e| e.to_string())?;
        let mut dict = LocalFieldDictionary::new();
        for field in fields {
            let key = interner
                .get_ind(field)
                .ok_or_else(|| format!("unknown field spelling {field:?}"))?;
            let id = FieldId::new(key.id())
                .ok_or_else(|| format!("interned id for {field:?} is zero"))?;
            dict.touch(field, id)
                .map_err(|e| format!("field dictionary touch failed for {field:?}: {e}"))?;
        }
        Ok(Rc::new(dict))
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
                .await
                .map_err(DbGatewayError::Execution)?;
            Self::key_to_filter(&scope, &key).map_err(DbGatewayError::Execution)?
        };
        let query = Self::read_query(repo, table, filter).map_err(DbGatewayError::Execution)?;
        let request = self
            .request(repo, "r", BatchOp::Read(query))
            .await
            .map_err(DbGatewayError::Execution)?;
        let response = self
            .shamir
            .execute_as(self.actor.clone(), &self.db_name, &request)
            .await
            .map_err(classify_batch_error)?;
        Ok(response
            .results
            .get(&OpSlot(0))
            .and_then(|r| r.records.first())
            .map(|r| r.as_value().into_owned()))
    }

    async fn insert(
        &self,
        repo: &str,
        table: &str,
        doc: QueryValue,
    ) -> Result<QueryValue, DbGatewayError> {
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
        let response = self
            .shamir
            .execute_as(self.actor.clone(), &self.db_name, &request)
            .await
            .map_err(classify_batch_error)?;
        let result = match response.results.get(&OpSlot(0)) {
            Some(r) => r,
            None => {
                return Err(DbGatewayError::Execution(
                    "insert: no result returned".to_string(),
                ))
            }
        };
        match result.records.first() {
            Some(rec) => Ok(rec.as_value().into_owned()),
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
                .await
                .map_err(DbGatewayError::Execution)?;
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
        let response = self
            .shamir
            .execute_as(self.actor.clone(), &self.db_name, &request)
            .await
            .map_err(classify_batch_error)?;
        Ok(response
            .results
            .get(&OpSlot(0))
            .map(|r| {
                r.records
                    .iter()
                    .map(|rec| rec.as_value().into_owned())
                    .collect()
            })
            .unwrap_or_default())
    }

    async fn execute(&self, request: &[u8]) -> Result<Vec<u8>, DbGatewayError> {
        let mut req: BatchRequest =
            rmp_serde::from_slice(request).map_err(|e| DbGatewayError::ExecutionSource {
                message: format!("execute: request decode error: {e}"),
                code: None,
                source: Box::new(e),
            })?;
        if BatchTreeVisitor::new(&req.queries)
            .any(|visit| matches!(&visit.entry.op, BatchOp::Call(_)))
        {
            return Err(DbGatewayError::Execution(
                "execute: Call operations are not supported through a function database gateway"
                    .to_string(),
            ));
        }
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
        let response = self
            .shamir
            .execute_as(self.actor.clone(), &self.db_name, &req)
            .await
            .map_err(classify_batch_error)?;
        rmp_serde::to_vec_named(&response).map_err(|e| DbGatewayError::ExecutionSource {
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
#[path = "../../tests/gateway/db_gateway_request_tests.rs"]
mod db_gateway_request_tests;
