//! Basic single-op and multi-op batch execution tests.

use std::rc::Rc;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::query::Query;
use shamir_query_builder::write;
use shamir_query_builder::write::doc;
use shamir_query_types::read::{FieldId, OpSlot};
use shamir_types::access::Actor;

use crate::query::batch::execute_batch_unchecked as execute_batch;

use super::super::common::{default_repo_scope, setup_resolver, TestResolver};

// ── interner-backed field dictionary scope ──────────────────────────

/// Interner-backed dictionary for one fixture table: touch every spelling
/// the test writes or reads so builders carry field IDs that MATCH the
/// table's published interner (the write boundary refuses unregistered
/// IDs; the FNV-minted IDs of the old `TestDict` did not).
async fn table_scope(
    resolver: &TestResolver,
    table: &str,
    fields: &[&str],
) -> Rc<dyn FieldResolver> {
    let table = resolver.db.get_table(&resolver.repo, table).await.unwrap();
    let interner = table.interner().get().await.unwrap();
    let mut dict = LocalFieldDictionary::new();
    for name in fields {
        let key = interner.touch_ind(name).unwrap().into_key();
        dict.touch(name, FieldId::new(key.id()).unwrap()).unwrap();
    }
    table.interner().persist().await.unwrap();
    Rc::new(dict)
}

/// A fresh query bound to the interner-backed dictionary scope.
fn q(table: &str, scope: &Rc<dyn FieldResolver>) -> Query {
    Query::from(table).with_scope(Rc::clone(scope))
}

// ============================================================================
// Single read query
// ============================================================================

