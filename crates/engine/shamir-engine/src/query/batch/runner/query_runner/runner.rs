use std::sync::Arc;
use std::time::Duration;

use shamir_collections::TFxSet;
use shamir_engine_query::query::filter::read_budget::{QueryMetrics, QueryOp};
#[cfg(test)]
use shamir_query_types::batch::ResultEncoding;
use shamir_query_types::batch::VisibilityWait;
use shamir_query_types::filter::Filter;
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::OpSlot;
use shamir_query_types::subscription_wire::{SubscriptionResultValue, UnsubscribeGrant};
use shamir_storage::error::DbError;
use shamir_types::access::{Actor, ResourcePath};
use shamir_types::core::interner::Interner;
use shamir_types::core::own_frame::on_heap;
use shamir_types::types::common::TMap;
use shamir_types::types::value::QueryValue;

use crate::query::batch::authorized::table_unavailable;
use crate::query::batch::exec_scope::ExecScope;
use crate::query::batch::executor_traits::{
    AdminExecutor, BatchResolver, CommitClaim, FunctionInvoker,
};
use crate::query::batch::{BatchError, BatchOp, CallInputs, QueryEntry};
use crate::query::filter::{FilterContext, Producers};
use crate::query::read::QueryResult;
use crate::query::shapes::ShapeKey;
use crate::query::TableRef;
use crate::table::TableManager;

/// Encapsulates per-query execution context — resolver, admin, optional
/// transaction state, and the [`Actor`] + db name (R2) for the
/// transparent authorization gate.
///
/// In non-tx mode (`tx == None`) runs exactly like the original free
/// function `execute_single`. In tx mode (`tx == Some(&mut TxContext)`)
/// each mutation routes through tx-aware methods (`execute_*_tx`).
///
/// `depth` and `params` support nested `BatchOp::Batch` execution (P3):
/// - `depth` is the current nesting level (0 at the outermost batch).
/// - `params` carries the injected `$param` bindings resolved from the
///   outer batch's `BatchOp::Batch.bind` map for this execution scope.
///
/// Per design decision D9 in
/// `docs/dev-artifacts/pre-transactional/05-executor-isolation.md`.
pub struct QueryRunner<'a> {
    pub resolver: &'a dyn BatchResolver,
    pub admin: Option<&'a dyn AdminExecutor>,
    pub invoker: Option<&'a dyn FunctionInvoker>,
    pub tx: Option<&'a mut shamir_tx::TxContext>,
    pub actor: Actor,
    pub db_name: &'a str,
    /// Current nesting depth (0 at the public entry).
    pub depth: usize,
    /// Injected `$param` bindings for this execution scope, keyed by
    /// binding slot.
    pub params: &'a TMap<u64, QueryValue>,
    /// Shared execution budget, consulted at the existing cooperative
    /// checkpoints and borrowed by every nested `Batch`/`ForEach` body.
    /// The borrow is bounded by this runner's execution lifetime.
    pub scope: &'a ExecScope,
    /// Dictionaries of the repositories behind this op's `resolved_refs`.
    pub producers: Option<Arc<Producers>>,
    /// Canonical shape of the data op this runner executes, recorded once
    /// the table and interner are resolved. Never cleared: both call sites
    /// (`run` and `execute_plan`) construct one runner per op, so exactly one
    /// execution reaches `observe_op`.
    pub(crate) pending_shape: Option<[u8; 16]>,
}
/// Everything a per-op data arm (read / insert / update / delete / set)
/// needs once `run_with_wait` has resolved the table: bundled so each arm
/// takes one argument instead of eight.
pub(super) struct DataArm<'a> {
    pub(super) alias: &'a str,
    pub(super) entry: &'a QueryEntry,
    pub(super) table_ref: &'a TableRef,
    pub(super) resource: ResourcePath,
    pub(super) table: &'a TableManager,
    pub(super) interner: &'a Interner,
    pub(super) ctx: FilterContext<'a>,
    pub(super) wait: Option<VisibilityWait>,
}

