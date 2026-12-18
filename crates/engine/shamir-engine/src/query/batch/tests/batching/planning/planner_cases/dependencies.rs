//! Dependency-extraction planning cases: sequential/complex dependency
//! graphs, planner validation errors and filter-based references.

use shamir_query_builder::batch::Batch;
use shamir_query_builder::filter;
use shamir_query_builder::query::Query;
use shamir_query_builder::val::{qref_all, NavStepInput};

use super::scope;
use crate::query::batch::{BatchError, BatchLimits, BatchPlanner};
use shamir_query_types::read::OpSlot;

#[test]
fn test_plan_sequential_dependencies() {
    let mut b = Batch::new();
    b.id(1);
    let users = b
        .try_query("users", Query::from("users").with_scope(scope()))
        .unwrap();
    b.try_query(
        "orders",
        Query::from("orders")
            .with_scope(scope())
            .where_eq("user_id", users.all()),
    )
    .unwrap();
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 2);
    assert_eq!(plan.stages[0], vec![OpSlot(0)]);
    assert_eq!(plan.stages[1], vec![OpSlot(1)]);

    assert!(plan.dependencies[&OpSlot(0)].is_empty());
    assert!(plan.dependencies[&OpSlot(1)].contains(&OpSlot(0)));
}

#[test]
fn test_plan_complex_dependencies() {
    let mut b = Batch::new();
    b.id(1);
    let users = b
        .try_query("users", Query::from("users").with_scope(scope()))
        .unwrap();
    let products = b
        .try_query("products", Query::from("products").with_scope(scope()))
        .unwrap();
    let orders = b
        .try_query(
            "orders",
            Query::from("orders")
                .with_scope(scope())
                .where_eq("user_id", users.all())
                .where_eq("product_id", products.all()),
        )
        .unwrap();
    b.try_query(
        "stats",
        Query::from("stats")
            .with_scope(scope())
            .where_eq("order_count", orders.all()),
    )
    .unwrap();
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 3);

    assert_eq!(plan.stages[0], vec![OpSlot(0), OpSlot(1)]);
    assert_eq!(plan.stages[1], vec![OpSlot(2)]);
    assert_eq!(plan.stages[2], vec![OpSlot(3)]);

    assert!(plan.dependencies[&OpSlot(0)].is_empty());
    assert!(plan.dependencies[&OpSlot(1)].is_empty());
    assert!(plan.dependencies[&OpSlot(2)].contains(&OpSlot(0)));
    assert!(plan.dependencies[&OpSlot(2)].contains(&OpSlot(1)));
    assert!(plan.dependencies[&OpSlot(3)].contains(&OpSlot(2)));
}

#[test]
fn test_plan_unknown_alias() {
    let mut b = Batch::new();
    b.id(1);
    b.try_query(
        "orders",
        Query::from("orders")
            .with_scope(scope())
            .where_eq("user_id", qref_all(99)),
    )
    .unwrap();
    let request = b.build();
    let err = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap_err();
    assert!(matches!(
        err,
        BatchError::UnknownAlias { alias, .. } if alias == OpSlot(99)
    ));
}

#[test]
fn test_plan_too_many_queries() {
    let mut b = Batch::new();
    b.id(1);
    for i in 0..60 {
        b.try_query(format!("q{}", i), Query::from("table").with_scope(scope()))
            .unwrap();
    }
    let request = b.build();
    let err = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap_err();
    assert!(matches!(
        err,
        BatchError::TooManyQueries { count: 60, max: 50 }
    ));
}

#[test]
fn test_plan_circular_dependency() {
    let mut b = Batch::new();
    b.id(1);
    b.try_query(
        "a",
        Query::from("a")
            .with_scope(scope())
            .where_eq("x", qref_all(2)),
    )
    .unwrap();
    b.try_query(
        "b",
        Query::from("b")
            .with_scope(scope())
            .where_eq("x", qref_all(0)),
    )
    .unwrap();
    b.try_query(
        "c",
        Query::from("c")
            .with_scope(scope())
            .where_eq("x", qref_all(1)),
    )
    .unwrap();
    let request = b.build();
    let err = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap_err();
    assert!(matches!(err, BatchError::CircularDependency { .. }));
}

#[test]
fn test_plan_self_dependency() {
    let mut b = Batch::new();
    b.id(1);
    b.try_query(
        "self_ref",
        Query::from("t")
            .with_scope(scope())
            .where_eq("x", qref_all(0)),
    )
    .unwrap();
    let request = b.build();
    let err = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap_err();
    assert!(matches!(err, BatchError::CircularDependency { .. }));
}

