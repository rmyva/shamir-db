//! A `Call` parameter reaches the function with the value the same expression
//! gets in a sub-batch `bind`; one that cannot be resolved fails the call
//! before the function runs. Data that is not there is `null`.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use shamir_db::engine::repo::repo_types::BoxRepoFactory;
use shamir_db::engine::repo::RepoConfig;
use shamir_db::query::batch::{BatchError, BatchResponse};
use shamir_db::ShamirDb;
use shamir_engine::function::{FnBatch, FnCtx, FunctionError, Params, ShamirFunction};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::filter::value_eq;
use shamir_query_builder::val::{cond, expr, func, lit, param};
use shamir_query_types::filter::{FilterExprOp, FilterValue};
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::{BindingSlot, OpSlot, QueryResult};
use shamir_query_types::write::DVal;
use shamir_types::access::Actor;
use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;

/// Returns the positional parameters it received and counts its runs.
struct Echo(Arc<AtomicUsize>);

#[async_trait]
impl ShamirFunction for Echo {
    async fn call(
        &self,
        _ctx: &FnCtx,
        _batch: &FnBatch,
        params: &Params,
    ) -> Result<QueryValue, FunctionError> {
        self.0.fetch_add(1, Ordering::Relaxed);
        params.get("args").cloned()
    }
}

async fn setup_echo() -> (ShamirDb, Arc<AtomicUsize>) {
    let shamir = ShamirDb::init_memory().await.expect("in-memory database");
    shamir.create_db("testdb").await.expect("create_db");
    shamir
        .add_repo(
            "testdb",
            RepoConfig::new("main", BoxRepoFactory::in_memory()),
        )
        .await
        .expect("add main repo");
    let empty_wasm = wat::parse_str(
        r#"
        (module
            (memory (export "memory") 1)
            (func (export "shamir_alloc") (param i32) (result i32) i32.const 0)
            (func (export "shamir_call") (param i32 i32) (result i64) i64.const 0))
        "#,
    )
    .expect("wat");
    shamir
        .create_function_from_wasm_as("echo", &empty_wasm, false, Actor::System)
        .await
        .expect("catalogue echo");
    let runs = Arc::new(AtomicUsize::new(0));
    shamir
        .functions()
        .replace("echo", Arc::new(Echo(runs.clone())));
    (shamir, runs)
}

async fn run(shamir: &ShamirDb, batch: Batch) -> Result<BatchResponse, BatchError> {
    shamir
        .execute("testdb", &batch.try_build().expect("batch request"))
        .await
}

fn echoed(result: &QueryResult) -> &DVal {
    match &result.value {
        Some(QueryResultValue::Call(value)) => value,
        other => panic!("expected a call value, got {other:?}"),
    }
}

/// Every expression kind over the scope's `$param` 0.
fn expressions() -> Vec<FilterValue> {
    vec![
        param(0),
        func("strings/lower", [lit("AB")]),
        expr(FilterExprOp::Add, [param(0), lit(1_i64)]),
        cond(value_eq(param(0), lit(7_i64)), lit("yes"), lit("no")),
        FilterValue::Array(vec![param(0)]),
    ]
}

fn expected(seven: i64, matched: &str) -> DVal {
    DVal::Array(vec![
        DVal::Int(seven),
        DVal::String("ab".to_string()),
        DVal::Int(seven + 1),
        DVal::String(matched.to_string()),
        DVal::Array(vec![DVal::Int(seven)]),
    ])
}

#[tokio::test]
async fn call_parameters_in_a_sub_batch_get_bind_values() {
    let (shamir, _) = setup_echo().await;
    let mut inner = Batch::new();
    inner.call("echo", "echo", expressions());
    let mut bind = new_map();
    bind.insert(BindingSlot(0), lit(7_i64));
    let mut batch = Batch::new();
    batch.id(1);
    batch.sub_batch("sub", inner.build(), bind);

    let response = run(&shamir, batch).await.expect("sub-batch call");
    let Some(QueryResultValue::SubBatch(children)) = &response.results[&OpSlot(0)].value else {
        panic!("expected a sub-batch value");
    };
    assert_eq!(echoed(&children[&OpSlot(0)]), &expected(7, "yes"));
}

#[tokio::test]
async fn call_parameters_in_a_loop_get_the_current_element() {
    let (shamir, _) = setup_echo().await;
    let mut inner = Batch::new();
    inner.call("echo", "echo", expressions());
    let mut batch = Batch::new();
    batch.id(1);
    batch.for_each("loop", vec![lit(7_i64), lit(8_i64)], 0, inner.build());

    let response = run(&shamir, batch).await.expect("loop call");
    let Some(QueryResultValue::Loop(iterations)) = &response.results[&OpSlot(0)].value else {
        panic!("expected a loop value");
    };
    assert_eq!(iterations.len(), 2);
    assert_eq!(echoed(&iterations[0][&OpSlot(0)]), &expected(7, "yes"));
    assert_eq!(echoed(&iterations[1][&OpSlot(0)]), &expected(8, "no"));
}

#[tokio::test]
async fn an_unbound_param_fails_the_call_before_the_function_runs() {
    let (shamir, runs) = setup_echo().await;
    let mut batch = Batch::new();
    batch.id(1);
    batch.call("echo", "echo", [param(5)]);

    let error = run(&shamir, batch).await.expect_err("unbound param");
    assert_eq!(error.code(), Some("unbound_param"), "{error}");
    assert_eq!(runs.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn a_query_ref_to_a_missing_row_is_null() {
    let (shamir, runs) = setup_echo().await;
    let mut batch = Batch::new();
    batch.id(1);
    let first = batch.call("first", "echo", [lit(1_i64)]);
    batch.call("second", "echo", [first.row(9).get()]);

    let response = run(&shamir, batch).await.expect("both calls");
    assert_eq!(
        echoed(&response.results[&OpSlot(1)]),
        &DVal::Array(vec![DVal::Null])
    );
    assert_eq!(runs.load(Ordering::Relaxed), 2);
}