impl<'a> QueryRunner<'a> {
    /// Build a [`ResourcePath::Table`] for the given table reference.
    fn table_resource(&self, table_ref: &TableRef) -> ResourcePath {
        ResourcePath::Table {
            db: self.db_name.to_string(),
            store: table_ref.repo.clone(),
            table: table_ref.table.clone(),
        }
    }
    /// Record one op's duration and error code into its repository's query
    /// metrics. Synchronous and small on purpose: the per-op future is large,
    /// so no extra async layer may sit on the recursion path.
    pub(in crate::query::batch) fn observe_op(
        &self,
        entry: &QueryEntry,
        elapsed: Duration,
        error: Option<&BatchError>,
    ) {
        let (op, repo_name) = match &entry.op {
            BatchOp::Read(query) => (QueryOp::Read, query.from.repo.as_str()),
            BatchOp::Insert(op) => (QueryOp::Write, op.insert_into.repo.as_str()),
            BatchOp::Update(op) => (QueryOp::Write, op.update.repo.as_str()),
            BatchOp::Delete(op) => (QueryOp::Write, op.delete_from.repo.as_str()),
            BatchOp::Set(op) => (QueryOp::Write, op.set.repo.as_str()),
            BatchOp::Call(op) => (QueryOp::Function, op.repo.as_str()),
            _ => return,
        };
        if let Some(sink) = self.resolver.query_metrics(repo_name) {
            let elapsed_ns = elapsed.as_nanos().min(u64::MAX as u128) as u64;
            let failed = error.is_some();
            sink.record_duration(op, elapsed_ns);
            if let Some(error) = error {
                sink.record_error(error.code());
            }
            if let Some(key) = self.pending_shape {
                sink.record_shape(key, elapsed_ns, failed);
            }
        }
    }