#[test]
fn test_plan_dependency_depth() {
    let mut b = Batch::new();
    b.id(1);
    b.try_query("q0", Query::from("t").with_scope(scope()))
        .unwrap();
    for i in 1..15 {
        b.try_query(
            format!("q{}", i),
            Query::from("t")
                .with_scope(scope())
                .where_eq("x", qref_all((i - 1) as u64)),
        )
        .unwrap();
    }
    b.limits(BatchLimits {
        max_queries: 50,
        max_dependency_depth: 10,
        max_execution_time_secs: 30,
        max_result_size: 10_000_000,
        max_nesting_depth: 4,
        max_iterations: 1000,
        ..BatchLimits::default()
    });
    let request = b.build();
    let err = BatchPlanner::plan(&request.queries, &request.limits).unwrap_err();
    assert!(matches!(err, BatchError::TooDeep { depth: 14, max: 10 }));
}

#[test]
fn test_plan_mixed_in_filter() {
    let mut b = Batch::new();
    b.id(1);
    let users = b
        .try_query("users", Query::from("users").with_scope(scope()))
        .unwrap();
    b.try_query(
        "orders",
        Query::from("orders")
            .with_scope(scope())
            .where_in("user_id", [users.all(), 42.into()]),
    )
    .unwrap();
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 2);
    assert_eq!(plan.stages[0], vec![OpSlot(0)]);
    assert_eq!(plan.stages[1], vec![OpSlot(1)]);
}

#[test]
fn test_plan_or_filter() {
    let mut b = Batch::new();
    b.id(1);
    let users = b
        .try_query("users", Query::from("users").with_scope(scope()))
        .unwrap();
    let admins = b
        .try_query("admins", Query::from("admins").with_scope(scope()))
        .unwrap();
    b.try_query(
        "results",
        Query::from("results")
            .with_scope(scope())
            .where_eq("user_id", users.all())
            .or_where_eq("admin_id", admins.all()),
    )
    .unwrap();
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 2);
    assert_eq!(plan.stages[0], vec![OpSlot(0), OpSlot(1)]);
    assert_eq!(plan.stages[1], vec![OpSlot(2)]);
    assert!(plan.dependencies[&OpSlot(2)].contains(&OpSlot(0)));
    assert!(plan.dependencies[&OpSlot(2)].contains(&OpSlot(1)));
}

#[test]
fn test_plan_diamond_dependency() {
    let mut b = Batch::new();
    b.id(1);
    let a = b
        .try_query("a", Query::from("t").with_scope(scope()))
        .unwrap();
    let b_h = b
        .try_query(
            "b",
            Query::from("t").with_scope(scope()).where_eq("x", a.all()),
        )
        .unwrap();
    let c_h = b
        .try_query(
            "c",
            Query::from("t").with_scope(scope()).where_eq("x", a.all()),
        )
        .unwrap();
    b.try_query(
        "d",
        Query::from("t")
            .with_scope(scope())
            .where_eq("x", b_h.all())
            .where_eq("y", c_h.all()),
    )
    .unwrap();
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 3);
    assert_eq!(plan.stages[0], vec![OpSlot(0)]);
    assert_eq!(plan.stages[1].len(), 2);
    assert_eq!(plan.stages[2], vec![OpSlot(3)]);
}

#[test]
fn test_plan_with_query_path() {
    let mut b = Batch::new();
    b.id(1);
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
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 2);
    assert_eq!(plan.stages[0], vec![OpSlot(0)]);
    assert_eq!(plan.stages[1], vec![OpSlot(1)]);
}

#[test]
fn test_plan_not_filter() {
    let mut b = Batch::new();
    b.id(1);
    let active = b
        .try_query("active_users", Query::from("users").with_scope(scope()))
        .unwrap();
    b.try_query(
        "inactive_users",
        Query::from("users").with_scope(scope()).where_(filter::not(
            filter::eq(
                &*scope(),
                "id",
                active
                    .first()
                    .field(&*scope(), [NavStepInput::Key("id".into())])
                    .unwrap(),
            )
            .unwrap(),
        )),
    )
    .unwrap();
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 2);
    assert_eq!(plan.stages[0], vec![OpSlot(0)]);
    assert_eq!(plan.stages[1], vec![OpSlot(1)]);
}
