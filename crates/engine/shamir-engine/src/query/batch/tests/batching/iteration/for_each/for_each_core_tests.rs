use futures::StreamExt;
use shamir_query_types::batch::{BatchLimits, BatchOp, TransactionStatus};
use shamir_types::access::Actor;

use super::super::support::{
    batch_req, entry, entry_after, entry_silent, f_eq, for_each_op, insert_order_body,
    insert_order_body_with_div_guard, insert_row_op, loop_iterations, order_ids, order_ids_repo,
    read_all, read_where, result, setup, user_ids, user_ids_repo, wrap_for_each, RowVal,
    TxTestResolver,
};
use crate::query::batch::{execute_batch_unchecked as execute_batch, BatchError};
use crate::query::TableRef;
use crate::repo::repo_types::BoxRepoFactory;
use crate::repo::RepoInstance;
use crate::table::TableConfig;
use shamir_query_types::filter::FilterValue;

// ============================================================================
// Test 1: for_each_zero_iterations
// ============================================================================

#[tokio::test]
async fn for_each_zero_iterations() {
    let resolver = setup().await;
    let orders = order_ids(&resolver.db).await;

    let fe = for_each_op(FilterValue::Array(vec![]), insert_order_body(&orders));
    let req = wrap_for_each(fe);

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let list = loop_iterations(result(&resp, 0));
    assert_eq!(list.len(), 0, "zero elements → zero iterations");
}

// ============================================================================
// Test 2: for_each_one_iteration_binds_row
// ============================================================================