    /// A copy of this runner that resolves and reports metrics through
    /// `resolver` instead. The narrowed lifetime lets the resolver borrow a
    /// per-op pin owned by the caller; tx state is never carried over.
    pub(in crate::query::batch) fn with_resolver<'b>(
        &self,
        resolver: &'b dyn BatchResolver,
    ) -> QueryRunner<'b>
    where
        'a: 'b,
    {
        QueryRunner {
            resolver,
            admin: self.admin,
            invoker: self.invoker,
            tx: None,
            actor: self.actor.clone(),
            db_name: self.db_name,
            depth: self.depth,
            params: self.params,
            scope: self.scope,
            producers: self.producers.clone(),
            pending_shape: self.pending_shape,
        }
    }

    /// Pin the repository for a non-latest temporal read so its table
    /// resolution, history drain, and metrics all see the same instance.
    pub(in crate::query::batch) fn pin_for_op(
        &self,
        alias: &str,
        entry: &QueryEntry,
    ) -> Result<Option<Box<dyn BatchResolver>>, BatchError> {
        if !matches!(
            &entry.op,
            BatchOp::Read(q) if !matches!(q.temporal, shamir_query_types::read::Temporal::Latest)
        ) {
            return Ok(None);
        }
        let Some(table_ref) = entry.op.table_ref() else {
            return Ok(None);
        };
        self.resolver
            .pin_repo(&table_ref.repo)
            .map_err(|error| BatchError::QueryError {
                alias: alias.to_string(),
                message: error.to_string(),
                code: None,
            })
    }

    /// Query-metrics sinks of the repositories a request declares.
    pub(in crate::query::batch) fn batch_sinks<'r>(
        resolver: &dyn BatchResolver,
        repos: impl IntoIterator<Item = &'r String>,
    ) -> Vec<std::sync::Arc<dyn QueryMetrics>> {
        repos
            .into_iter()
            .filter_map(|repo_name| resolver.query_metrics(repo_name))
            .collect()
    }

    /// Record a whole-request span into each declared repository's metrics.
    pub(in crate::query::batch) fn observe_batch(
        sinks: Vec<std::sync::Arc<dyn QueryMetrics>>,
        elapsed: Duration,
    ) {
        let elapsed_ns = elapsed.as_nanos().min(u64::MAX as u128) as u64;
        for sink in sinks {
            sink.record_duration(QueryOp::Batch, elapsed_ns);
        }
    }

    /// Record a transaction commit span, and its failure, into the repository's
    /// query metrics.
    pub(in crate::query::batch) fn observe_commit(
        resolver: &dyn BatchResolver,
        repo_name: &str,
        elapsed: Duration,
        failed: bool,
    ) {
        if let Some(sink) = resolver.query_metrics(repo_name) {
            sink.record_duration(QueryOp::Tx, elapsed.as_nanos().min(u64::MAX as u128) as u64);
            if failed {
                sink.record_error(None);
            }
        }
    }

    /// Independent effects cannot be rolled back by the outer batch. Claim
    /// the same state as the commit driver and keep it for the whole request.
    fn protect_independent_effects(&self) -> Result<(), BatchError> {
        self.commit_claim().claim()
    }

    fn commit_claim(&self) -> CommitClaim {
        CommitClaim::new(self.scope.cancel_handle().cloned())
    }

    /// Execute a single query entry.
    ///
    /// Dispatches by `BatchOp` variant. When `self.tx.is_some()`,
    /// mutation ops (Insert/Update/Delete/Set) route through
    /// `TableManager::execute_*_tx`; read and admin ops are
    /// unchanged.
    ///
    /// Each data op calls `trace_access` with the appropriate `Action`
    /// before performing work — an R2 OBSERVABILITY trace, always `Ok`,
    /// NOT the enforcement gate. The real gate already ran earlier, in
    /// `ShamirDb::execute_as` / `tx_execute_as` (the per-op
    /// `authorize_access` loop driven by `BatchOp::required_access`); by
    /// the time control reaches this `run` method the op has already been
    /// authorized. Do not remove the outer `authorize_access` call under
    /// the impression that the `trace_access` calls below are doing the
    /// enforcement — they never have.
    pub(in crate::query::batch) async fn run_with_wait(
        &mut self,
        alias: &str,
        entry: &QueryEntry,
        resolved_refs: &TMap<OpSlot, QueryResult>,
        wait: Option<shamir_query_types::batch::VisibilityWait>,
    ) -> Result<QueryResult, BatchError> {
        if let Some(position) = crate::query::batch::receipts::required(entry) {
            return crate::query::batch::receipts::failure_result(position);
        }
        let inherited = crate::query::batch::receipts::inherit(entry, wait);
        let entry = inherited.as_ref();
        // Sub-batch — recurse rather than delegating to AdminExecutor.
        if let BatchOp::Batch(_) = &entry.op {
            // Heap-pinned: debug-build future size (nested-batch recursion).
            return on_heap(|| self.run_sub_batch_arm(alias, entry, resolved_refs, wait)).await;
        }

        // ForEach loop (Epic04/B, #653) — recursive K-times execution,
        // reusing the exact recursive seam BatchOp::Batch uses above,
        // invoked in a loop instead of once. See
        // `docs/dev-artifacts/design/oql-04-loops-foreach-adr.md`.
        if let BatchOp::ForEach(_) = &entry.op {
            // Heap-pinned: debug-build future size (ForEach re-executes sub-batches).
            return on_heap(|| self.run_for_each_arm(alias, entry, resolved_refs, wait)).await;
        }

        // Admin ops — delegate to AdminExecutor (no tx).
        if entry.op.is_admin() {
            return match self.admin {
                Some(executor) if entry.op.is_write() => {
                    executor
                        .execute_admin_claiming(&entry.op, self.commit_claim())
                        .await
                }
                Some(executor) => executor.execute_admin(&entry.op).await,
                None => Err(BatchError::QueryError {
                    alias: alias.to_string(),
                    message: "Admin operations not supported in this context".to_string(),
                    code: None,
                }),
            };
        }

        // Call ops — delegate to FunctionInvoker (autocommit, no tx).
        if let BatchOp::Call(call_op) = &entry.op {
            // A Call delegates to FunctionInvoker with autocommit semantics —
            // the function's own writes commit independently of any outer
            // transaction. Inside a transactional batch (self.tx.is_some()
            // because execute_transactional_impl opened a TxContext) or an
            // interactive tx (self.tx.is_some() because execute_in_open_tx
            // threaded the caller's TxContext), that breaks atomicity
            // silently: the outer abort would not roll back the Call's writes.
            // Reject explicitly instead, mirroring the nested_tx_not_supported
            // guard for transactional sub-batches above.
            if self.tx.is_some() {
                return Err(BatchError::query_coded(
                    alias,
                    "call_in_tx_not_supported",
                    "a Call operation cannot run inside a transaction \
                     (its writes would commit independently of the outer transaction)",
                ));
            }
            return match self.invoker {
                Some(inv) => {
                    self.protect_independent_effects()?;
                    let inputs = CallInputs::new(
                        alias,
                        resolved_refs,
                        self.params,
                        self.resolver.scalar_resolver(),
                    )
                    .with_producers(self.producers.clone());
                    inv.invoke_call(call_op, &self.actor, &inputs).await
                }
                None => Err(BatchError::QueryError {
                    alias: alias.to_string(),
                    message: "Function calls not supported in this context".to_string(),
                    code: None,
                }),
            };
        }

        // Subscribe — validate every source before applying the single-repo
        // feature gate, then return a grant marker. Authorization preflight
        // has already classified source availability and READ access; this
        // resolver check closes the execution-time race before the grant is
        // constructed. Real activation happens in the server handler.
        if let BatchOp::Subscribe(op) = &entry.op {
            for src in &op.subscribe {
                let table = match self.resolver.resolve(&src.table).await {
                    Ok(table) => table,
                    // One unavailable source refuses the whole op BEFORE the
                    // grant map / subscription id below. Preserve missing
                    // parent errors; a missing table within an existing repo
                    // uses the canonical table refusal.
                    Err(error) => {
                        if matches!(&error, DbError::NotFound(_))
                            && self.resolver.resolve_repo(&src.table.repo).await.is_ok()
                        {
                            return Err(table_unavailable());
                        }
                        return Err(BatchError::QueryError {
                            alias: alias.to_string(),
                            message: format!("table not found: {}", src.table),
                            code: Some("table_not_found".to_string()),
                        });
                    }
                };
                if !self.resolver.name_still_authorized(&src.table, &table) {
                    self.resolver
                        .authorize_moved_name(&src.table, &table)
                        .await?;
                }
            }

            let unique_repos: TFxSet<&str> =
                op.subscribe.iter().map(|s| s.table.repo.as_str()).collect();
            if unique_repos.len() > 1 {
                return Err(BatchError::QueryError {
                    alias: alias.to_string(),
                    message: "multi-repo subscriptions not yet supported".to_string(),
                    code: Some("multi_repo_subscriptions_not_supported".to_string()),
                });
            }

            for src in &op.subscribe {
                if let Some(ref filter) = src.filter {
                    if let Some(unsupported) = find_unsupported_subscription_filter(filter) {
                        return Err(BatchError::QueryError {
                            alias: alias.to_string(),
                            message: format!(
                                "subscription filter uses unsupported operator: {unsupported}"
                            ),
                            code: Some("subscription_filter_unsupported_operator".to_string()),
                        });
                    }
                }
            }

            // No valid pre-activation representation exists in the current
            // wire DTO: `SubscribeGrant` requires exactly one of `sub` or
            // `error`, and both constructors promise an activation/refusal
            // decision that only the server-side activation handler may
            // make. Refuse explicitly instead of emitting a nonconforming
            // grant that would fail serialization.
            return Err(BatchError::query_coded(
                alias,
                "unsupported_operation",
                "subscription grant must be produced by the activation handler",
            ));
        }

        // Unsubscribe — return a typed grant; real deactivation is server-side.
        if let BatchOp::Unsubscribe(op) = &entry.op {
            return Ok(QueryResult::with_value(QueryResultValue::Grant(
                SubscriptionResultValue::Unsubscribe(UnsubscribeGrant::new(op.unsubscribe)),
            )));
        }

        let Some(table_ref) = entry.op.table_ref() else {
            return Err(BatchError::query_coded(
                alias,
                "batch_table_ref",
                "operation requiring a table has no table reference",
            ));
        };
        let resource = self.table_resource(table_ref);

        // A nontransactional temporal read resolves its table and drains the
        // repository's history through the same instance even if the name is
        // renamed or reused in between. Pin the repository for this op only.
        let temporal_pinned = if matches!(
            &entry.op,
            BatchOp::Read(q) if !matches!(q.temporal, shamir_query_types::read::Temporal::Latest)
        ) {
            self.resolver
                .pin_repo(&table_ref.repo)
                .map_err(|error| BatchError::QueryError {
                    alias: alias.to_string(),
                    message: error.to_string(),
                    code: None,
                })?
        } else {
            None
        };

        let (table, scalars) = {
            let resolver: &dyn BatchResolver = temporal_pinned.as_deref().unwrap_or(self.resolver);
            let table = match resolver.resolve(table_ref).await {
                Ok(table) => table,
                Err(error) => {
                    // A READ whose table is absent answers the layer's ONE table
                    // refusal (never `code: None` + the raw engine text); a
                    // missing parent repository, or any non-read op, keeps
                    // today's shape. `resolve_repo` is the catalogue probe that
                    // tells the two apart without reading the error text.
                    if matches!(&entry.op, BatchOp::Read(_))
                        && matches!(&error, DbError::NotFound(_))
                        && resolver.resolve_repo(&table_ref.repo).await.is_ok()
                    {
                        return Err(table_unavailable());
                    }
                    return Err(BatchError::QueryError {
                        alias: alias.to_string(),
                        message: error.to_string(),
                        code: None,
                    });
                }
            };

            // The name was authorized before it resolved: a table that took it in
            // between was authorized by nobody.
            if !resolver.name_still_authorized(table_ref, &table) {
                resolver.authorize_moved_name(table_ref, &table).await?;
            }
            (table, resolver.scalar_resolver())
        };

        let interner =
            on_heap(|| table.interner().get())
                .await
                .map_err(|e| BatchError::QueryError {
                    alias: alias.to_string(),
                    message: e.to_string(),
                    code: None,
                })?;

        let mut ctx = FilterContext::new(interner, resolved_refs)
            .with_max_accumulator_bytes(self.scope.limits().max_result_size)
            .with_scalars(scalars)
            .with_params(self.params)
            .with_producers(self.producers.clone());
        if let (BatchOp::Read(_), Some(tx)) = (&entry.op, self.tx.as_deref()) {
            if !tx.implicit && !tx.interner_overlay.is_empty() {
                ctx = ctx.with_read_overlay(&tx.interner_overlay);
            }
        }

        // Only the five data ops reach this point: `run_with_wait` dispatches
        // them above and rejects every other op as admin/unreachable.
        debug_assert!(
            matches!(
                &entry.op,
                BatchOp::Read(_)
                    | BatchOp::Insert(_)
                    | BatchOp::Update(_)
                    | BatchOp::Delete(_)
                    | BatchOp::Set(_)
            ),
            "only the five data operations may fold a shape key"
        );
        self.pending_shape =
            Some(ShapeKey::fold(&entry.op, &table_ref.table, interner).into_bytes());

        let arm = DataArm {
            alias,
            entry,
            table_ref,
            resource,
            table: &table,
            interner,
            ctx,
            wait,
        };
        match &entry.op {
            BatchOp::Read(_) => {
                on_heap(|| self.run_read_arm(arm, temporal_pinned.as_deref())).await
            }
            BatchOp::Insert(_) => on_heap(|| self.run_insert_arm(arm)).await,
            BatchOp::Update(_) => on_heap(|| self.run_update_arm(arm)).await,
            BatchOp::Delete(_) => on_heap(|| self.run_delete_arm(arm)).await,
            BatchOp::Set(_) => on_heap(|| self.run_set_arm(arm)).await,

            // Admin ops are handled before this match via is_admin() check
            _ => unreachable!("Admin ops should have been handled earlier"),
        }
    }
}

