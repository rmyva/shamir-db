use std::time::Instant;

use crate::query::batch::exec_scope::ExecScope;
use crate::query::batch::execution_deadline::warn_if_op_slow;
use crate::query::batch::executor_traits::{AdminExecutor, BatchResolver, FunctionInvoker};
use crate::query::batch::op_watchdog::register_op_watchdog;
use crate::query::batch::producers::load_producers;
use crate::query::batch::query_runner::{
    build_resolved_refs, commit_error_transaction_info, plan_abort_fault, resolve_skip,
    skip_or_abort, skipped_query_result, QueryRunner,
};
use crate::query::batch::result_size::ResultSize;
use crate::query::batch::{BatchError, BatchOp, BatchPlan, BatchRequest, QueryEntry};
use crate::query::read::QueryResult;
use shamir_query_types::batch::{IndexVisibility, IsolationLevel as WireIsolationLevel, LimitKind};
use shamir_query_types::read::OpSlot;
use shamir_query_types::wire::codec::wire_encoded_len;
use shamir_tx::CommitVisibility;
use shamir_types::access::Actor;
use shamir_types::core::own_frame::on_heap;
use shamir_types::types::common::{new_map, new_map_wc, TMap};
use shamir_types::types::value::QueryValue;

/// tx-aware variant of `execute_plan_impl`.
///
/// Uses `QueryRunner` with `Some(&mut tx)` so each mutation routes
/// through `execute_*_tx`. Reads route through `TableManager::read_tx`
/// with a shared `&TxContext` (Vector I.1), so a Serializable batch's
/// SELECT populates the read-set and SSI write-skew detection is live
/// end-to-end through this wire path.
///
/// Uses the per-call deadline derived from the interactive request's limits.
/// Nested execution inherits it; no commit or transaction-lifetime bound is
/// introduced by this entry.
#[allow(clippy::too_many_arguments)]
pub(in crate::query::batch) async fn execute_plan_tx(
    plan: &mut BatchPlan,
    queries: &TMap<OpSlot, QueryEntry>,
    resolver: &dyn BatchResolver,
    admin: Option<&dyn AdminExecutor>,
    invoker: Option<&dyn FunctionInvoker>,
    actor: &Actor,
    db_name: &str,
    tx: &mut shamir_tx::TxContext,
    scope: &ExecScope,
) -> Result<TMap<OpSlot, QueryResult>, BatchError> {
    let params = new_map();
    on_heap(|| {
        execute_plan_tx_impl(
            plan, queries, resolver, admin, invoker, actor, db_name, tx, 0, &params, scope,
        )
    })
    .await
}

