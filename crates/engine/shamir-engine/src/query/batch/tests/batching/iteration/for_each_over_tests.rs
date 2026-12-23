// ============================================================================
// `for_each` `over` resolution sources, resolve-once guarantees, non-tx
// stop-at-first semantics, pessimistic write gates, and `when` on the
// ForEach entry.
// ============================================================================

use shamir_query_builder::dict::FieldResolver;
use shamir_query_types::batch::{BatchOp, BatchRequest, QueryEntry};
use shamir_query_types::filter::{FilterValue, FnCall};
use shamir_types::access::Actor;

use super::support::{
    batch_req, entry, entry_after, entry_silent, f_eq, f_is_not_null, for_each_op,
    insert_order_body, insert_row_op, intern_ids, loop_iterations, nav_all, nav_field, order_ids,
    qref, read_all, read_where, result, setup, setup_with_scalars, RowVal,
};
use crate::query::batch::{execute_batch_unchecked as execute_batch, BatchError};

/// `over` as a `$query` projection: `users[all].score`. Seeds 3 users with
/// distinct scores, then for_each's over the column, inserting one order
/// tagged with each score.
#[tokio::test]
async fn for_each_over_query_column_ref() {
    let resolver = setup().await;
    let orders = order_ids(&resolver.db).await;
    let mut users_dict = super::support::empty_scope();
    intern_ids(&resolver.db, "users", &["score"], &mut users_dict).await;
    let score = users_dict.field("score").unwrap();

    let seed = batch_req(
        0,
        false,
        vec![
            (
                0,
                entry_silent(BatchOp::Insert(insert_row_op(
                    "users",
                    &[(score, RowVal::Int(1))],
                ))),
            ),
            (
                1,
                entry_silent(BatchOp::Insert(insert_row_op(
                    "users",
                    &[(score, RowVal::Int(2))],
                ))),
            ),
            (
                2,
                entry_silent(BatchOp::Insert(insert_row_op(
                    "users",
                    &[(score, RowVal::Int(3))],
                ))),
            ),
        ],
    );
    execute_batch(&seed, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    // over = $query users[all].score — slot 0 is the users read.
    let fe = for_each_op(
        qref(0, vec![nav_all(), nav_field(score)]),
        insert_order_body(&orders),
    );

    let req = batch_req(
        1,
        false,
        vec![
            (0, entry(BatchOp::Read(read_all("users")))),
            (1, entry_after(BatchOp::ForEach(fe), &[0])),
        ],
    );

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let iterations = loop_iterations(result(&resp, 1));
    assert_eq!(
        iterations.len(),
        3,
        "column-ref over users[all].score must run once per seeded user; got {:?}",
        iterations
    );

    let read_req = batch_req(
        2,
        false,
        vec![(0, entry(BatchOp::Read(read_all("orders"))))],
    );
    let read_resp = execute_batch(&read_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    let mut ids: Vec<i64> = result(&read_resp, 0)
        .records
        .iter()
        .map(|r| {
            super::support::id_row_i64(r, orders.user_id)
                .expect("stored order row must carry the numeric user_id cell")
        })
        .collect();
    ids.sort_unstable();
    assert_eq!(
        ids,
        vec![1, 2, 3],
        "each iteration must bind the correct user's score via the column-ref over; got {:?}",
        ids
    );
}

/// `over` as a `$fn` call resolving to a `List`: `slice([100,200,300,400], 0, 3)`.
#[tokio::test]
async fn for_each_over_fn_call_array() {
    let resolver = setup().await;
    let orders = order_ids(&resolver.db).await;

    // `$fn: slice([100, 200, 300, 400], 0, 3)` -> [100, 200, 300].
    let over = FilterValue::FnCall {
        call: FnCall::complex(
            "arrays/slice",
            vec![
                FilterValue::Array(vec![
                    FilterValue::Int(100),
                    FilterValue::Int(200),
                    FilterValue::Int(300),
                    FilterValue::Int(400),
                ]),
                FilterValue::Int(0),
                FilterValue::Int(3),
            ],
        ),
    };

    let fe = for_each_op(over, insert_order_body(&orders));
    let req = batch_req(1, false, vec![(0, entry(BatchOp::ForEach(fe)))]);

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let iterations = loop_iterations(result(&resp, 0));
    assert_eq!(
        iterations.len(),
        3,
        "$fn-call over (slice -> List) must run exactly 3 iterations; got {:?}",
        iterations
    );

    let read_req = batch_req(
        2,
        false,
        vec![(0, entry(BatchOp::Read(read_all("orders"))))],
    );
    let read_resp = execute_batch(&read_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    let mut ids: Vec<i64> = result(&read_resp, 0)
        .records
        .iter()
        .map(|r| {
            super::support::id_row_i64(r, orders.user_id)
                .expect("stored order row must carry the numeric user_id cell")
        })
        .collect();
    ids.sort_unstable();
    assert_eq!(
        ids,
        vec![100, 200, 300],
        "each iteration must bind the correct $fn-produced element; got {:?}",
        ids
    );
}

/// `over` (a `$fn` call) resolves EXACTLY ONCE, before the loop — never
/// re-resolved per iteration.
///
/// `$fn: "now"` reads the wall clock (impure, non-deterministic — see
/// `shamir_funclib::datetime::register`'s `now` entry, `deterministic: false`).
/// We build `over` as `slice([now(), now(), now()], 0, 3)`: the three
/// `now()` sub-calls are resolved as `$fn` args in a single top-to-bottom
/// walk of `resolve_filter_query` while `over` itself is resolved, BEFORE
/// the loop starts. Each loop iteration performs a real async DB insert. If
/// `over` were (bug) re-resolved once per iteration, the three captured
/// wall-clock reads would be spread across 3 real DB round-trips; because
/// they are all captured together in the SAME resolution pass, the spread
/// between the earliest and latest capture must be tiny.
#[tokio::test]
async fn for_each_over_resolves_exactly_once_before_loop() {
    let resolver = setup().await;
    let orders = order_ids(&resolver.db).await;

    let now_call = || FilterValue::FnCall {
        call: FnCall::simple("datetime/now"),
    };

    let over = FilterValue::FnCall {
        call: FnCall::complex(
            "arrays/slice",
            vec![
                FilterValue::Array(vec![now_call(), now_call(), now_call()]),
                FilterValue::Int(0),
                FilterValue::Int(3),
            ],
        ),
    };

    let before_loop_ms = wall_clock_ms();

    let fe = for_each_op(over, insert_order_body(&orders));
    let req = batch_req(1, false, vec![(0, entry(BatchOp::ForEach(fe)))]);

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let after_loop_ms = wall_clock_ms();

    let iterations = loop_iterations(result(&resp, 0));
    assert_eq!(
        iterations.len(),
        3,
        "over must resolve to exactly 3 elements (fixed array length), \
         regardless of how many DB round-trips the loop body performs"
    );

    // Read back the 3 timestamps the loop body captured via $param 0.
    let read_req = batch_req(
        2,
        false,
        vec![(0, entry(BatchOp::Read(read_all("orders"))))],
    );
    let read_resp = execute_batch(&read_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    let mut ts: Vec<i64> = result(&read_resp, 0)
        .records
        .iter()
        .map(|r| {
            super::support::id_row_i64(r, orders.user_id)
                .expect("stored order row must carry the numeric user_id cell")
        })
        .collect();
    ts.sort_unstable();

    assert_eq!(
        ts.len(),
        3,
        "must have captured 3 timestamps, one per iteration"
    );

    // All 3 captured timestamps must fall within [before_loop_ms, after_loop_ms]
    // -- i.e. they were captured during THIS execution, not stale/default.
    for &t in &ts {
        assert!(
            t >= before_loop_ms && t <= after_loop_ms,
            "captured timestamp {} must fall within the test's wall-clock window [{}, {}]",
            t,
            before_loop_ms,
            after_loop_ms
        );
    }

    // Decisive assertion: the three now() calls are siblings inside the SAME
    // array literal, evaluated in the SAME resolve_filter_query pass. If
    // `over` were instead re-resolved once per loop iteration (the bug this
    // test guards against), the 2nd and 3rd captured timestamps would be
    // read AFTER the 1st iteration's real async insert executed, spreading
    // the 3 captures across 3 real DB round-trips. Because they are all
    // resolved together up front, the spread between min and max must be tiny.
    let spread = ts.last().unwrap() - ts.first().unwrap();
    assert!(
        spread <= 5,
        "the 3 now() calls inside `over` must all be captured in the SAME \
         resolution pass (tight timestamp spread), not once per loop \
         iteration (which would spread them across 3 real DB round-trips); \
         got spread={} ms, timestamps={:?}",
        spread,
        ts
    );
}

/// Wall-clock epoch millis (no new crate dep -- mirrors
/// `shamir_funclib::datetime::now`'s definition without depending on it).
fn wall_clock_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64
}

// ============================================================================
// Epic04/D (#655) gap 2 -- non-transactional stop-at-first semantics
// (ADR Decision 4: autocommit batch is stop-at-first, NOT collect-errors).
// ============================================================================

/// A `ForEach` inside a NON-transactional (autocommit) outer batch: once
/// iteration `i` fails, iteration `i+1..K` never runs, but the writes from
/// iterations `0..i-1` are NOT rolled back (there is no transaction to roll
/// back). Mirrors `for_each_iteration_error_aborts_whole_tx_batch` but with
/// `transactional: false` on the outer batch and asserts the opposite
/// durability outcome for the already-applied prefix.
///
/// Failure at iteration 1 is made data-dependent (not table-existence
/// based, so it fires mid-loop rather than on iteration 0): a unique index
/// on `orders.user_id` plus `over: [1, 1, 2]` -- iteration 0 inserts
/// user_id=1 (ok), iteration 1 duplicates user_id=1 (DuplicateKey error),
/// iteration 2 (user_id=2) never runs.
#[tokio::test]
async fn for_each_iteration_error_stops_at_first_in_non_tx_batch() {
    let resolver = setup().await;
    let orders = order_ids(&resolver.db).await;
    resolver
        .db
        .create_unique_index("default", "orders", "orders_user_id_uq", &["user_id"])
        .await
        .expect("unique index creation must succeed");

    let fe = for_each_op(
        FilterValue::Array(vec![
            FilterValue::Int(1),
            FilterValue::Int(1), // duplicates iteration 0 -> fails here
            FilterValue::Int(2), // must never run
        ]),
        insert_order_body(&orders),
    );
    let req = batch_req(1, false, vec![(0, entry(BatchOp::ForEach(fe)))]);

    let err = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .expect_err("iteration 1's duplicate user_id must fail the batch");
    assert!(
        matches!(err, BatchError::QueryError { .. }),
        "expected a QueryError surfacing the duplicate-key failure at the \
         failing iteration, got {:?}",
        err
    );

    // The iteration-0 write MUST be visible: no transaction to roll it
    // back in the non-tx (autocommit) case.
    let read_req = batch_req(
        2,
        false,
        vec![(0, entry(BatchOp::Read(read_all("orders"))))],
    );
    let read_resp = execute_batch(&read_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    let ids: Vec<i64> = result(&read_resp, 0)
        .records
        .iter()
        .map(|r| {
            super::support::id_row_i64(r, orders.user_id)
                .expect("stored order row must carry the numeric user_id cell")
        })
        .collect();
    assert_eq!(
        ids,
        vec![1],
        "iteration 0's write must survive (no tx to roll back) and \
         iteration 2 (user_id=2) must never have run (stop-at-first), got {:?}",
        ids
    );
}

// ============================================================================
// Epic04/D (#655) gap 3 -- pessimistic authorization: a ForEach whose body
// is a write must be classified/rejected as a write EVEN when `over`
// resolves to zero iterations at runtime (ADR Decision 5).
// ============================================================================
//
// The real production gate this mirrors is `shamir-server`'s read-only-
// replica check (`db_handler/handler.rs`: `if entry.op.is_write() { reject
// }`), which iterates the OUTER batch's top-level `QueryEntry`s and rejects
// any whose `is_write()` is true -- entirely independent of what actually
// runs at execution time. That gate lives outside this crate's scope, but
// its authorization DECISION is exactly `BatchOp::is_write()`
// (`shamir-query-types`), so this test simulates the identical gate loop
// directly against a `ForEach` entry to pin the "rejected even with zero
// runtime iterations" guarantee at the engine layer, one level above the
// pure op-level unit test in `shamir-query-types`'s `for_each_op_tests.rs`.

/// Simulates a write-rejecting authorization gate (the same shape as
/// `shamir-server`'s read-only-replica check): rejects the batch if ANY
/// top-level entry's `op.is_write()` is true.
fn simulate_write_rejecting_gate(
    queries: &shamir_collections::TMap<shamir_query_types::read::OpSlot, QueryEntry>,
) -> Result<(), String> {
    for (slot, entry) in queries {
        if entry.op.is_write() {
            return Err(format!("op slot {} is a write; rejected", slot.0));
        }
    }
    Ok(())
}

#[tokio::test]
async fn for_each_write_body_rejected_by_pessimistic_gate_even_with_zero_iterations() {
    let resolver = setup().await;
    let orders = order_ids(&resolver.db).await;

    // `over` is a literal empty array: ZERO iterations will actually run if
    // this were allowed to execute. The gate must still reject it, because
    // is_write() classifies over the FULL static body, not the runtime
    // iteration count -- this is the plan-time-conservative model ADR
    // Decision 5 mandates, mirroring Epic03's `when` precedent.
    let fe = for_each_op(FilterValue::Array(vec![]), insert_order_body(&orders));
    let req = batch_req(1, false, vec![(0, entry(BatchOp::ForEach(fe)))]);

    let gate = simulate_write_rejecting_gate(&req.queries);
    assert!(
        gate.is_err(),
        "a ForEach with a write body must be rejected by a write-gate even \
         when `over` resolves to zero iterations at runtime"
    );

    // Sanity: confirm this is genuinely a zero-iteration case by actually
    // running it (unguarded) and observing 0 iterations -- otherwise this
    // test would not be exercising the "zero iterations, still rejected"
    // edge case the ADR calls out.
    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    let list = loop_iterations(result(&resp, 0));
    assert_eq!(
        list.len(),
        0,
        "sanity check: `over: []` really does produce zero iterations"
    );
}

#[tokio::test]
async fn for_each_read_only_body_passes_pessimistic_gate() {
    // Contrast case: a ForEach whose body is pure reads must NOT be
    // rejected by the same write-gate.
    let read_body: BatchRequest = batch_req(
        100,
        false,
        vec![(0, entry(BatchOp::Read(read_all("orders"))))],
    );
    let fe = for_each_op(FilterValue::Array(vec![]), read_body);
    let req = batch_req(1, false, vec![(0, entry(BatchOp::ForEach(fe)))]);

    let gate = simulate_write_rejecting_gate(&req.queries);
    assert!(
        gate.is_ok(),
        "a ForEach with a pure-read body must pass a write-gate, got {:?}",
        gate
    );
}

// ============================================================================
// Epic04/D (#655) gap 4 -- `when` (Epic03) on the ForEach entry itself.
// ============================================================================
//
// A `ForEach` entry is a normal `QueryEntry`, so `when: Option<Filter>`
// applies to it exactly like any other op (Epic03/B, #645). When the
// ForEach's own `when` evaluates false, the ENTIRE loop is skipped --
// `skipped: true`, zero iterations -- via the `when`-skip codepath
// (`resolve_skip`, evaluated BEFORE `over` is ever resolved), which is a
// distinct codepath from "ran 0 iterations because `over` happened to be
// an empty array" (that path still executes the ForEach node itself and
// returns `skipped: false` with an empty iteration list).

/// `when: false` on a ForEach entry: the whole loop is skipped -- no
/// iterations run (not even iteration 0), the result is `skipped: true`
/// with no `value` -- distinguishable from "0 real iterations" which
/// still produces `skipped: false` with an empty iteration list (see
/// `for_each_zero_iterations` in `for_each_core_tests.rs`).
#[tokio::test]
async fn for_each_when_false_skips_entire_loop_not_zero_iterations() {
    let resolver = setup().await;
    let orders = order_ids(&resolver.db).await;
    let mut marker_dict = super::support::empty_scope();
    intern_ids(&resolver.db, "orders", &["anything"], &mut marker_dict).await;
    let anything = marker_dict.field("anything").unwrap();

    let fe = for_each_op(
        // A non-empty `over` -- if `when` did NOT gate this correctly and
        // the loop ran, iterations would actually execute and insert rows.
        FilterValue::Array(vec![
            FilterValue::Int(1),
            FilterValue::Int(2),
            FilterValue::Int(3),
        ]),
        insert_order_body(&orders),
    );
    let mut req = batch_req(1, false, vec![(0, entry(BatchOp::ForEach(fe)))]);
    // `IsNotNull` on a field that never exists on the empty synthetic
    // record used for `when` evaluation is always false (same pattern as
    // `when_false_skips_op` in `when_skip_tests.rs`).
    req.queries
        .get_mut(&shamir_query_types::read::OpSlot(0))
        .unwrap()
        .when = Some(f_is_not_null(anything));

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let for_each_result = result(&resp, 0);
    assert!(
        for_each_result.skipped,
        "ForEach's own `when` evaluating false must skip the ENTIRE loop \
         (skipped: true), not merely produce zero iterations"
    );
    assert!(
        for_each_result.value.is_none(),
        "a genuinely skipped ForEach must carry no `value` at all -- \
         distinct from a 0-element iteration list, which a real (unskipped) \
         0-iteration run would produce"
    );

    // Decisive: no iterations ran -- no orders were inserted, which proves
    // the body never executed, which only a genuine skip achieves.
    let read_req = batch_req(
        2,
        false,
        vec![(0, entry(BatchOp::Read(read_all("orders"))))],
    );
    let read_resp = execute_batch(&read_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    assert_eq!(
        result(&read_resp, 0).records.len(),
        0,
        "a skipped ForEach must never have run its body at all -- 0 orders \
         must exist, even though `over` had 3 elements"
    );
}

/// Contrast case: `when: true` on a ForEach entry executes the loop
/// normally -- `skipped: false`, real iterations run.
#[tokio::test]
async fn for_each_when_true_runs_loop_normally() {
    let resolver = setup().await;
    let orders = order_ids(&resolver.db).await;
    let mut marker_dict = super::support::empty_scope();
    intern_ids(&resolver.db, "orders", &["anything"], &mut marker_dict).await;
    let anything = marker_dict.field("anything").unwrap();

    let fe = for_each_op(
        FilterValue::Array(vec![FilterValue::Int(1), FilterValue::Int(2)]),
        insert_order_body(&orders),
    );
    let mut req = batch_req(1, false, vec![(0, entry(BatchOp::ForEach(fe)))]);
    // `IsNull` on a field that can never be present on the empty synthetic
    // record is always true.
    req.queries
        .get_mut(&shamir_query_types::read::OpSlot(0))
        .unwrap()
        .when = Some(super::support::f_is_null(anything));

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let for_each_result = result(&resp, 0);
    assert!(
        !for_each_result.skipped,
        "ForEach's own `when` evaluating true must execute the loop normally"
    );
    let list = loop_iterations(for_each_result);
    assert_eq!(list.len(), 2, "both iterations must have run");
}

// ============================================================================
// Fix 2 (Finding 8) — user-registered scalar in `for_each`'s `over`.
// ============================================================================

/// `for_each`'s `over` expression uses a user-registered scalar
/// (`$fn: make_singleton_list(7)`). With the scalar resolver threaded into
/// the over-resolution `FilterContext` (via
/// `.with_scalars(self.resolver.scalar_resolver())` in `query_runner.rs`),
/// `make_singleton_list(7)` resolves to a single-element list, the loop
/// iterates once with the bound value 7, and the body inserts an order
/// with `user_id = 7`.
///
/// **Pre-fix behavior** (builtins-only `ScalarResolver`):
/// `make_singleton_list` is an unknown function → `resolve_filter_query`
/// returns `None` → the `over` resolution arm returns
/// `Err(BatchError::QueryError { "'over' did not resolve to a list" })`.
#[tokio::test]
async fn for_each_over_user_scalar_resolves_correctly() {
    let resolver = setup_with_scalars().await;
    let orders = order_ids(&resolver.db).await;

    // `over` = $fn make_singleton_list(7) → [7] → exactly 1 iteration.
    let fe = for_each_op(
        FilterValue::FnCall {
            call: FnCall::complex("make_singleton_list", vec![FilterValue::Int(7)]),
        },
        insert_order_body(&orders),
    );
    let req = batch_req(1, false, vec![(0, entry(BatchOp::ForEach(fe)))]);

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let list = loop_iterations(result(&resp, 0));
    assert_eq!(
        list.len(),
        1,
        "make_singleton_list(7) → [7] → exactly 1 iteration"
    );

    // Verify the order was actually inserted with user_id == 7 (bind_row
    // resolved from the scalar-produced list element).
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
        "the bound value (7) must have been passed into the body as $param 0"
    );
}

/// A column of whole rows: before the producer's dictionary named their keys,
/// every row was dropped and the loop ran zero times.
#[tokio::test]
async fn for_each_over_whole_rows_runs_once_per_row() {
    let resolver = setup().await;
    let mut users_dict = super::support::empty_scope();
    intern_ids(&resolver.db, "users", &["score"], &mut users_dict).await;
    let score = users_dict.field("score").unwrap();

    let seed = batch_req(
        0,
        false,
        vec![
            (
                0,
                entry_silent(BatchOp::Insert(insert_row_op(
                    "users",
                    &[(score, RowVal::Int(1))],
                ))),
            ),
            (
                1,
                entry_silent(BatchOp::Insert(insert_row_op(
                    "users",
                    &[(score, RowVal::Int(2))],
                ))),
            ),
        ],
    );
    execute_batch(&seed, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    let body = batch_req(
        100,
        false,
        vec![(0, entry(BatchOp::Read(read_all("users"))))],
    );
    let outer = batch_req(
        1,
        false,
        vec![
            (0, entry(BatchOp::Read(read_all("users")))),
            (
                1,
                entry_after(
                    BatchOp::ForEach(for_each_op(qref(0, vec![nav_all()]), body)),
                    &[0],
                ),
            ),
        ],
    );

    let resp = execute_batch(&outer, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    assert_eq!(loop_iterations(result(&resp, 1)).len(), 2);
}