/// Execute a single query/operation entry.
///
/// Thin wrapper around [`QueryRunner`] with `tx: None`.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(in crate::query::batch) async fn execute_single_impl(
    alias: &str,
    entry: &QueryEntry,
    resolver: &dyn BatchResolver,
    admin: Option<&dyn AdminExecutor>,
    invoker: Option<&dyn FunctionInvoker>,
    resolved_refs: &TMap<OpSlot, QueryResult>,
    actor: &Actor,
    db_name: &str,
    depth: usize,
    params: &TMap<u64, QueryValue>,
    _result_encoding: ResultEncoding,
    scope: &ExecScope,
) -> Result<QueryResult, BatchError> {
    let mut runner = QueryRunner {
        resolver,
        admin,
        invoker,
        tx: None,
        actor: actor.clone(),
        db_name,
        depth,
        params,
        scope,
        producers: None,
        pending_shape: None,
    };
    runner.run(alias, entry, resolved_refs).await
}

/// Recursively walks a filter tree and returns `Some("variant_name")` for the
/// first variant that is NOT supported by the live subscription bridge evaluator.
///
/// Supported: Eq, Ne, Gt, Gte, Lt, Lte, In, NotIn, IsNull, IsNotNull,
/// Exists, NotExists, And, Or, Not.
fn find_unsupported_subscription_filter(filter: &Filter) -> Option<&'static str> {
    match filter {
        Filter::Eq { .. }
        | Filter::Ne { .. }
        | Filter::Gt { .. }
        | Filter::Gte { .. }
        | Filter::Lt { .. }
        | Filter::Lte { .. }
        | Filter::In { .. }
        | Filter::NotIn { .. }
        | Filter::IsNull { .. }
        | Filter::IsNotNull { .. }
        | Filter::Exists { .. }
        | Filter::NotExists { .. } => None,
        Filter::And { filters } => filters
            .iter()
            .find_map(find_unsupported_subscription_filter),
        Filter::Or { filters } => filters
            .iter()
            .find_map(find_unsupported_subscription_filter),
        Filter::Not { filter: f } => find_unsupported_subscription_filter(f),
        Filter::Like { .. } => Some("like"),
        Filter::ILike { .. } => Some("ilike"),
        Filter::Regex { .. } => Some("regex"),
        Filter::Contains { .. } => Some("contains"),
        Filter::ContainsAny { .. } => Some("contains_any"),
        Filter::ContainsAll { .. } => Some("contains_all"),
        Filter::Between { .. } => Some("between"),
        Filter::FieldEq { .. } => Some("field_eq"),
        Filter::Fts { .. } => Some("fts"),
        Filter::VectorSimilarity { .. } => Some("vector_similarity"),
        Filter::Computed { .. } => Some("computed"),
        // Value-vs-value comparison has no field/record involvement — not
        // a per-row predicate the live subscription bridge evaluator can
        // apply against a row's field data.
        Filter::ValueCompare { .. } => Some("value_compare"),
    }
}
