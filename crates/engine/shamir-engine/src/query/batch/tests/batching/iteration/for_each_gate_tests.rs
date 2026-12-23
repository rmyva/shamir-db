use shamir_query_types::batch::{BatchOp, TransactionStatus};
use shamir_types::access::Actor;

use super::support::{
    batch_req, entry, for_each_op, insert_order_and_user_body, insert_row_op, loop_iterations,
    order_ids, order_ids_repo, read_all, result, setup, user_ids, user_ids_repo, wrap_for_each,
    RowVal,
};
use crate::db_instance::db_instance::DbInstance;
use crate::query::batch::{
    execute_batch_unchecked as execute_batch, BatchError, BatchResolver, TableResolver,
};
use crate::query::TableRef;
use crate::repo::repo_types::BoxRepoFactory;
use crate::repo::RepoInstance;
use crate::table::{TableConfig, TableManager};
use shamir_query_types::filter::FilterValue;
use shamir_storage::error::DbResult;

/// Wraps a [`TestResolver`]'s `db` and counts every `resolve()` call —
/// used to prove `validate_tables` (invoked once via
/// `plan_and_validate_batch`, hoisted out of the `ForEach` loop) is no
/// longer invoked once per iteration.
struct CountingResolver {
    db: DbInstance,
    resolve_calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

#[async_trait::async_trait]
impl TableResolver for CountingResolver {
    async fn resolve(&self, table_ref: &TableRef) -> DbResult<TableManager> {
        self.resolve_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.db.get_table("default", &table_ref.table).await
    }
}

#[async_trait::async_trait]
impl BatchResolver for CountingResolver {
    async fn resolve_repo(&self, _repo_name: &str) -> DbResult<crate::tx::RepoCore> {
        self.db
            .get_repo("default")
            .map(|repo| repo.core.clone())
            .ok_or_else(|| {
                shamir_storage::error::DbError::NotFound("repo 'default' not found".into())
            })
    }
}

/// Same counting wrapper as [`CountingResolver`], but over a
/// [`TxTestResolver`]-shaped `RepoInstance` — used to prove the fix on the
/// tx arm (`run_nested_body_in_outer_tx`), not just the non-tx arm.
struct CountingTxResolver {
    repo: RepoInstance,
    resolve_calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

#[async_trait::async_trait]
impl TableResolver for CountingTxResolver {
    async fn resolve(&self, table_ref: &TableRef) -> DbResult<TableManager> {
        self.resolve_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.repo.get_table(&table_ref.table).await
    }
}

#[async_trait::async_trait]
impl BatchResolver for CountingTxResolver {
    async fn resolve_repo(&self, _repo_name: &str) -> DbResult<crate::tx::RepoCore> {
        Ok(self.repo.core.clone())
    }
}

/// (b) A `for_each` body referencing a table that does not exist must still
/// fail validation — and it must do so BEFORE iteration 0 ever dispatches
/// any op, not mid-loop after some iterations already ran. The loop body
/// carries a VALID earlier literal write (body slot 0, a real `users` row)
/// to prove the rejection is attributable to the body's missing target and
/// not a blanket refusal of the request: the whole batch is rejected up
/// front with the EXACT `unknown_table` error, and neither the loop's
/// writes NOR the valid literal write lands (zero rows in BOTH tables,
/// across an `over` with 3 elements). The missing table is the body's
/// slot-1 READ — a missing non-Read target would take the per-slot
/// `QueryError` shape instead (`batch_validate.rs` maps only an absent
/// READ under an existing repo to the shared `unknown_table` refusal).
#[tokio::test]
async fn for_each_body_table_not_found_fails_before_first_iteration_non_tx() {
    let resolver = setup().await;
    let users = user_ids(&resolver.db).await;

    // The loop body: a fully literal, valid `users` insert at body slot 0,
    // then a READ of a table that does not exist at body slot 1. The body
    // is planned and validated ONCE in `run_for_each_arm` (via
    // `plan_and_validate_batch`) BEFORE iteration 0 dispatches — so the
    // body's earlier valid write can never run — which is exactly what the
    // zero-row read-back below proves.
    let body = batch_req(
        102,
        false,
        vec![
            (
                0,
                entry(BatchOp::Insert(insert_row_op(
                    "users",
                    &[(users.uid, RowVal::Int(1))],
                ))),
            ),
            (1, entry(BatchOp::Read(read_all("nonexistent_table")))),
        ],
    );
    let fe = for_each_op(
        FilterValue::Array(vec![
            FilterValue::Int(1),
            FilterValue::Int(2),
            FilterValue::Int(3),
        ]),
        body,
    );
    let req = wrap_for_each(fe);

    // The EXACT wire error: empty alias, the stable `unknown_table` code
    // and the fixed server-owned text — not a generic `Internal` fault.
    assert_eq!(
        execute_batch(&req, &resolver, None, None, Actor::System, "test")
            .await
            .expect_err("a for_each body referencing a nonexistent table must fail validation"),
        BatchError::query_coded("", "unknown_table", "table is unavailable"),
        "validation must reject the missing loop-body table with the exact \
         typed error",
    );

    // Zero rows in BOTH tables — proves iteration 0 never even ran its
    // FIRST op, and that the body's valid literal write did not land
    // either: the body-level validation pass rejects the loop up front,
    // before any iteration dispatches (the valid body write proves the
    // rejection is the body's missing READ target, not a blanket refusal).
    let read_req = batch_req(
        10,
        false,
        vec![
            (0, entry(BatchOp::Read(read_all("users")))),
            (1, entry(BatchOp::Read(read_all("orders")))),
        ],
    );
    let read_resp = execute_batch(&read_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    assert_eq!(
        result(&read_resp, 0).records.len(),
        0,
        "no iteration must have written anything and the valid literal \
         write must not land -- validation must reject the body before the \
         loop starts iterating, not mid-loop"
    );
    assert_eq!(
        result(&read_resp, 1).records.len(),
        0,
        "no order row may exist after the up-front validation rejection"
    );
}

/// (a) + (c): a multi-query `for_each` body (2 Insert ops touching 2
/// different tables) over N iterations still produces byte-identical,
/// fully correct results after the hoist (N rows in EACH table) — AND a
/// `resolve()` call counter proves `validate_tables` ran exactly ONCE for
/// the whole loop, not once per iteration.
#[tokio::test]
async fn for_each_plan_validate_runs_once_not_per_iteration_non_tx() {
    let resolver = setup().await;
    let orders = order_ids(&resolver.db).await;
    let users = user_ids(&resolver.db).await;
    let resolve_calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counting = CountingResolver {
        db: resolver.db.clone(),
        resolve_calls: resolve_calls.clone(),
    };

    let n = 5usize;
    let fe = for_each_op(
        FilterValue::Array((0..n as i64).map(FilterValue::Int).collect()),
        insert_order_and_user_body(&orders, &users),
    );
    let req = wrap_for_each(fe);

    let resp = execute_batch(&req, &counting, None, None, Actor::System, "test")
        .await
        .unwrap();
    let list = loop_iterations(result(&resp, 0));
    assert_eq!(list.len(), n, "n elements -> n iterations");

    // Decisive call-count proof, captured BEFORE the read-back verification
    // below adds its own resolve() calls.
    //
    // `plan_and_validate_batch` (`BatchPlanner::plan` + `validate_tables`)
    // now runs ONCE for the whole loop, resolving the body's 2 distinct
    // tables exactly once each ("validate" below).
    //
    // Each of the n iterations' Insert dispatches then resolves its OWN
    // table once more ("dispatch" below) — `QueryRunner::run`'s per-op
    // resolve, unrelated to this fix, unavoidable real work needed to get
    // the actual `TableManager` handle.
    //
    // PLUS a one-time, constant overhead unrelated to this fix or to `n`:
    // the very FIRST Insert's `require_footprint_if_fk_child` hook warms
    // the repo's FK-reverse-cache (`get_or_build_by_parent` ->
    // `build_reverse_fk_entries`), which does its own repo-wide
    // `resolver.resolve()` scan over EVERY table in the repo (2 here) —
    // see `fk_reverse_cache.rs`. That scan runs exactly ONCE ever (the
    // cache is warm for every subsequent Insert, in this iteration and
    // all future ones), so it does NOT scale with `n` and is orthogonal
    // to the P2 fix under test ("fk_warmup" below).
    //
    // Total = validate (2) + fk_warmup (2) + dispatch (n*2). Before the P2
    // fix, `validate_tables` re-ran INSIDE the loop on every iteration
    // too (fk_warmup is unaffected either way — it was already a
    // once-only cache build before this fix), so the total would have
    // been n*2 (validate) + 2 (fk_warmup) + n*2 (dispatch) = 4*n + 2.
    let calls = resolve_calls.load(std::sync::atomic::Ordering::SeqCst);
    let validate = 2;
    let fk_warmup = 2;
    let dispatch = n * 2;
    let expected = validate + fk_warmup + dispatch;
    let pre_fix_would_be = n * 2 + fk_warmup + dispatch;
    assert_eq!(
        calls, expected,
        "expected 1 upfront validate_tables pass ({validate} resolves, 2 \
         distinct tables) + {fk_warmup} one-time FK-reverse-cache warmup \
         resolves (once ever, not per-iteration) + {dispatch} \
         per-iteration dispatch resolves (2 tables x {n} iterations) = \
         {expected}; got {calls} resolve() calls -- {pre_fix_would_be} \
         would mean validate_tables is still re-running once per \
         iteration (the bug this fix closes)"
    );

    // Correctness: the multi-query body ran to completion on EVERY
    // iteration (not just validated once and then silently skipped) —
    // exactly n rows landed in BOTH tables.
    let read_req = batch_req(
        11,
        false,
        vec![
            (0, entry(BatchOp::Read(read_all("orders")))),
            (1, entry(BatchOp::Read(read_all("users")))),
        ],
    );
    let read_resp = execute_batch(&read_req, &counting, None, None, Actor::System, "test")
        .await
        .unwrap();
    assert_eq!(result(&read_resp, 0).records.len(), n);
    assert_eq!(result(&read_resp, 1).records.len(), n);
}

/// Same call-count proof as
/// [`for_each_plan_validate_runs_once_not_per_iteration_non_tx`], but for
/// the TX arm (`run_nested_body_in_outer_tx`) — an outer `transactional:
/// true` batch containing the `for_each`, so every iteration reuses the
/// outer `TxContext` (#661).
#[tokio::test]
async fn for_each_plan_validate_runs_once_not_per_iteration_tx() {
    let factory = BoxRepoFactory::in_memory();
    let repo = RepoInstance::from_factory(
        "test".into(),
        factory,
        vec![TableConfig::new("orders"), TableConfig::new("users")],
    )
    .await
    .unwrap();
    let orders = order_ids_repo(&repo).await;
    let users = user_ids_repo(&repo).await;
    let resolve_calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counting = CountingTxResolver {
        repo: repo.clone(),
        resolve_calls: resolve_calls.clone(),
    };

    let n = 4usize;
    let outer_req = batch_req(
        12,
        true,
        vec![(
            0,
            entry(BatchOp::ForEach(for_each_op(
                FilterValue::Array((0..n as i64).map(FilterValue::Int).collect()),
                insert_order_and_user_body(&orders, &users),
            ))),
        )],
    );

    let resp = execute_batch(&outer_req, &counting, None, None, Actor::System, "test")
        .await
        .unwrap();
    let tx_info = resp
        .transaction
        .as_ref()
        .expect("transactional batch must carry TransactionInfo");
    assert_eq!(
        tx_info.status,
        TransactionStatus::Committed,
        "all n iterations must succeed and the outer tx must commit"
    );

    // Same accounting as
    // `for_each_plan_validate_runs_once_not_per_iteration_non_tx`: validate
    // (2, once) + fk_warmup (2, one-time repo-wide FK-reverse-cache scan on
    // the very first Insert, unrelated to this fix and not per-iteration)
    // + dispatch (n*2, each iteration's 2 real Insert resolves).
    let calls = resolve_calls.load(std::sync::atomic::Ordering::SeqCst);
    let validate = 2;
    let fk_warmup = 2;
    let dispatch = n * 2;
    let expected = validate + fk_warmup + dispatch;
    let pre_fix_would_be = n * 2 + fk_warmup + dispatch;
    assert_eq!(
        calls, expected,
        "run_nested_body_in_outer_tx must plan/validate the loop body ONCE \
         before iterating (1 pass x 2 distinct tables) + {fk_warmup} \
         one-time FK-reverse-cache warmup resolves + {dispatch} \
         per-iteration dispatch resolves; got {calls} resolve() calls, \
         expected {expected} -- {pre_fix_would_be} would mean the pre-fix \
         once-per-iteration re-validation is back"
    );
}