#[tokio::test]
async fn for_each_one_iteration_binds_row() {
    let resolver = setup().await;
    let orders = order_ids(&resolver.db).await;

    let fe = for_each_op(
        FilterValue::Array(vec![FilterValue::Int(7)]),
        insert_order_body(&orders),
    );
    let req = wrap_for_each(fe);

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let list = loop_iterations(result(&resp, 0));
    assert_eq!(list.len(), 1, "one element → one iteration");

    // Verify the order was actually inserted with user_id == 7 (bind_row
    // resolved and passed as $param into the body).

    let read_req = batch_req(
        2,
        false,
        vec![(
            0,
            entry(BatchOp::Read(read_where(
                "orders",
                f_eq(orders.user_id, FilterValue::Int(7)),
            ))),
        )],
    );
    let read_resp = execute_batch(&read_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    assert_eq!(
        result(&read_resp, 0).records.len(),
        1,
        "bind_row's value must have been passed into the body as $param"
    );
}

// ============================================================================
// Test 3: for_each_n_iterations_accumulate_list
// ============================================================================

#[tokio::test]
async fn for_each_n_iterations_accumulate_list() {
    let resolver = setup().await;
    let orders = order_ids(&resolver.db).await;
    let users = user_ids(&resolver.db).await;

    let fe = for_each_op(
        FilterValue::Array(vec![
            FilterValue::Int(1),
            FilterValue::Int(2),
            FilterValue::Int(3),
        ]),
        insert_order_body(&orders),
    );
    let req = wrap_for_each(fe);

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let list = loop_iterations(result(&resp, 0));
    assert_eq!(list.len(), 3, "three elements → three iterations");

    // All three orders must exist.
    let seed = batch_req(
        0,
        false,
        vec![(
            0,
            entry_silent(BatchOp::Insert(insert_row_op(
                "users",
                &[(users.uid, RowVal::Bool(true))],
            ))),
        )],
    );
    execute_batch(&seed, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let read_req = batch_req(
        3,
        false,
        vec![(0, entry(BatchOp::Read(read_all("orders"))))],
    );
    let read_resp = execute_batch(&read_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    assert_eq!(
        result(&read_resp, 0).records.len(),
        3,
        "each of the 3 iterations must have inserted exactly 1 order row"
    );
}

// ============================================================================
// Test 4: for_each_max_iterations_exceeded_errors_before_first_iteration
// ============================================================================

#[tokio::test]
async fn for_each_max_iterations_exceeded_errors_before_first_iteration() {
    let resolver = setup().await;
    let orders = order_ids(&resolver.db).await;

    let mut body = insert_order_body(&orders);
    body.limits = BatchLimits {
        max_iterations: 2,
        ..BatchLimits::default()
    };

    let fe = for_each_op(
        FilterValue::Array(vec![
            FilterValue::Int(1),
            FilterValue::Int(2),
            FilterValue::Int(3),
        ]),
        body,
    );
    let req = wrap_for_each(fe);

    let err = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .expect_err("3 elements > max_iterations(2) must error before iteration 0");
    assert!(
        matches!(
            err,
            BatchError::TooManyIterations {
                actual: 3,
                max: 2,
                ..
            }
        ),
        "expected TooManyIterations{{actual:3,max:2}}, got {:?}",
        err
    );

    // No orders must have been inserted — the gate runs BEFORE iteration 0,
    // never a partial run.
    let read_req = batch_req(
        4,
        false,
        vec![(0, entry(BatchOp::Read(read_all("orders"))))],
    );
    let read_resp = execute_batch(&read_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    assert_eq!(
        result(&read_resp, 0).records.len(),
        0,
        "no iteration must have run when max_iterations is exceeded up-front"
    );
}

// ============================================================================
// Test 5: for_each_iteration_error_aborts_whole_tx_batch
// ============================================================================

#[tokio::test]
async fn for_each_iteration_error_aborts_whole_tx_batch() {
    let factory = BoxRepoFactory::in_memory();
    let repo = RepoInstance::from_factory("test".into(), factory, vec![TableConfig::new("users")])
        .await
        .unwrap();
    let resolver = TxTestResolver { repo: repo.clone() };
    let users = user_ids_repo(&repo).await;

    // Loop body: insert a row into a table that does NOT exist, so every
    // iteration fails. Wrapped in a transactional outer batch.
    let mut bad_op = insert_row_op("users", &[(users.name, RowVal::Str("x".to_string()))]);
    bad_op.insert_into = TableRef::new("nonexistent_table");

    let body = batch_req(200, false, vec![(0, entry(BatchOp::Insert(bad_op)))]);

    // Outer: first insert a real row, then the ForEach (which will fail).
    // Wrapped in a transactional batch — the ForEach failure must abort the
    // WHOLE batch, rolling back the first insert too.
    let good_op = insert_row_op(
        "users",
        &[(users.name, RowVal::Str("fe_tx_test".to_string()))],
    );
    let outer_req = batch_req(
        5,
        true, // atomic — must roll back everything on failure
        vec![
            (0, entry(BatchOp::Insert(good_op))),
            (
                1,
                entry_after(
                    BatchOp::ForEach(for_each_op(
                        FilterValue::Array(vec![FilterValue::Int(1), FilterValue::Int(2)]),
                        body,
                    )),
                    &[0],
                ),
            ),
        ],
    );

    let resp = execute_batch(&outer_req, &resolver, None, None, Actor::System, "test")
        .await
        .expect("execute_batch itself succeeds; the abort is reported via TransactionInfo");

    let tx_info = resp
        .transaction
        .as_ref()
        .expect("transactional batch must carry TransactionInfo");
    assert_eq!(
        tx_info.status,
        TransactionStatus::Aborted,
        "a for_each iteration failure must abort the whole tx batch, not commit a partial prefix"
    );

    // The table must be EMPTY — the "good" insert was rolled back too.
    let tbl = repo.get_table("users").await.unwrap();
    let stream = tbl.list_stream(64);
    futures::pin_mut!(stream);
    let mut count = 0usize;
    while let Some(batch) = stream.next().await {
        count += batch.unwrap().len();
    }
    assert_eq!(
        count, 0,
        "tx abort must roll back the 'good' insert that ran before the failing for_each; found {} rows",
        count
    );
}

// ============================================================================
// #661 — thread the outer tx into ForEach body recursion.
//
// `for_each_iteration_error_aborts_whole_tx_batch` above makes EVERY
// iteration fail at validation time (table `nonexistent_table` never
// exists), so it never actually exercised "a successful iteration's write
// gets rolled back" -- only "zero successful iterations happened, and the
// pre-loop 'good' insert rolled back". Before #661's fix, a nested ForEach
// body reused the outer TxContext ONLY conceptually: `execute_batch_impl`
// always independently decided transactional-vs-not from the body's own
// `transactional` flag, so with `body.transactional == false` (the only
// reachable case once `nested_tx_not_supported` rejects the other combo)
// each iteration's write committed through its own implicit per-op
// transaction, entirely disconnected from the outer TxContext -- a
// genuinely-successful iteration 0 would durably survive even though the
// outer batch reports "aborted". This section adds the DATA-DEPENDENT
// mid-loop-failure case that would have caught that gap.
// ============================================================================

/// A TRANSACTIONAL outer batch containing a `ForEach` over `[1, 0, 2]`
/// (`bind_row` = binding slot 0) where:
///   - iteration 0 (`1`) SUCCEEDS -- a real row is written (`user_id=1`).
///   - iteration 1 (`0`) FAILS on a genuine data-dependent condition:
///     the body's own `guard` field is `$fn: math/mod(1, $param 0)`,
///     which errors with `div_by_zero` when the bound value is `0` (see
///     `insert_order_body_with_div_guard`'s doc comment for why this
///     technique is used instead of a unique-index violation — the
///     "obvious" unique-index approach does NOT actually detect a conflict
///     across iterations of the SAME still-open transaction, since
///     unique-key validation only ever checks against DURABLE committed
///     state, never against another iteration's own uncommitted stage in
///     the same tx).
///   - iteration 2 never runs.
///
/// Before #661's fix, this test would FAIL: iteration 0's insert routed
/// through `execute_batch_impl`'s non-transactional path (an implicit,
/// independently-committing single-op transaction) because the ForEach
/// body itself has `transactional: false` -- entirely disconnected from
/// the outer TxContext. The outer batch would still report
/// `tx_info.status == "aborted"` (the top-level `execute_transactional_impl`
/// correctly aborts ITS OWN tx, which touched nothing), but iteration 0's
/// row would durably survive in the table regardless, because it was never
/// part of that tx to begin with. This test's decisive assertion -- a
/// FRESH read of `orders` shows ZERO rows after the abort -- is exactly the
/// assertion the old code could not satisfy. After the fix, iteration 0's
/// write flows through the SAME outer `TxContext` (via
/// `run_nested_body_in_outer_tx`/`execute_plan_tx_impl`), so the outer
/// tx's RAII rollback-on-error (dropping the tx without commit) genuinely
/// undoes it.
#[tokio::test]
async fn for_each_partial_iterations_roll_back_on_later_failure() {
    let factory = BoxRepoFactory::in_memory();
    let repo = RepoInstance::from_factory(
        "test".into(),
        factory,
        vec![TableConfig::new("users"), TableConfig::new("orders")],
    )
    .await
    .unwrap();
    let resolver = TxTestResolver { repo: repo.clone() };
    let orders = order_ids_repo(&repo).await;

    let fe = for_each_op(
        FilterValue::Array(vec![
            FilterValue::Int(1), // iteration 0: succeeds, writes user_id=1
            FilterValue::Int(0), // math/mod(1, 0) -> div_by_zero -> Err
            FilterValue::Int(2), // must never run
        ]),
        insert_order_body_with_div_guard(&orders),
    );

    let outer_req = batch_req(
        661,
        true, // atomic — must roll back iteration 0's write
        vec![(0, entry(BatchOp::ForEach(fe)))],
    );

    let resp = execute_batch(&outer_req, &resolver, None, None, Actor::System, "test")
        .await
        .expect("execute_batch itself succeeds; the abort is reported via TransactionInfo");

    let tx_info = resp
        .transaction
        .as_ref()
        .expect("transactional batch must carry TransactionInfo");
    assert_eq!(
        tx_info.status,
        TransactionStatus::Aborted,
        "iteration 1's math/mod div_by_zero failure must abort the whole tx batch"
    );

    // Decisive assertion (the one #661 broke): a FRESH read of `orders`
    // must show ZERO rows — iteration 0's already-succeeded write must be
    // genuinely rolled back along with the rest of the tx, not durably
    // committed independently.
    let read_req = batch_req(
        662,
        false,
        vec![(0, entry(BatchOp::Read(read_all("orders"))))],
    );
    let read_resp = execute_batch(&read_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    assert_eq!(
        result(&read_resp, 0).records.len(),
        0,
        "iteration 0's write must be rolled back along with the rest of the \
         outer tx — this is the exact case #661 broke: an already-succeeded \
         iteration silently committing independently of the outer transaction"
    );
}

/// Positive/happy-path regression guard: a TRANSACTIONAL outer batch with a
/// multi-iteration `ForEach` where EVERY iteration succeeds must still
/// COMMIT normally and all rows must be visible afterward — the #661 fix
/// (threading the outer tx through nested recursion) must not break the
/// common, all-succeed case.
#[tokio::test]
async fn for_each_all_iterations_succeed_commits_and_all_rows_visible() {
    let factory = BoxRepoFactory::in_memory();
    let repo = RepoInstance::from_factory(
        "test".into(),
        factory,
        vec![TableConfig::new("users"), TableConfig::new("orders")],
    )
    .await
    .unwrap();
    let resolver = TxTestResolver { repo: repo.clone() };
    let orders = order_ids_repo(&repo).await;

    let fe = for_each_op(
        FilterValue::Array(vec![
            FilterValue::Int(1),
            FilterValue::Int(2),
            FilterValue::Int(3),
        ]),
        insert_order_body(&orders),
    );

    let outer_req = batch_req(663, true, vec![(0, entry(BatchOp::ForEach(fe)))]);

    let resp = execute_batch(&outer_req, &resolver, None, None, Actor::System, "test")
        .await
        .expect("all-iterations-succeed for_each must not error");

    let tx_info = resp
        .transaction
        .as_ref()
        .expect("transactional batch must carry TransactionInfo");
    assert_eq!(
        tx_info.status,
        TransactionStatus::Committed,
        "when every iteration succeeds, the outer tx must commit normally"
    );

    let list = loop_iterations(result(&resp, 0));
    assert_eq!(list.len(), 3, "three elements → three iterations");

    let read_req = batch_req(
        664,
        false,
        vec![(0, entry(BatchOp::Read(read_all("orders"))))],
    );
    let read_resp = execute_batch(&read_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    assert_eq!(
        result(&read_resp, 0).records.len(),
        3,
        "all 3 committed iterations' rows must be visible after the tx commits"
    );
}

// ============================================================================
// Transactional-body abort surfaces the abort's stable code.
// ============================================================================

#[tokio::test]
async fn transactional_body_abort_fails_the_iteration_with_its_stable_code() {
    let factory = BoxRepoFactory::in_memory();
    let repo = RepoInstance::from_factory(
        "test".into(),
        factory,
        vec![TableConfig::new("users"), TableConfig::new("orders")],
    )
    .await
    .unwrap();
    let resolver = TxTestResolver { repo: repo.clone() };
    let orders = order_ids_repo(&repo).await;

    // Body: insert one row, then a Call. A Call inside a transaction is
    // rejected by the engine with the stable code
    // `call_in_tx_not_supported`, which aborts the body's transaction.
    let ins_op = insert_row_op(
        "orders",
        &[
            (orders.user_id, RowVal::Int(1)),
            (orders.note, RowVal::Str("body".to_string())),
        ],
    );
    let body = batch_req(
        700,
        true, // the body opens its own transaction
        vec![
            (0, entry_silent(BatchOp::Insert(ins_op))),
            (
                1,
                entry_after(
                    BatchOp::Call(shamir_query_types::call::CallOp {
                        call: "some_function".to_string(),
                        params: Vec::new(),
                        repo: "main".to_string(),
                    }),
                    &[0],
                ),
            ),
        ],
    );
    let fe = for_each_op(FilterValue::Array(vec![FilterValue::Int(1)]), body);
    // `wrap_for_each` builds a NON-transactional outer batch, so the
    // transactional body runs through `execute_planned_batch_impl`'s own
    // transaction rather than the outer tx.
    let req = wrap_for_each(fe);

    let err = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .expect_err("an aborted transactional iteration must fail the outer op");
    assert_eq!(
        err.code(),
        Some("call_in_tx_not_supported"),
        "the iteration failure must carry the abort's stable code, got: {err:?}"
    );

    // Nothing was committed by the aborted body.
    let read_req = batch_req(
        701,
        false,
        vec![(0, entry(BatchOp::Read(read_all("orders"))))],
    );
    let read_resp = execute_batch(&read_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    assert_eq!(
        result(&read_resp, 0).records.len(),
        0,
        "the aborted transactional body must not leave its insert behind"
    );
}