#[tokio::test]
async fn test_single_read_query() {
    let resolver = setup_resolver().await;
    let scope = default_repo_scope(&resolver.db).await;
    let users_scope = table_scope(&resolver, "users", &["name", "age"]).await;

    // Insert some data first
    let mut b = Batch::new();
    b.id(1);
    let insert = b
        .try_insert(
            "insert",
            write::insert("users")
                .row(doc().set("name", "Alice").unwrap().set("age", 30).unwrap())
                .row(doc().set("name", "Bob").unwrap().set("age", 25).unwrap()),
            &*users_scope,
        )
        .unwrap();
    let insert_req = {
        b.scopes([scope.clone()]);
        b.build()
    };
    let resp = execute_batch(&insert_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    assert_eq!(resp.results[&OpSlot(insert.slot())].records.len(), 2);

    // Now read
    let mut b = Batch::new();
    b.id(1);
    let users = b.try_query("users", q("users", &users_scope)).unwrap();
    let req = {
        b.scopes([scope.clone()]);
        b.build()
    };

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    assert_eq!(resp.results.len(), 1);
    assert_eq!(resp.results[&OpSlot(users.slot())].records.len(), 2);
    assert!(!resp.execution_plan.is_empty());
}

// ============================================================================
// Read query honors builder-supplied pagination (canonical wire path)
// ============================================================================
//
// F-group-5 (#1078 task group 5): the crate used to carry a second,
// hand-written `query_from_value` parser (deleted) that read pagination from
// an untagged top-level `"limit"` key instead of the tagged `pagination`
// object this canonical path (`BatchOp::Read` -> `qv_to::<ReadQuery>`)
// produces. Fed a builder-shaped query, that dead parser silently dropped
// `.limit(n)` and returned the whole table. This test pins the canonical
// path's actual (correct) behavior so that invariant has real coverage.

#[tokio::test]
async fn test_read_query_limit_bounds_results() {
    let resolver = setup_resolver().await;
    let scope = default_repo_scope(&resolver.db).await;
    let users_scope = table_scope(&resolver, "users", &["name"]).await;

    let mut b = Batch::new();
    b.id(1);
    let mut insert = write::insert("users");
    for i in 0..5 {
        insert = insert.row(doc().set("name", format!("user{i}")).unwrap());
    }
    let insert = b.try_insert("insert", insert, &*users_scope).unwrap();
    let insert_req = {
        b.scopes([scope.clone()]);
        b.build()
    };
    let resp = execute_batch(&insert_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    assert_eq!(resp.results[&OpSlot(insert.slot())].records.len(), 5);

    let mut b = Batch::new();
    b.id(1);
    let read = b
        .try_query("read", q("users", &users_scope).limit(2))
        .unwrap();
    let req = {
        b.scopes([scope.clone()]);
        b.build()
    };

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    // A `.limit(2)` query over 5 rows must return exactly 2 — not the
    // whole table.
    assert_eq!(resp.results[&OpSlot(read.slot())].records.len(), 2);
}

// ============================================================================
// Independent queries run in same stage
// ============================================================================

#[tokio::test]
async fn test_independent_queries_same_stage() {
    let resolver = setup_resolver().await;
    let scope = default_repo_scope(&resolver.db).await;
    let users_scope = table_scope(&resolver, "users", &["name"]).await;
    let orders_scope = table_scope(&resolver, "orders", &["item"]).await;

    // Seed data
    let mut b = Batch::new();
    b.id(1);
    b.op_silent(
        "s1",
        write::insert("users")
            .row(doc().set("name", "Alice").unwrap())
            .build(&*users_scope)
            .unwrap(),
    );
    b.op_silent(
        "s2",
        write::insert("orders")
            .row(doc().set("item", "Book").unwrap())
            .build(&*orders_scope)
            .unwrap(),
    );
    let seed_req = {
        b.scopes([scope.clone()]);
        b.build()
    };
    execute_batch(&seed_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    // Two independent reads
    let mut b = Batch::new();
    b.id(1);
    b.try_query("users", q("users", &users_scope)).unwrap();
    b.try_query("orders", q("orders", &orders_scope)).unwrap();
    let req = {
        b.scopes([scope.clone()]);
        b.build()
    };

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    // Both in same stage (no dependencies)
    assert_eq!(resp.execution_plan.len(), 1);
    assert_eq!(resp.execution_plan[0].len(), 2);
    assert_eq!(resp.results.len(), 2);
}

// ============================================================================
// Insert + read pipeline
// ============================================================================

#[tokio::test]
async fn test_insert_then_read() {
    let resolver = setup_resolver().await;
    let scope = default_repo_scope(&resolver.db).await;
    let users_scope = table_scope(&resolver, "users", &["name", "score"]).await;

    let mut b = Batch::new();
    b.id(1);
    let insert = b
        .try_insert(
            "insert",
            write::insert("users")
                .row(
                    doc()
                        .set("name", "Alice")
                        .unwrap()
                        .set("score", 100)
                        .unwrap(),
                )
                .row(doc().set("name", "Bob").unwrap().set("score", 50).unwrap()),
            &*users_scope,
        )
        .unwrap();
    let read = b.try_query("read", q("users", &users_scope)).unwrap();
    let req = {
        b.scopes([scope.clone()]);
        b.build()
    };

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    // Both in same stage (no explicit dependency)
    assert_eq!(resp.results[&OpSlot(insert.slot())].records.len(), 2);
    // Read may or may not see the inserted records depending on execution order
    // within the stage (sequential currently, so insert runs first)
    assert_eq!(resp.results[&OpSlot(read.slot())].records.len(), 2);
}

// ============================================================================
// return_only filtering
// ============================================================================

#[tokio::test]
async fn test_return_only() {
    let resolver = setup_resolver().await;
    let scope = default_repo_scope(&resolver.db).await;
    let users_scope = table_scope(&resolver, "users", &["name"]).await;

    let mut b = Batch::new();
    b.id(1);
    let insert = b
        .try_insert(
            "insert",
            write::insert("users").row(doc().set("name", "Alice").unwrap()),
            &*users_scope,
        )
        .unwrap();
    let read = b.try_query("read", q("users", &users_scope)).unwrap();
    b.return_only(["read"]);
    let req = {
        b.scopes([scope.clone()]);
        b.build()
    };

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    // "read" is returned in full; the suppressed write alias is retained only as
    // a row-less shell so its commit receipt is never lost (VIS-4b).
    assert_eq!(resp.results.len(), 2);
    assert!(resp.results.contains_key(&OpSlot(read.slot())));
    assert!(resp.results[&OpSlot(insert.slot())].records.is_empty());
}

// ============================================================================
// return_result = false
// ============================================================================

#[tokio::test]
async fn test_return_result_false() {
    let resolver = setup_resolver().await;
    let scope = default_repo_scope(&resolver.db).await;
    let users_scope = table_scope(&resolver, "users", &["name"]).await;

    let mut b = Batch::new();
    b.id(1);
    b.return_flagged();
    // return_result=false: registered via op_silent over a pre-lowered op
    // (scope-bearing `write::Insert` builders have no infallible conversion).
    let setup = b.op_silent(
        "setup",
        write::insert("users")
            .row(doc().set("name", "Alice").unwrap())
            .build(&*users_scope)
            .unwrap(),
    );
    let read = b.try_query("read", q("users", &users_scope)).unwrap();
    let req = {
        b.scopes([scope.clone()]);
        b.build()
    };

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    // "setup" has return_result=false: kept as a row-less shell for its receipt;
    // "read" has return_result=true (default) and is returned in full.
    assert_eq!(resp.results.len(), 2);
    assert!(resp.results.contains_key(&OpSlot(read.slot())));
    assert!(resp.results[&OpSlot(setup.slot())].records.is_empty());
}

// ============================================================================
// Delete in batch
// ============================================================================

#[tokio::test]
async fn test_batch_with_delete() {
    let resolver = setup_resolver().await;
    let scope = default_repo_scope(&resolver.db).await;
    let users_scope = table_scope(&resolver, "users", &["name", "status"]).await;

    // Seed
    let mut b = Batch::new();
    b.id(1);
    b.op_silent(
        "seed",
        write::insert("users")
            .row(
                doc()
                    .set("name", "Alice")
                    .unwrap()
                    .set("status", "active")
                    .unwrap(),
            )
            .row(
                doc()
                    .set("name", "Bob")
                    .unwrap()
                    .set("status", "inactive")
                    .unwrap(),
            )
            .build(&*users_scope)
            .unwrap(),
    );
    let seed_req = {
        b.scopes([scope.clone()]);
        b.build()
    };
    execute_batch(&seed_req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();

    // Delete inactive, then read
    let mut b = Batch::new();
    b.id(1);
    let cleanup = b
        .try_delete(
            "cleanup",
            write::delete("users").where_(
                shamir_query_builder::filter::eq(&*users_scope, "status", "inactive")
                    .expect("field must resolve"),
            ),
        )
        .unwrap();
    let req = {
        b.scopes([scope.clone()]);
        b.build()
    };

    let resp = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .unwrap();
    // 1 record deleted (Bob)
    assert_eq!(
        resp.results[&OpSlot(cleanup.slot())]
            .stats
            .as_ref()
            .unwrap()
            .records_scanned,
        1
    );
}