#[allow(clippy::too_many_arguments)]
pub(in crate::query::batch) async fn execute_plan_tx_impl(
    plan: &mut BatchPlan,
    queries: &TMap<OpSlot, QueryEntry>,
    resolver: &dyn BatchResolver,
    admin: Option<&dyn AdminExecutor>,
    invoker: Option<&dyn FunctionInvoker>,
    actor: &Actor,
    db_name: &str,
    tx: &mut shamir_tx::TxContext,
    depth: usize,
    params: &TMap<u64, QueryValue>,
    scope: &ExecScope,
) -> Result<TMap<OpSlot, QueryResult>, BatchError> {
    let mut all_results: TMap<OpSlot, QueryResult> = new_map_wc(queries.len());

    for stage in &plan.stages {
        for alias in stage {
            // #666 checkpoint: once per stage-alias, BEFORE dispatching the
            // op. The `Err` this raises flows out of `execute_plan_tx_impl`
            // into `execute_transactional_impl`'s existing `Err` arm — the
            // one that releases pessimistic locks and never calls
            // `commit_tx` — so timeout cleanup is byte-identical to any
            // other op failure's cleanup.
            scope.check()?;
            let alias_str = alias.0.to_string();

            let entry = queries.get(alias).ok_or_else(|| BatchError::QueryError {
                alias: alias_str.clone(),
                message: "Query entry not found".to_string(),
                code: None,
            })?;

            let deps = plan.edge_provenance.get(alias);
            let resolved_refs = build_resolved_refs(&all_results, deps);
            let producers = on_heap(|| load_producers(queries, &resolved_refs, resolver)).await;

            // Epic03/B (#645): own `when` false, or cascaded from a
            // skipped DataFlow/Both dependency — do NOT execute the op.
            if skip_or_abort(
                entry,
                &alias_str,
                resolve_skip(
                    entry,
                    &all_results,
                    deps,
                    &resolved_refs,
                    params,
                    resolver.scalar_resolver(),
                    producers.clone(),
                ),
            )? {
                let result = skipped_query_result();
                if scope.enforce_result_size() {
                    scope.charge_bytes(ResultSize::result(&result))?;
                }
                all_results.insert(*alias, result);
                continue;
            }

            scope.charge_work(1)?;
            let mut runner = QueryRunner {
                resolver,
                admin,
                invoker,
                tx: Some(&mut *tx),
                actor: actor.clone(),
                db_name,
                depth,
                params,
                scope,
                producers,
                pending_shape: None,
            };
            let op_started = Instant::now();
            let _guard = register_op_watchdog(&alias_str);
            let result = on_heap(|| runner.run(&alias_str, entry, &resolved_refs)).await?;
            warn_if_op_slow(&alias_str, op_started.elapsed());
            if scope.enforce_result_size() {
                // Reads finish their own per-read meter in QueryRunner;
                // containers pay incrementally there as well. Their payloads
                // must not pay a second time at all_results insertion.
                if !matches!(
                    &entry.op,
                    BatchOp::Read(_) | BatchOp::Batch(_) | BatchOp::ForEach(_)
                ) {
                    scope.charge_bytes(ResultSize::result(&result))?;
                }
            }
            all_results.insert(*alias, result);
        }
    }

    Ok(all_results)
}

/// Refuse a transaction whose results cannot be sent back, while nothing of it
/// is in effect. The room of the receipt is not known yet, so a reply that is
/// too long by that much only is still refused after the commit.
fn check_reply_size(
    request: &BatchRequest,
    results: &TMap<OpSlot, QueryResult>,
    scope: &ExecScope,
) -> Result<(), BatchError> {
    let Some(max) = scope.reply_bound_in_doubt() else {
        return Ok(());
    };
    let actual = results
        .iter()
        .filter(|(alias, _)| crate::query::batch::receipts::is_selected(request, alias))
        // What does not encode is told where the reply is written.
        .filter_map(|(_, result)| wire_encoded_len(result).ok())
        .fold(0u64, |sum, len| sum.saturating_add(len as u64));
    if actual <= max as u64 {
        return Ok(());
    }
    Err(BatchError::LimitExceeded {
        kind: LimitKind::ResultBytes,
        actual,
        max: max as u64,
    })
}

/// Open a tx, execute the plan inside it, commit (or propagate abort).
///
/// Returns the per-query results AND the populated TransactionInfo
/// (committed or aborted with reason).
#[allow(clippy::too_many_arguments)]
pub(in crate::query::batch) async fn execute_transactional_impl(
    request: &BatchRequest,
    plan: &mut BatchPlan,
    resolver: &dyn BatchResolver,
    admin: Option<&dyn AdminExecutor>,
    invoker: Option<&dyn FunctionInvoker>,
    actor: &Actor,
    db_name: &str,
    depth: usize,
    params: &TMap<u64, QueryValue>,
    scope: &ExecScope,
) -> Result<
    (
        TMap<OpSlot, QueryResult>,
        Option<shamir_query_types::batch::TransactionInfo>,
    ),
    BatchError,
