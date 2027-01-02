use super::accounting::write_result_to_query_result_with_encoding;
use crate::query::batch::exec_scope::ExecScope;
use crate::query::batch::executor_traits::{AdminExecutor, BatchResolver, FunctionInvoker};
use crate::query::batch::producers::load_producers;
use crate::query::batch::query_runner::{build_resolved_refs, resolve_skip, skipped_query_result};
use crate::query::batch::result_size::ResultSize;
use crate::query::batch::{BatchError, BatchOp, BatchPlan, BatchRequest, QueryEntry, QueryRunner};
use crate::query::read::QueryResult;
use crate::query::write::WriteResult;
use shamir_query_types::batch::{TransactionInfo, VisibilityWait};
use shamir_query_types::read::OpSlot;
use shamir_types::access::Actor;
use shamir_types::core::interner::Interner;
use shamir_types::core::own_frame::on_heap;
use shamir_types::types::common::{new_map_wc, TMap};
use shamir_types::types::value::QueryValue;

impl QueryRunner<'_> {
    /// Value and receipt-bearing execution with the repository's default policy.
    pub async fn run(
        &mut self,
        alias: &str,
        entry: &QueryEntry,
        refs: &TMap<OpSlot, QueryResult>,
    ) -> Result<QueryResult, BatchError> {
        let started = std::time::Instant::now();
        // Boxed: the per-op future is large and must not be copied by value
        // through the task-local wrapper at every recursion level.
        let result =
            super::dependency::scope(on_heap(|| self.run_with_wait(alias, entry, refs, None)))
                .await;
        self.observe_op(entry, started.elapsed(), result.as_ref().err());
        result
    }
}

/// Whether the reply of `request` shows the whole result of `alias`; of the
/// others it shows a receipt at most.
pub(in crate::query::batch) fn is_selected(request: &BatchRequest, alias: &OpSlot) -> bool {
    request.return_only.as_ref().map_or_else(
        || request.return_all || request.queries.get(alias).is_some_and(|e| e.return_result),
        |only| only.contains(alias),
    )
}

pub(in crate::query::batch) fn filter(
    mut results: TMap<OpSlot, QueryResult>,
    request: &BatchRequest,
) -> TMap<OpSlot, QueryResult> {
    for (alias, result) in &mut results {
        if !is_selected(request, alias) && result.receipt.is_some() {
            result.records.clear();
            result.value = None;
            result.stats = None;
            result.pagination = None;
            result.versions = None;
        }
    }
    crate::query::batch::batch_execute::filter_results(results, request)
}

pub(in crate::query::batch) fn stamp(
    mut results: TMap<OpSlot, QueryResult>,
    queries: &TMap<OpSlot, QueryEntry>,
    info: &TransactionInfo,
    depth: usize,
) -> TMap<OpSlot, QueryResult> {
    if depth > 0 {
        for (alias, result) in &mut results {
            if !result.skipped && queries.get(alias).is_some_and(|e| e.op.is_write()) {
                if let Some(table) = queries.get(alias).and_then(|e| e.op.table_ref()) {
                    super::dependency::record(&table.repo, info);
                }
                result.receipt = Some(info.clone());
            }
        }
    }
    results
}

pub(in crate::query::batch) fn attach(
    value: WriteResult,
    interner: &Interner,
    receipt: TransactionInfo,
) -> Result<QueryResult, BatchError> {
    Ok({
        let mut result = write_result_to_query_result_with_encoding(value, interner)?;
        result.receipt = Some(receipt);
        result
    })
}

