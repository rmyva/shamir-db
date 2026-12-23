//! P3 — nested sub-batch executor tests.
//!
//! Covers: bind resolution, param injection, tx-in-tx guard,
//! unbound_param error, and sub-batch atomicity.

use shamir_query_builder::dict::FieldResolver;
use shamir_query_types::batch::{BatchOp, RequestDurability, TransactionStatus};
use shamir_types::access::Actor;

use super::support::{
    batch_req, entry, entry_after, entry_silent, f_eq, insert_row_op, nav_field, nav_index, param,
    qref, read_where, result, setup, sub_batch_entry, sub_batch_map, RowVal, TxTestResolver,
};
use crate::query::batch::batch_execute::TEST_FAIL_SYNCED_FLUSH_DB;
use crate::query::batch::execute_batch_unchecked as execute_batch;
use crate::query::batch::execute_in_open_tx_unchecked as execute_in_open_tx;
use crate::query::batch::open_interactive_tx;
use crate::query::TableRef;
use crate::repo::repo_types::BoxRepoFactory;
use crate::repo::RepoInstance;
use crate::table::TableConfig;
use futures::StreamExt;
use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::{BindingSlot, OpSlot};
use shamir_query_types::wire::WireFaultCode;

// A committed transactional child whose post-commit synced flush fails keeps
// its committed disposition and carries the flush error in the nested receipt.
#[tokio::test]
async fn transactional_child_sync_warning_is_in_nested_receipt() {
    let factory = BoxRepoFactory::in_memory();
    let repo = RepoInstance::from_factory("test".into(), factory, vec![TableConfig::new("users")])
        .await
        .unwrap();
    let resolver = TxTestResolver { repo: repo.clone() };
    let mut users_dict = super::support::empty_scope();
    super::support::intern_ids_repo(&repo, "users", &["name"], &mut users_dict).await;
    let name = users_dict.field("name").unwrap();

    let mut child = batch_req(
        10,
        true,
        vec![(
            0,
            entry_silent(BatchOp::Insert(insert_row_op(
                "users",
                &[(name, RowVal::Str("sync_warning".to_string()))],
            ))),
        )],
    );
    child.durability = Some(RequestDurability::Synced);
    let outer = batch_req(11, false, vec![(0, sub_batch_entry(child))]);

    // Keyed by a database name no other test uses, so no other test can hit it.
    TEST_FAIL_SYNCED_FLUSH_DB
        .set("child_flush_fault_db".to_owned())
        .unwrap();
    let response = execute_batch(
        &outer,
        &resolver,
        None,
        None,
        Actor::System,
        "child_flush_fault_db",
    )
    .await
    .unwrap();
    let child_result = result(&response, 0);
    assert!(child_result.receipt.is_none());
    let inner = sub_batch_map(child_result);
    let written = inner
        .get(&OpSlot(0))
        .expect("sub-batch value must carry its insert's result");
    let receipt = written
        .receipt
        .as_ref()
        .expect("committed child must carry a nested receipt");
    assert_eq!(
        receipt.status,
        TransactionStatus::Committed,
        "the flushed commit stays committed even when the synced flush fails"
    );
    assert!(
        receipt.commit_version.unwrap_or(0) > 0,
        "the committed nested receipt must carry its commit version"
    );
    // Design-conformant durability oracle: the failed synced flush carries
    // the registered `WalDurability` fault (same class as the receipts
    // batch_tests oracle).
    assert_eq!(
        receipt.error.as_ref().unwrap().code,
        WireFaultCode::WalDurability,
        "the synced-flush failure must carry the registered durability fault"
    );
}

