//! Write-operation planning cases: insert/update/upsert/delete ops, value
//! references and mixed read/write batches.

use shamir_query_builder::batch::Batch;
use shamir_query_builder::query::Query;
use shamir_query_builder::val::NavStepInput;
use shamir_query_builder::write::doc;
use shamir_query_builder::{filter, write};

use super::scope;
use crate::query::batch::{BatchLimits, BatchPlanner};
use shamir_query_types::batch::EdgeKind;
use shamir_query_types::read::OpSlot;

#[test]
fn test_plan_insert_operation() {
    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "insert_user",
        write::insert("users").row(
            doc()
                .set("name", "Alice")
                .unwrap()
                .set("email", "alice@example.com")
                .unwrap(),
        ),
        &*scope(),
    )
    .unwrap();
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 1);
    assert_eq!(plan.stages[0], vec![OpSlot(0)]);
    assert!(plan.dependencies[&OpSlot(0)].is_empty());
}

#[test]
fn test_plan_update_operation() {
    let mut b = Batch::new();
    b.id(1);
    let users = b
        .try_query("users", Query::from("users").with_scope(scope()))
        .unwrap();
    b.try_update(
        "update_orders",
        write::update("orders")
            .scoped(scope())
            .where_(
                filter::eq(
                    &*scope(),
                    "user_id",
                    users
                        .first()
                        .field(&*scope(), [NavStepInput::Key("id".into())])
                        .unwrap(),
                )
                .unwrap(),
            )
            .set(doc().set("status", "processed").unwrap()),
    )
    .unwrap();
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 2);
    assert_eq!(plan.stages[0], vec![OpSlot(0)]);
    assert_eq!(plan.stages[1], vec![OpSlot(1)]);
    assert!(plan.dependencies[&OpSlot(1)].contains(&OpSlot(0)));
}

#[test]
fn test_plan_set_operation() {
    let mut b = Batch::new();
    b.id(1);
    let users = b
        .try_query("users", Query::from("users").with_scope(scope()))
        .unwrap();
    b.try_upsert(
        "set_user",
        write::upsert("users")
            .scoped(scope())
            .key(
                doc()
                    .set(
                        "id",
                        users
                            .first()
                            .field(&*scope(), [NavStepInput::Key("id".into())])
                            .unwrap(),
                    )
                    .unwrap(),
            )
            .value(doc().set("status", "updated").unwrap()),
    )
    .unwrap();
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 2);
    assert_eq!(plan.stages[0], vec![OpSlot(0)]);
    assert_eq!(plan.stages[1], vec![OpSlot(1)]);
    assert!(plan.dependencies[&OpSlot(1)].contains(&OpSlot(0)));
}

#[test]
fn test_plan_delete_operation() {
    let mut b = Batch::new();
    b.id(1);
    let inactive = b
        .try_query(
            "inactive_users",
            Query::from("users")
                .with_scope(scope())
                .where_eq("status", "inactive"),
        )
        .unwrap();
    b.try_delete(
        "delete_orders",
        write::delete("orders").where_(
            filter::in_(
                &*scope(),
                "user_id",
                [inactive
                    .column(&*scope(), [NavStepInput::Key("id".into())])
                    .unwrap()],
            )
            .unwrap(),
        ),
    )
    .unwrap();
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 2);
    assert_eq!(plan.stages[0], vec![OpSlot(0)]);
    assert_eq!(plan.stages[1], vec![OpSlot(1)]);
    assert!(plan.dependencies[&OpSlot(1)].contains(&OpSlot(0)));
}

#[test]
fn test_plan_set_with_value_reference() {
    let mut b = Batch::new();
    b.id(1);
    let source = b
        .try_query("source", Query::from("source_table").with_scope(scope()))
        .unwrap();
    b.try_upsert(
        "set_target",
        write::upsert("target_table")
            .scoped(scope())
            .key(doc().set("id", 1).unwrap())
            .value(
                doc()
                    .set(
                        "name",
                        source
                            .first()
                            .field(&*scope(), [NavStepInput::Key("name".into())])
                            .unwrap(),
                    )
                    .unwrap()
                    .set("status", "copied")
                    .unwrap(),
            ),
    )
    .unwrap();
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 2);
    assert!(plan.dependencies[&OpSlot(1)].contains(&OpSlot(0)));
}