> {
    // Determine target repo (cross-repo guard already enforced single).
    let repos = if depth == 0 {
        scope.root_metadata().map(|m| m.repos.clone())
    } else {
        None
    }
    .unwrap_or_else(|| shamir_query_types::batch::distinct_repos(&request.queries));
    let repo_name = repos.into_iter().next().unwrap_or_default();

    if repo_name.is_empty() {
        return Err(BatchError::QueryError {
            alias: String::new(),
            message: "transactional batch has no data ops to target a repo".into(),
            code: None,
        });
    }

    let pinned_resolver = resolver
        .pin_repo(&repo_name)
        .map_err(|e| BatchError::QueryError {
            alias: String::new(),
            message: format!("resolve_repo({}): {}", repo_name, e),
            code: None,
        })?;
    let resolver = pinned_resolver.as_deref().unwrap_or(resolver);
    let repo = resolver
        .resolve_repo(&repo_name)
        .await
        .map_err(|e| BatchError::QueryError {
            alias: String::new(),
            message: format!("resolve_repo({}): {}", repo_name, e),
            code: None,
        })?;

    let visibility_wait = request
        .visibility_wait
        .unwrap_or_else(|| repo.commit_visibility_wait());

    // Parse isolation (strict typed enum — exhaustive match, no fallback).
    let iso = match request.isolation {
        Some(WireIsolationLevel::Serializable) => shamir_tx::IsolationLevel::Serializable,
        Some(WireIsolationLevel::Pessimistic) => shamir_tx::IsolationLevel::Pessimistic,
        Some(WireIsolationLevel::Snapshot) | None => shamir_tx::IsolationLevel::Snapshot,
    };

    let (mut tx, _guard) =
        on_heap(|| repo.begin_tx(iso))
            .await
            .map_err(|e| BatchError::QueryError {
                alias: String::new(),
                message: format!("begin_tx: {}", e),
                code: None,
            })?;
    #[cfg(any(test, feature = "test-util"))]
    resolver.transaction_opened(&repo_name, tx.tx_id.0).await;
    tx.set_cancel_handle(scope.cancel_handle().cloned());
    // Thread the actor into the tx for commit-time provenance (R2).
    tx.set_actor(actor.clone());
    // Opt into async-index commit visibility when the wire client requests
    // it (v4 `index_visibility: "async"`; the old `durability: "async_index"`
    // string is gone). Absent or `"sync"` keeps CommitVisibility::Synchronous
    // so existing behaviour is byte-identical.
    if request.index_visibility == Some(IndexVisibility::Async) {
        tx.set_visibility(CommitVisibility::AsyncIndex);
    }
    let snapshot_version = tx.snapshot_version;
    let tx_id = tx.tx_id.0;

    // Execute plan in tx mode. The guard covers a caller dropping this future
    // mid-plan (a disconnect): the statements' record locks are still released.
    let mut locks = crate::tx::TxLockGuard::new(&mut tx, &repo);
    let plan_result = on_heap(|| {
        execute_plan_tx_impl(
            plan,
            &request.queries,
            resolver,
            admin,
            invoker,
            actor,
            db_name,
            &mut locks,
            depth,
            params,
            scope,
        )
    })
    .await;

    // #666 checkpoint: the LAST consultation of the deadline, immediately
    // BEFORE the commit decision. If the budget elapsed while the final
    // op was executing, the tx must NOT be committed — folding the check
    // into `plan_result` here routes the expired-budget case through the
    // very same `Err` arm below (pessimistic-lock release + RAII rollback,
    // `commit_tx` never called). Once `commit_tx` is entered, the deadline
    // is never consulted again: `commit_tx` always runs to completion,
    // uncancelled, and its outcome is always observed and reported
    // truthfully (its doc comment forbids racing it under
    // `tokio::select!`/`tokio::time::timeout`).
    let plan_result = plan_result.and_then(|results| {
        scope.check()?;
        scope.check_work(0)?;
        crate::query::batch::receipts::reserve(&results, &request.queries, depth, scope)?;
        // A nested body is not the reply of the request.
        if depth == 0 {
            check_reply_size(request, &results, scope)?;
        }
        Ok(results)
    });

    match plan_result {
        Err(plan_err) => {
            // Drop tx without commit = RAII rollback. Release any Level-3
            // pessimistic locks the tx held so blocked txs can proceed (the
            // locks live in the per-table MvccStore, not in TxContext, so
            // dropping TxContext alone does not free them). No-op for
            // Snapshot / Serializable (locked_keys is empty).
            locks.release().await;

            // #666: a deadline-exceeded abort keeps its identity all the
            // way to the caller — `ExecutionTimedOut` is a top-level batch
            // outcome (the server maps it to the `timeout` error code),
            // not a per-query failure to be folded into an
            // `aborted`-TransactionInfo `Ok` response. The lock release +
            // RAII rollback above have already run at this point, so the
            // cleanup is identical either way.
            if matches!(
                plan_err,
                BatchError::ExecutionTimedOut { .. }
                    | BatchError::TooManyQueries { .. }
                    | BatchError::TooManyIterations { .. }
                    | BatchError::LimitExceeded { .. }
                    | BatchError::AsOfVisibilityTimeout { .. }
                    | BatchError::Cancelled
            ) {
                return Err(plan_err);
            }

            let info = shamir_query_types::batch::TransactionInfo::aborted(
                tx_id,
                plan_abort_fault(&plan_err),
            );
            Ok((new_map(), Some(info)))
        }
        Ok(results) => {
            // The commit pipeline arms its own guard.
            locks.disarm();
            let commit_started = Instant::now();
            let commit_result = on_heap(|| {
                crate::tx::ack::commit_tx_with_cancel(
                    tx,
                    &repo,
                    visibility_wait,
                    scope.cancel_handle().cloned(),
                )
            })
            .await;
            QueryRunner::observe_commit(
                resolver,
                &repo_name,
                commit_started.elapsed(),
                commit_result.is_err(),
            );
            match commit_result {
                Ok(outcome) => {
                    // Thread the commit's materialization state to the
                    // client. `Complete` → materialized=true (projections
                    // applied inline); `Deferred` → materialized=false (the
                    // commit is durable via its WAL entry, but projection
                    // was deferred to crash-recovery). A `Deferred` outcome
                    // is still COMMITTED — see `MaterializationState`.
                    let info = shamir_query_types::batch::TransactionInfo::committed(
                        outcome.tx_id,
                        outcome.snapshot_version,
                        outcome.commit_version,
                        outcome.materialized(),
                    )
                    .with_visibility(outcome.visibility);
                    Ok((results, Some(info)))
                }
                Err(crate::tx::CommitError::Cancelled) => Err(BatchError::Cancelled),
                Err(commit_err) => {
                    // The commit outcome is returned as metadata — never
                    // swallowed here — because the CALLER decides the
                    // disposition:
                    //   * a top-level transactional batch returns this as
                    //     `Ok((results, Some(info)))` with `transaction`
                    //     metadata exactly as before (no behaviour change on
                    //     that path: an aborted or `indeterminate` outcome is
                    //     still a `Some(info)` on an `Ok` response);
                    //   * a `for_each` iteration (`arms/read.rs`) inspects
                    //     `info.status` and turns a non-committed outcome into
                    //     an iteration failure.
                    // `into_transaction_info` is what classifies the error
                    // (abort `reason` + its stable `abort_code`, or the
                    // `indeterminate` status for a possibly-written WAL frame);
                    // this arm must not narrow or re-interpret that.
                    let info = commit_error_transaction_info(commit_err, tx_id, snapshot_version);
                    if info.is_committed() {
                        Ok((results, Some(info)))
                    } else {
                        Ok((new_map(), Some(info)))
                    }
                }
            }
        }
    }
}
