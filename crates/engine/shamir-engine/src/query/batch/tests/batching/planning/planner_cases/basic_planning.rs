//! Basic planning cases: empty/single/parallel batches, custom limits,
//! return flags and transactional batches.

use shamir_query_builder::batch::Batch;
use shamir_query_builder::query::Query;
use shamir_query_builder::val::NavStepInput;

use super::scope;
use crate::query::batch::{BatchError, BatchLimits, BatchPlanner};
use shamir_query_types::read::OpSlot;

#[test]
fn test_plan_empty() {
    let mut b = Batch::new();
    b.id(1);
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 0);
    assert_eq!(plan.aliases.len(), 0);
}

#[test]
fn test_plan_single_query() {
    let mut b = Batch::new();
    b.id(1);
    b.try_query("users", Query::from("users").with_scope(scope()))
        .unwrap();
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 1);
    assert_eq!(plan.stages[0], vec![OpSlot(0)]);
    assert_eq!(plan.aliases, vec![OpSlot(0)]);
}

#[test]
fn test_plan_parallel_queries() {
    let mut b = Batch::new();
    b.id(1);
    b.try_query("users", Query::from("users").with_scope(scope()))
        .unwrap();
    b.try_query("products", Query::from("products").with_scope(scope()))
        .unwrap();
    b.try_query("orders", Query::from("orders").with_scope(scope()))
        .unwrap();
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 1);
    assert_eq!(plan.stages[0].len(), 3);

    assert!(plan.dependencies[&OpSlot(0)].is_empty());
    assert!(plan.dependencies[&OpSlot(1)].is_empty());
    assert!(plan.dependencies[&OpSlot(2)].is_empty());
}

#[test]
fn test_plan_custom_limits() {
    let mut b = Batch::new();
    b.id(1);
    b.try_query("a", Query::from("t").with_scope(scope()))
        .unwrap();
    b.try_query("b", Query::from("t").with_scope(scope()))
        .unwrap();
    b.try_query("c", Query::from("t").with_scope(scope()))
        .unwrap();
    b.try_query("d", Query::from("t").with_scope(scope()))
        .unwrap();
    b.limits(BatchLimits {
        max_queries: 3,
        max_dependency_depth: 10,
        max_execution_time_secs: 30,
        max_result_size: 10_000_000,
        max_nesting_depth: 4,
        max_iterations: 1000,
        ..BatchLimits::default()
    });
    let request = b.build();
    let err = BatchPlanner::plan(&request.queries, &request.limits).unwrap_err();
    assert!(matches!(
        err,
        BatchError::TooManyQueries { count: 4, max: 3 }
    ));
}

#[test]
fn test_plan_return_flags() {
    let mut b = Batch::new();
    b.id(1);
    b.try_query("users", Query::from("users").with_scope(scope()))
        .unwrap();
    b.try_query_silent("internal", Query::from("internal").with_scope(scope()))
        .unwrap();
    b.return_only(["users"]);
    let request = b.build();
    assert_eq!(request.queries.len(), 2);
    assert!(request.queries.get(&OpSlot(0)).unwrap().return_result);
    assert!(!request.queries.get(&OpSlot(1)).unwrap().return_result);
    assert!(!request.return_all);
    assert_eq!(request.return_only, Some(vec![OpSlot(0)]));
}

#[test]
fn test_plan_transactional_batch() {
    // NOTE: the original test used inline "$query": "users[0].id" syntax
    // (a single string with path embedded). The builder produces the split
    // form {"$query": "@users", "path": "[0].id"} which is semantically
    // identical for the planner. Using the same approach here.
    let mut b = Batch::new();
    b.id(1);
    b.name("user_order_transaction");
    b.transactional();
    let users = b
        .try_query("users", Query::from("users").with_scope(scope()))
        .unwrap();
    b.try_query(
        "orders",
        Query::from("orders").with_scope(scope()).where_eq(
            "user_id",
            users
                .first()
                .field(&*scope(), [NavStepInput::Key("id".into())])
                .unwrap(),
        ),
    )
    .unwrap();
    let request = b.build();
    assert!(request.transactional);
    assert_eq!(request.name, Some("user_order_transaction".to_string()));
}