/// Receipt-bearing non-transactional dispatch. Only pending receipts require
/// dependency tracking; Visible adds no map, timer, or atomic RMW.
#[allow(clippy::too_many_arguments)]
pub(in crate::query::batch) async fn execute_plan(
    plan: &mut BatchPlan,
    queries: &TMap<OpSlot, QueryEntry>,
    resolver: &dyn BatchResolver,
    admin: Option<&dyn AdminExecutor>,
    invoker: Option<&dyn FunctionInvoker>,
    actor: &Actor,
    db_name: &str,
    depth: usize,
    params: &TMap<u64, QueryValue>,
    scope: &ExecScope,
    wait: Option<VisibilityWait>,
) -> Result<TMap<OpSlot, QueryResult>, BatchError> {
    let mut results: TMap<OpSlot, QueryResult> = new_map_wc(queries.len());
    for stage in &plan.stages {
        for alias in stage {
            scope.check()?;
            let alias_str = alias.0.to_string();
            let entry = queries.get(alias).ok_or_else(|| {
                BatchError::query_coded(alias_str.as_str(), "validation", "query entry not found")
            })?;
            let deps = plan.edge_provenance.get(alias);
            let failed_dependency = deps.and_then(|deps| {
                deps.iter()
                    .filter(|(_, kind)| kind.is_data_flow())
                    .find_map(|(dep, _)| results.get(dep).and_then(super::dependency::failure))
            });
            let refs = build_resolved_refs(&results, deps);
            let producers = on_heap(|| load_producers(queries, &refs, resolver)).await;
            if let Some(position) = failed_dependency {
                let result = super::dependency::failure_result(position)?;
                if scope.enforce_result_size() {
                    scope.charge_bytes(ResultSize::result(&result))?;
                }
                results.insert(*alias, result);
                continue;
            }
            if resolve_skip(
                entry,
                &results,
                deps,
                &refs,
                params,
                resolver.scalar_resolver(),
                producers.clone(),
            ) {
                let result = skipped_query_result();
                if scope.enforce_result_size() {
                    scope.charge_bytes(ResultSize::result(&result))?;
                }
                results.insert(*alias, result);
                continue;
            }
            // Caller-reconcile contract: a pending commit never provides a
            // visibility fence. Fail just this read; independent aliases continue.
            let write_dependency = if matches!(&entry.op, BatchOp::Read(_)) {
                deps.and_then(|deps| {
                    deps.keys()
                        .find_map(|dep| results.get(dep).and_then(super::dependency::pending))
                })
            } else {
                None
            };
            let pending = write_dependency.or_else(|| super::dependency::required(entry));
            if let Some((commit_version, visible_through)) = pending {
                let result = super::dependency::failure_result((commit_version, visible_through))?;
                if scope.enforce_result_size() {
                    scope.charge_bytes(ResultSize::result(&result))?;
                }
                results.insert(*alias, result);
                continue;
            }
            scope.charge_work(1)?;
            let runner = QueryRunner {
                resolver,
                admin,
                invoker,
                tx: None,
                actor: actor.clone(),
                db_name,
                depth,
                params,
                scope,
                producers,
                pending_shape: None,
            };
            let _guard = crate::query::batch::op_watchdog::register_op_watchdog(&alias_str);
            let started = std::time::Instant::now();
            let op_pinned = runner.pin_for_op(&alias_str, entry)?;
            let mut op_runner = op_pinned
                .as_deref()
                .map(|pinned| runner.with_resolver(pinned))
                .unwrap_or(runner);
            let outcome = on_heap(|| op_runner.run_with_wait(&alias_str, entry, &refs, wait)).await;
            op_runner.observe_op(entry, started.elapsed(), outcome.as_ref().err());
            let result = outcome?;
            if started.elapsed() > crate::query::batch::op_watchdog::watchdog_warn_threshold() {
                log::warn!(
                    "batch op '{}' exceeded the one-second slow-op threshold",
                    alias_str
                );
            }
            if scope.enforce_result_size()
                && !matches!(
                    &entry.op,
                    BatchOp::Read(_) | BatchOp::Batch(_) | BatchOp::ForEach(_)
                )
            {
                scope.charge_bytes(ResultSize::result(&result))?;
            }
            if let (Some(table), Some(receipt)) = (entry.op.table_ref(), &result.receipt) {
                super::dependency::record(&table.repo, receipt);
            }
            results.insert(*alias, result);
        }
    }
    Ok(results)
}