#[test]
fn test_plan_insert_with_value_reference() {
    let mut b = Batch::new();
    b.id(1);
    let user = b
        .try_query(
            "user",
            Query::from("users").with_scope(scope()).where_eq("id", 1),
        )
        .unwrap();
    b.try_insert(
        "insert_order",
        write::insert("orders").row(
            doc()
                .set(
                    "user_id",
                    user.first()
                        .field(&*scope(), [NavStepInput::Key("id".into())])
                        .unwrap(),
                )
                .unwrap()
                .set("product", "Widget")
                .unwrap(),
        ),
        &*scope(),
    )
    .unwrap();
    let request = b.build();
    // FK1 data-flow rule: an executable INSERT whose value references a
    // prior op's output (`$query user[0].id`) MUST depend on that op — the
    // producer runs in an earlier stage and the consumer carries the edge.
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 2);
    assert_eq!(plan.stages[0], vec![OpSlot(0)]);
    assert_eq!(plan.stages[1], vec![OpSlot(1)]);
    assert!(plan.dependencies[&OpSlot(1)].contains(&OpSlot(0)));
    assert_eq!(
        plan.edge_provenance
            .get(&OpSlot(1))
            .and_then(|p| p.get(&OpSlot(0))),
        Some(&EdgeKind::DataFlow),
    );
}

#[test]
fn test_plan_mixed_read_and_write() {
    let mut b = Batch::new();
    b.id(1);
    b.try_query("users", Query::from("users").with_scope(scope()))
        .unwrap();
    b.try_query("products", Query::from("products").with_scope(scope()))
        .unwrap();
    b.try_insert(
        "insert_order",
        write::insert("orders").row(
            doc()
                .set("user_id", 1)
                .unwrap()
                .set("product_id", 1)
                .unwrap(),
        ),
        &*scope(),
    )
    .unwrap();
    b.try_update(
        "update_inventory",
        write::update("inventory")
            .scoped(scope())
            .where_(filter::eq(&*scope(), "product_id", 1).unwrap())
            .set(doc().set("quantity", 0).unwrap()),
    )
    .unwrap();
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 1);
    assert_eq!(plan.stages[0].len(), 4);
}

#[test]
fn test_plan_update_without_filter() {
    let mut b = Batch::new();
    b.id(1);
    b.try_update(
        "update_all",
        write::update("users")
            .scoped(scope())
            .set(doc().set("status", "active").unwrap()),
    )
    .unwrap();
    let request = b.build();
    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();

    assert_eq!(plan.stages.len(), 1);
    assert!(plan.dependencies[&OpSlot(0)].is_empty());
}

#[test]
fn test_plan_write_operations_serialization() {
    let mut b = Batch::new();
    b.id(1);
    b.try_insert(
        "insert",
        write::insert("users").row(doc().set("name", "Test").unwrap()),
        &*scope(),
    )
    .unwrap();
    b.try_update(
        "update",
        write::update("users")
            .scoped(scope())
            .where_(filter::eq(&*scope(), "name", "Test").unwrap())
            .set(doc().set("name", "Updated").unwrap()),
    )
    .unwrap();
    b.try_upsert(
        "set",
        write::upsert("users")
            .scoped(scope())
            .key(doc().set("id", 1).unwrap())
            .value(doc().set("name", "Set").unwrap()),
    )
    .unwrap();
    b.try_delete(
        "delete",
        write::delete("users").where_(filter::eq(&*scope(), "id", 999).unwrap()),
    )
    .unwrap();
    let request = b.build();
    assert_eq!(request.queries.len(), 4);

    let plan = BatchPlanner::plan(&request.queries, &BatchLimits::default()).unwrap();
    assert_eq!(plan.stages.len(), 1);
    assert_eq!(plan.stages[0].len(), 4);
}