// ============================================================================
// Test 1: sub_batch_runs_and_outer_reads_result
//
// Outer: a sub-batch inserts a row; an outer read sees it via $query.
// ============================================================================
#[tokio::test]
async fn sub_batch_runs_and_outer_reads_result() {
    let resolver = setup().await;
    let mut users_dict = super::support::empty_scope();
    super::support::intern_ids(&resolver.db, "users", &["name", "score"], &mut users_dict).await;
    let name = users_dict.field("name").unwrap();

    // Inner batch: insert one user.
    let inner = batch_req(
        10,
        false,
        vec![(
            0,
            entry(BatchOp::Insert(insert_row_op(
                "users",
                &[
                    (name, RowVal::Str("p3_alice".to_string())),
                    (users_dict.field("score").unwrap(), RowVal::Int(99)),
                ],
            ))),
        )],
    );

    // Outer batch: sub → runs the inner batch; read → reads users after it.
    let outer = batch_req(
        1,
        false,
        vec![
            (0, sub_batch_entry(inner)),
            (
                1,
                entry_after(
                    BatchOp::Read(read_where(
                        "users",
                        f_eq(name, FilterValue::String("p3_alice".to_string())),
                    )),
                    &[0],
                ),
            ),
        ],
    );

    let resp = execute_batch(&outer, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    // The outer read must see the row inserted by the inner batch.
    let read = result(&resp, 1);
    assert_eq!(
        read.records.len(),
        1,
        "outer read should see the row inserted by the sub-batch; got {:?}",
        read.records
    );
    assert_eq!(
        super::support::id_row_str(&read.records[0], name).as_deref(),
        Some("p3_alice"),
        "outer read must see the inner batch's numeric name cell",
    );

    // The sub-batch result should be present and have a `value` (the inner
    // results map serialised).
    assert!(
        result(&resp, 0).value.is_some(),
        "sub-batch result must carry a value field"
    );
}
// ============================================================================
// Test 2: sub_batch_bind_injects_param
//
// Outer: a read returns one user; the sub-batch binds the inner `$param 0`
// to `$query user[0].score`. The inner op uses `$param 0` in its WHERE.
// ============================================================================
#[tokio::test]
async fn sub_batch_bind_injects_param() {
    let resolver = setup().await;
    let mut users_dict = super::support::empty_scope();
    super::support::intern_ids(&resolver.db, "users", &["name", "score"], &mut users_dict).await;
    let name = users_dict.field("name").unwrap();
    let score = users_dict.field("score").unwrap();

    // Seed a user.
    let seed = batch_req(
        0,
        false,
        vec![(
            0,
            entry_silent(BatchOp::Insert(insert_row_op(
                "users",
                &[
                    (name, RowVal::Str("param_alice".to_string())),
                    (score, RowVal::Int(42)),
                ],
            ))),
        )],
    );
    execute_batch(&seed, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    // Inner batch: read users where score == $param 0.
    let inner_read = read_where("users", f_eq(score, param(0)));
    let inner = batch_req(20, false, vec![(0, entry(BatchOp::Read(inner_read)))]);

    // Outer batch:
    //   user → read user with name param_alice (returns score=42)
    //   sub  → inner batch with bind { 0: $query user[0].score }
    let mut bind = shamir_collections::new_map();
    bind.insert(
        BindingSlot(0),
        qref(0, vec![nav_index(0), nav_field(score)]),
    );
    let sub = shamir_query_types::batch::SubBatchOp { batch: inner, bind };

    let outer = batch_req(
        2,
        false,
        vec![
            (
                0,
                entry(BatchOp::Read(read_where(
                    "users",
                    f_eq(name, FilterValue::String("param_alice".to_string())),
                ))),
            ),
            (1, entry(BatchOp::Batch(sub))),
        ],
    );

    let resp = execute_batch(&outer, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    // The sub result's slot-0 child result must contain the user with score 42.
    let inner = sub_batch_map(result(&resp, 1));
    let match_result = inner
        .get(&OpSlot(0))
        .expect("sub-batch value must carry its read's result");
    assert_eq!(
        match_result.records.len(),
        1,
        "inner $param-filtered read should return exactly 1 record; got {:?}",
        match_result.records
    );
    assert_eq!(
        super::support::id_row_i64(&match_result.records[0], score),
        Some(42),
        "the returned record should have score=42"
    );
}
// ============================================================================
// Test 3: sub_batch_atomic
//
// A transactional sub-batch whose second op fails rolls back the first.
// ============================================================================
#[tokio::test]
async fn sub_batch_atomic() {
    let factory = BoxRepoFactory::in_memory();
    let repo = RepoInstance::from_factory("test".into(), factory, vec![TableConfig::new("users")])
        .await
        .unwrap();
    let resolver = TxTestResolver { repo: repo.clone() };
    let mut users_dict = super::support::empty_scope();
    super::support::intern_ids_repo(&repo, "users", &["name"], &mut users_dict).await;
    let name = users_dict.field("name").unwrap();

    // Inner batch: insert one row, then try to insert into a NON-EXISTENT
    // table so the second op fails and the tx rolls back.
    let mut bad_op = insert_row_op("users", &[(name, RowVal::Str("should_not_appear".into()))]);
    bad_op.insert_into = TableRef::new("nonexistent_table");
    let inner = batch_req(
        30,
        true, // atomic unit
        vec![
            (
                0,
                entry_silent(BatchOp::Insert(insert_row_op(
                    "users",
                    &[(name, RowVal::Str("atomic_test".to_string()))],
                ))),
            ),
            (1, entry_after(BatchOp::Insert(bad_op), &[0])),
        ],
    );

    let outer = batch_req(3, false, vec![(0, sub_batch_entry(inner))]);

    // The outer batch should have failed (bad op → table not found before
    // commit), with the sub-batch failure wrapped as a QueryError.
    let result = execute_batch(&outer, &resolver, None, None, Actor::System, "test").await;
    assert!(
        result.is_err(),
        "outer batch should propagate the sub-batch failure; got Ok"
    );

    // The table should be EMPTY — the good insert was rolled back.
    let tbl = repo.get_table("users").await.unwrap();
    let stream = tbl.list_stream(64);
    futures::pin_mut!(stream);
    let mut count = 0usize;
    while let Some(batch) = stream.next().await {
        count += batch.unwrap().len();
    }
    assert_eq!(
        count, 0,
        "the atomic sub-batch roll-back must leave the table empty; found {} rows",
        count
    );
}
// ============================================================================
// #661 — thread the outer tx into Batch (sub-batch) body recursion.
//
// `sub_batch_atomic` above covers a sub-batch that is ITSELF
// `transactional: true` — a fully independent nested transaction, which
// never touches this bug (its recursion path is `execute_batch_impl` ->
// `execute_transactional_impl`, opening its OWN tx; #661 only affects the
// case where the sub-batch body is NOT itself transactional but runs
// nested inside an ALREADY-OPEN outer transaction). This test exercises
// exactly that gap: a plain (non-transactional) `Batch(SubBatchOp)` whose
// body succeeds (a real write), running inside a TRANSACTIONAL outer batch,
// followed by a top-level sibling op that fails. Before #661's fix, the
// sub-batch's write would have routed through `execute_batch_impl`'s
// non-transactional path (an implicit, independently-committing single-op
// transaction) — entirely disconnected from the outer TxContext — so it
// would durably survive the outer tx's abort. After the fix, the write
// flows through the SAME outer `TxContext`, so the outer tx's RAII
// rollback-on-error genuinely undoes it.
// ============================================================================
#[tokio::test]
async fn sub_batch_partial_writes_roll_back_on_later_top_level_failure() {
    let factory = BoxRepoFactory::in_memory();
    let repo = RepoInstance::from_factory("test".into(), factory, vec![TableConfig::new("users")])
        .await
        .unwrap();
    let resolver = TxTestResolver { repo: repo.clone() };
    let mut users_dict = super::support::empty_scope();
    super::support::intern_ids_repo(&repo, "users", &["name", "guard"], &mut users_dict).await;
    let name = users_dict.field("name").unwrap();
    let guard = users_dict.field("guard").unwrap();

    // Inner (sub-batch) body: a single, non-transactional insert that
    // SUCCEEDS.
    let inner = batch_req(
        6611,
        false, // the body itself is NOT transactional
        vec![(
            0,
            entry_silent(BatchOp::Insert(insert_row_op(
                "users",
                &[(name, RowVal::Str("sub_batch_partial_test".to_string()))],
            ))),
        )],
    );

    // Top-level sibling op that fails, forced to run AFTER the sub-batch so
    // the sub-batch's write genuinely happens first.
    //
    // IMPORTANT: this must NOT be a static/plan-time failure (like a
    // nonexistent table) — `execute_in_open_tx`/`execute_batch`'s
    // `validate_tables` call validates EVERY table ref across the WHOLE
    // outer `request.queries` map BEFORE any op executes (including the
    // sub-batch's own body), so a nonexistent-table sibling would reject
    // the ENTIRE outer batch up front and the sub-batch's insert would
    // never run at all — that would not exercise the recursion this test
    // targets. Instead, use a genuine RUNTIME, data-dependent failure: an
    // Insert whose `guard` value is `$fn: math/mod(1, 0)`, which resolves
    // successfully past `validate_tables` (the `users` table is real) but
    // fails during marker resolution at execution time with `div_by_zero`
    // — same technique as the for_each tests'
    // `insert_order_body_with_div_guard`.
    let bad_op = insert_row_op(
        "users",
        &[
            (name, RowVal::Str("bad".to_string())),
            (
                guard,
                RowVal::Fn("math/mod".to_string(), vec![RowVal::Int(1), RowVal::Int(0)]),
            ),
        ],
    );

    let outer = batch_req(
        661,
        false,
        vec![
            (0, sub_batch_entry(inner)),
            (1, entry_after(BatchOp::Insert(bad_op), &[0])),
        ],
    );

    // Outer batch is NOT transactional itself here — we drive it via an
    // already-open tx using `execute_in_open_tx` (same pattern
    // `tx_in_tx_rejected` below uses), so the runner sees `tx: Some(...)`
    // for the sub-batch recursion, exactly like a genuinely transactional
    // outer batch would.
    let (mut tx, guard_tx) =
        crate::query::batch::open_interactive_tx(&repo.core, shamir_tx::IsolationLevel::Snapshot)
            .await
            .unwrap();

    let result = execute_in_open_tx(
        &outer,
        &resolver,
        None,
        None,
        &Actor::System,
        "test",
        &mut tx,
    )
    .await;

    let err =
        result.expect_err("the top-level 'bad' op's failure must propagate as an error; got Ok");
    assert_eq!(
        err.code(),
        Some("malformed_marker"),
        "the failure must genuinely originate from the 'bad' op's runtime \
         math/mod div_by_zero (not from an unrelated up-front validation \
         failure) — proving the sub-batch's insert ran to completion \
         first; got {:?}",
        err
    );

    // Roll back the interactive tx exactly like a real caller would on
    // error (dropping the guard/tx without committing).
    drop(tx);
    drop(guard_tx);

    // Decisive assertion (the one #661 broke): the table must be EMPTY —
    // the sub-batch's already-succeeded write must be genuinely rolled
    // back along with the rest of the outer tx, not durably committed
    // independently via its own implicit per-op transaction.
    let tbl = repo.get_table("users").await.unwrap();
    let stream = tbl.list_stream(64);
    futures::pin_mut!(stream);
    let mut count = 0usize;
    while let Some(batch) = stream.next().await {
        count += batch.unwrap().len();
    }
    assert_eq!(
        count, 0,
        "the sub-batch's write must be rolled back along with the rest of \
         the outer tx; found {} row(s) — this is the exact case #661 broke: \
         a non-transactional sub-batch body silently committing its writes \
         independently of an already-open outer transaction",
        count
    );
}
// ============================================================================
// Test 4: tx_in_tx_rejected
//
// A transactional sub-batch inside an already-open interactive tx →
// nested_tx_not_supported.
// ============================================================================
#[tokio::test]
async fn tx_in_tx_rejected() {
    let factory = BoxRepoFactory::in_memory();
    let repo = RepoInstance::from_factory("test".into(), factory, vec![TableConfig::new("users")])
        .await
        .unwrap();
    let resolver = TxTestResolver { repo: repo.clone() };
    let mut users_dict = super::support::empty_scope();
    super::support::intern_ids_repo(&repo, "users", &["name"], &mut users_dict).await;
    let name = users_dict.field("name").unwrap();

    // Open an interactive tx (simulates the outer transactional context).
    let (mut tx, guard) = open_interactive_tx(&repo.core, shamir_tx::IsolationLevel::Snapshot)
        .await
        .unwrap();

    // Inner batch: transactional.
    let inner = batch_req(
        40,
        true, // inner tx — should be rejected
        vec![(
            0,
            entry_silent(BatchOp::Insert(insert_row_op(
                "users",
                &[(name, RowVal::Str("tx_in_tx".to_string()))],
            ))),
        )],
    );

    let outer = batch_req(4, false, vec![(0, sub_batch_entry(inner))]);

    let result = execute_in_open_tx(
        &outer,
        &resolver,
        None,
        None,
        &Actor::System,
        "test",
        &mut tx,
    )
    .await;

    drop(tx);
    drop(guard);

    // The sub-batch guard fires: the runner has tx: Some(...) and
    // sub.batch.transactional == true → nested_tx_not_supported.
    let err = result.expect_err("transactional sub inside open tx must error");
    assert_eq!(
        err.code(),
        Some("nested_tx_not_supported"),
        "expected nested_tx_not_supported, got {:?}",
        err
    );
}
// ============================================================================
// Test 5: unbound_param_in_filter_is_silent_miss
//
// A `$param` used inside the inner filter with no binding → the param
// resolves to None, the filter matches nothing (0 records). Not an error.
// ============================================================================
#[tokio::test]
async fn unbound_param_in_filter_is_silent_miss() {
    let resolver = setup().await;
    let mut users_dict = super::support::empty_scope();
    super::support::intern_ids(&resolver.db, "users", &["score"], &mut users_dict).await;
    let score = users_dict.field("score").unwrap();

    // Seed a row to ensure the table is not empty (makes the test meaningful).
    let seed = batch_req(
        0,
        false,
        vec![(
            0,
            entry_silent(BatchOp::Insert(insert_row_op(
                "users",
                &[(score, RowVal::Int(7))],
            ))),
        )],
    );
    execute_batch(&seed, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    // Inner batch: read where score == $param 0 (not in bind). The param
    // resolves to None inside resolve_filter_value → comparison fails →
    // 0 records returned. No error.
    let inner_read = read_where("users", f_eq(score, param(0)));
    let inner = batch_req(50, false, vec![(0, entry(BatchOp::Read(inner_read)))]);

    // Sub-batch with EMPTY bind — so the param is not supplied.
    let outer = batch_req(5, false, vec![(0, sub_batch_entry(inner))]);

    let resp = execute_batch(&outer, &resolver, None, None, Actor::System, "test")
        .await
        .expect("unbound $param inside filter silently misses — not an error");

    // The inner read returns 0 records (the $param was unresolvable → no match).
    let inner = sub_batch_map(result(&resp, 0));
    let inner_records = inner
        .get(&OpSlot(0))
        .expect("sub-batch value must carry its read's result");
    assert_eq!(
        inner_records.records.len(),
        0,
        "unbound $param in filter must return 0 records (silent miss), got {:?}",
        inner_records.records
    );
}
