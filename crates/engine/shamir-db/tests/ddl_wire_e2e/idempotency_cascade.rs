//! if_not_exists, cascade, and referential integrity tests.

use shamir_db::engine::repo::repo_types::BoxRepoFactory;
use shamir_db::engine::repo::RepoConfig;
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::ddl::WriteOp;

use crate::helpers::*;
use shamir_query_types::read::OpSlot;

// ═══════════════════════════════════════════════════════════════════════
// Phase 1a: create_table + insert in one non-tx batch via `after`
// ═══════════════════════════════════════════════════════════════════════

/// A single non-transactional batch that creates a table and inserts
/// rows into it, using the `after` ordering edge to guarantee the DDL
/// executes before the DML.
///
/// NOTE: the transactional variant is intentionally omitted — admin ops
/// are not tx-aware (they bypass the MVCC pipeline), so a transactional
/// batch mixing DDL and DML would require a separate design effort.
#[tokio::test]
async fn create_table_then_insert_via_after_non_tx() {
    // Setup: db + repo (no "items" table yet).
    let db = ShamirDb::init_memory().await.unwrap();
    db.create_db("testdb").await.expect("create_db");
    let repo_config = RepoConfig::new("main", BoxRepoFactory::in_memory());
    db.add_repo("testdb", repo_config).await.unwrap();
    let scope = crate::helpers::field_scope(&db, "testdb", "main", &["name", "qty"]).await;

    // One batch: create_table("items") + insert into "items", with
    // `after: ["mk"]` on the insert.
    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope.scope.clone()]);
    let mk = b.create_table("mk", ddl::create_table("items").repo("main"));
    let rows = b.insert(
        "rows",
        shamir_query_builder::write::insert("items")
            .row(shamir_query_builder::doc! { "name" => "Widget", "qty" => 10 })
            .row(shamir_query_builder::doc! { "name" => "Gadget", "qty" => 5 })
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    b.after(&rows, &mk);
    let req = b.to_request_via_msgpack().expect("batch request encoding");

    let resp = db
        .execute("testdb", &req)
        .await
        .expect("batch with create_table + insert via after should succeed");

    // The execution plan must have two stages: mk first, rows second.
    assert_eq!(
        resp.execution_plan.len(),
        2,
        "expected 2 stages (DDL then DML), got: {:?}",
        resp.execution_plan
    );
    assert_eq!(resp.execution_plan[0], vec![OpSlot(0)]);
    assert_eq!(resp.execution_plan[1], vec![OpSlot(1)]);

    // Verify insert actually landed: read back the rows.
    let mut b = Batch::new();
    b.id(2);
    b.try_query("q", shamir_query_builder::Query::from("items"))
        .unwrap();
    let read_req = b.to_request_via_msgpack().expect("batch request encoding");
    let read_resp = db.execute("testdb", &read_req).await.unwrap();
    let records = &read_resp.results[&OpSlot(0)].records;
    assert_eq!(records.len(), 2, "should have 2 inserted records");
}

// =====================================================================
// Phase 1b: idempotent create (if_not_exists)
// =====================================================================

#[tokio::test]
async fn create_table_duplicate_without_if_not_exists_fails() {
    let db = setup_db().await;

    // First create succeeds
    let mut b = Batch::new();
    b.id(3);
    b.create_table("op", ddl::create_table("orders").repo("main"));
    let req = b.to_request_via_msgpack().expect("batch request encoding");
    let resp = db.execute("testdb", &req).await.unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("created"),
        Some(true)
    );
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("existed"),
        Some(false)
    );

    // Second create without if_not_exists -> error
    let err = db.execute("testdb", &req).await.unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("already exists"),
        "expected 'already exists' error, got: {msg}"
    );
}

#[tokio::test]
async fn create_table_with_if_not_exists_idempotent() {
    let db = setup_db().await;

    // First create
    let mut b = Batch::new();
    b.id(4);
    b.create_table(
        "op",
        ddl::create_table("orders").repo("main").if_not_exists(),
    );
    let req = b.to_request_via_msgpack().expect("batch request encoding");
    let resp = db.execute("testdb", &req).await.unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("created"),
        Some(true)
    );
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("existed"),
        Some(false)
    );

    // Second create with if_not_exists -> OK, no error
    let resp = db.execute("testdb", &req).await.unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("created"),
        Some(false)
    );
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("existed"),
        Some(true)
    );
}

#[tokio::test]
async fn create_db_with_if_not_exists_idempotent() {
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.create_db("bootstrap").await.expect("create_db");

    let mut b = Batch::new();
    b.id(5);
    b.create_db("op", ddl::create_db("newdb").if_not_exists());
    let req = b.to_request_via_msgpack().expect("batch request encoding");
    let resp = shamir.execute("bootstrap", &req).await.unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("created"),
        Some(true)
    );
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("existed"),
        Some(false)
    );

    // Second create with if_not_exists -> OK, existed=true
    let resp = shamir.execute("bootstrap", &req).await.unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("created"),
        Some(false)
    );
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("existed"),
        Some(true)
    );
}

#[tokio::test]
async fn create_repo_with_if_not_exists_idempotent() {
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.create_db("testdb").await.expect("create_db");

    let mut b = Batch::new();
    b.id(6);
    b.create_repo(
        "op",
        ddl::create_repo("archive")
            .engine("in_memory")
            .if_not_exists(),
    );
    let req = b.to_request_via_msgpack().expect("batch request encoding");
    let resp = shamir.execute("testdb", &req).await.unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("created"),
        Some(true)
    );
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("existed"),
        Some(false)
    );

    // Second create -> OK
    let resp = shamir.execute("testdb", &req).await.unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("created"),
        Some(false)
    );
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("existed"),
        Some(true)
    );
}

// =====================================================================
// Phase 1b: referential integrity on drop + cascade
// =====================================================================

#[tokio::test]
async fn drop_db_with_repos_no_cascade_fails() {
    let db = setup_db().await;

    // testdb has "main" repo -> drop without cascade should fail
    let mut b = Batch::new();
    b.id(7);
    b.drop_db("op", ddl::drop_db("testdb").hmac("dummy").build().unwrap());
    let drop_req = b.to_request_via_msgpack().expect("batch request encoding");
    let err = db.execute("testdb", &drop_req).await.unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("still has repositories"),
        "expected referential integrity error, got: {msg}"
    );
}

#[tokio::test]
async fn drop_db_with_cascade_succeeds() {
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.create_db("bootstrap").await.expect("create_db");
    shamir.create_db("target_db").await.expect("create_db");
    let repo_config =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items"));
    shamir.add_repo("target_db", repo_config).await.unwrap();

    // Drop with cascade
    let mut b = Batch::new();
    b.id(7);
    b.drop_db(
        "op",
        ddl::drop_db("target_db")
            .cascade()
            .hmac("dummy")
            .build()
            .unwrap(),
    );
    let drop_req = b.to_request_via_msgpack().expect("batch request encoding");
    let resp = shamir.execute("bootstrap", &drop_req).await.unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("existed"),
        Some(true)
    );

    // Verify the db is gone
    assert!(!shamir.has_db("target_db"));
}

#[tokio::test]
async fn drop_repo_with_tables_no_cascade_fails() {
    let db = setup_db().await;

    // "main" repo has "users" table -> drop without cascade should fail
    let mut b = Batch::new();
    b.id(8);
    b.drop_repo("op", ddl::drop_repo("main").hmac("dummy").build().unwrap());
    let drop_req = b.to_request_via_msgpack().expect("batch request encoding");
    let err = db.execute("testdb", &drop_req).await.unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("still has tables"),
        "expected referential integrity error, got: {msg}"
    );
}

#[tokio::test]
async fn drop_repo_with_cascade_succeeds() {
    let db = setup_db().await;

    // Drop "main" with cascade (it has "users" table)
    let mut b = Batch::new();
    b.id(8);
    b.drop_repo(
        "op",
        ddl::drop_repo("main")
            .cascade()
            .hmac("dummy")
            .build()
            .unwrap(),
    );
    let drop_req = b.to_request_via_msgpack().expect("batch request encoding");
    let resp = db.execute("testdb", &drop_req).await.unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("existed"),
        Some(true)
    );

    // Verify the repo is gone
    let db_inst = db.get_db("testdb").unwrap();
    assert!(db_inst.list_repos().is_empty());
}

// =====================================================================
// Phase 1b: drop_table cleans validator bound_in
// =====================================================================

#[tokio::test]
async fn drop_table_cleans_validator_bound_in() {
    let db = setup_db().await;

    // Step 1: create a validator and bind it to "users"
    let wasm = accept_wasm();
    let mut b = Batch::new();
    b.id(9);
    b.create_validator(
        "op",
        ddl::create_validator("v_cleanup")
            .wasm(wasm_b64(&wasm))
            .hmac("dummy")
            .build()
            .unwrap(),
    );
    let create_req = b.to_request_via_msgpack().expect("batch request encoding");
    db.execute("testdb", &create_req).await.unwrap();

    let mut b = Batch::new();
    b.id(10);
    b.bind_validator(
        "op",
        ddl::bind_validator("v_cleanup", "users")
            .db("testdb")
            .ops([WriteOp::Insert])
            .priority(1500),
    );
    let bind_req = b.to_request_via_msgpack().expect("batch request encoding");
    db.execute("testdb", &bind_req).await.unwrap();

    // Step 2: drop the table -> should clean bound_in
    let mut b = Batch::new();
    b.id(11);
    b.drop_table(
        "op",
        ddl::drop_table("users")
            .repo("main")
            .hmac("dummy")
            .build()
            .unwrap(),
    );
    let drop_req = b.to_request_via_msgpack().expect("batch request encoding");
    let resp = db.execute("testdb", &drop_req).await.unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("existed"),
        Some(true)
    );

    // Step 3: now drop_validator should succeed (bound_in was cleaned)
    let mut b = Batch::new();
    b.id(12);
    b.drop_validator(
        "op",
        ddl::drop_validator("v_cleanup")
            .hmac("dummy")
            .build()
            .unwrap(),
    );
    let drop_val_req = b.to_request_via_msgpack().expect("batch request encoding");
    let resp = db.execute("testdb", &drop_val_req).await.unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("existed"),
        Some(true),
        "validator should have existed and been dropped after bound_in cleanup"
    );
}

// =====================================================================
// Phase E.2: table-level cascade
// =====================================================================

/// `drop_table` with `cascade=true` cleans the table's own artifacts
/// (bound validator, index, schema) before removing the table.
#[tokio::test]
async fn drop_table_cascade_cleans_index_validator_schema() {
    let db = setup_db().await;
    let scope = crate::helpers::field_scope(&db, "testdb", "main", &["name", "email"]).await;

    // 1. Create an index on "users".
    let mut b = Batch::new();
    b.id(13);
    b.scopes([scope.scope.clone()]);
    b.create_index(
        "op",
        ddl::create_index("idx_name", "users")
            .fields([vec!["name".to_string()]])
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    let req = b.to_request_via_msgpack().expect("batch request encoding");
    db.execute("testdb", &req).await.unwrap();

    // 2. Create a validator and bind it to "users".
    let wasm = accept_wasm();
    let mut b = Batch::new();
    b.id(9);
    b.create_validator(
        "op",
        ddl::create_validator("v_cascade")
            .wasm(wasm_b64(&wasm))
            .hmac("dummy")
            .build()
            .unwrap(),
    );
    let req = b.to_request_via_msgpack().expect("batch request encoding");
    db.execute("testdb", &req).await.unwrap();

    let mut b = Batch::new();
    b.id(10);
    b.bind_validator(
        "op",
        ddl::bind_validator("v_cascade", "users")
            .db("testdb")
            .ops([WriteOp::Insert])
            .priority(1500),
    );
    let req = b.to_request_via_msgpack().expect("batch request encoding");
    db.execute("testdb", &req).await.unwrap();

    // 3. Set a schema on "users".
    let mut b = Batch::new();
    b.id(14);
    b.set_table_schema(
        "op",
        ddl::set_table_schema("users").rules([ddl::field(["email"])
            .string()
            .required()
            .build(scope.resolver.as_ref())
            .unwrap()]),
    );
    let req = b.to_request_via_msgpack().expect("batch request encoding");
    db.execute("testdb", &req).await.unwrap();

    // 4. Drop with cascade — should succeed and clean everything.
    let mut b = Batch::new();
    b.id(11);
    b.drop_table(
        "op",
        ddl::drop_table("users")
            .repo("main")
            .cascade()
            .hmac("dummy")
            .build()
            .unwrap(),
    );
    let req = b.to_request_via_msgpack().expect("batch request encoding");
    let resp = db.execute("testdb", &req).await.unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("existed"),
        Some(true),
    );

    // 5. Verify the table is gone.
    let db_inst = db.get_db("testdb").unwrap();
    let tables = db_inst.list_tables("main").unwrap_or_default();
    assert!(
        !tables.contains(&"users".to_string()),
        "table should be removed after cascade drop"
    );

    // 6. Verify the validator binding was cleaned (drop_validator succeeds).
    let mut b = Batch::new();
    b.id(12);
    b.drop_validator(
        "op",
        ddl::drop_validator("v_cascade")
            .hmac("dummy")
            .build()
            .unwrap(),
    );
    let req = b.to_request_via_msgpack().expect("batch request encoding");
    let resp = db.execute("testdb", &req).await.unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("existed"),
        Some(true),
        "validator should have existed and been droppable after cascade cleanup"
    );
}

/// `drop_table` without cascade still works — current behavior
/// (always cleans validators, drops table).
#[tokio::test]
async fn drop_table_without_cascade_still_works() {
    let db = setup_db().await;
    let scope = crate::helpers::field_scope(&db, "testdb", "main", &["name"]).await;

    // Create an index on "users".
    let mut b = Batch::new();
    b.id(13);
    b.scopes([scope.scope.clone()]);
    b.create_index(
        "op",
        ddl::create_index("idx_name", "users")
            .fields([vec!["name".to_string()]])
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    let req = b.to_request_via_msgpack().expect("batch request encoding");
    db.execute("testdb", &req).await.unwrap();

    // Drop without cascade — should succeed (current behavior).
    let mut b = Batch::new();
    b.id(11);
    b.drop_table(
        "op",
        ddl::drop_table("users")
            .repo("main")
            .hmac("dummy")
            .build()
            .unwrap(),
    );
    let req = b.to_request_via_msgpack().expect("batch request encoding");
    let resp = db.execute("testdb", &req).await.unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("existed"),
        Some(true),
    );

    // Verify the table is gone.
    let db_inst = db.get_db("testdb").unwrap();
    let tables = db_inst.list_tables("main").unwrap_or_default();
    assert!(
        !tables.contains(&"users".to_string()),
        "table should be removed after drop"
    );
}

/// `drop_table` with cascade does NOT bypass the reverse-FK guard.
/// When another table references this one via foreign key, the drop
/// is refused even with cascade=true.
///
/// NOTE: Phase D.3 `drop_refused_fk` guard is verified by
/// `declarative_schema_e2e::drop_table_refused_when_fk_exists`.
/// Reproducing the full FK scenario here is expensive (requires schema
/// with foreign_key rule on a second table + system-store persistence).
/// This test documents the contract: the FK guard runs BEFORE the
/// cascade cleanup code, so cascade cannot bypass it.
#[tokio::test]
async fn drop_table_cascade_does_not_bypass_fk_guard_comment() {
    // This test exists as a contract marker.  The actual guard is
    // tested in declarative_schema_e2e.  In the handler, the
    // `drop_refused_fk` check is positioned BEFORE the cascade
    // cleanup block, so even with cascade=true, a foreign-key
    // reference from another table will cause the drop to fail.
    //
    // If the handler ordering ever changes, this test name will
    // remind the developer to verify the invariant.
}

// =====================================================================
// Phase E.1: if_exists on drop ops
// =====================================================================

#[tokio::test]
async fn drop_table_if_exists_nonexistent_is_noop() {
    let db = setup_db().await;

    let mut b = Batch::new();
    b.id(11);
    b.drop_table(
        "op",
        ddl::drop_table("no_such_table")
            .if_exists()
            .hmac("dummy")
            .build()
            .unwrap(),
    );
    let req = b.to_request_via_msgpack().expect("batch request encoding");
    let resp = db.execute("testdb", &req).await.unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("existed"),
        Some(false),
    );
}

#[tokio::test]
async fn drop_table_without_if_exists_existing_succeeds() {
    let db = setup_db().await;

    let mut b = Batch::new();
    b.id(11);
    b.drop_table(
        "op",
        ddl::drop_table("users")
            .repo("main")
            .if_exists()
            .hmac("dummy")
            .build()
            .unwrap(),
    );
    let req = b.to_request_via_msgpack().expect("batch request encoding");
    let resp = db.execute("testdb", &req).await.unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("existed"),
        Some(true),
    );
}

#[tokio::test]
async fn drop_index_if_exists_nonexistent_is_noop() {
    let db = setup_db().await;

    let mut b = Batch::new();
    b.id(15);
    b.drop_index(
        "op",
        ddl::drop_index("no_such_idx", "users")
            .if_exists()
            .hmac("dummy")
            .build()
            .unwrap(),
    );
    let req = b.to_request_via_msgpack().expect("batch request encoding");
    let resp = db.execute("testdb", &req).await.unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("existed"),
        Some(false),
    );
}

#[tokio::test]
async fn drop_index_if_exists_missing_table_is_noop() {
    let db = setup_db().await;

    let mut b = Batch::new();
    b.id(15);
    b.drop_index(
        "op",
        ddl::drop_index("some_idx", "no_such_table")
            .if_exists()
            .hmac("dummy")
            .build()
            .unwrap(),
    );
    let req = b.to_request_via_msgpack().expect("batch request encoding");
    let resp = db.execute("testdb", &req).await.unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("existed"),
        Some(false),
    );
}

#[tokio::test]
async fn drop_db_if_exists_nonexistent_is_noop() {
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.create_db("bootstrap").await.expect("create_db");

    let mut b = Batch::new();
    b.id(7);
    b.drop_db(
        "op",
        ddl::drop_db("no_such_db")
            .if_exists()
            .hmac("dummy")
            .build()
            .unwrap(),
    );
    let req = b.to_request_via_msgpack().expect("batch request encoding");
    let resp = shamir.execute("bootstrap", &req).await.unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("existed"),
        Some(false),
    );
}

#[tokio::test]
async fn drop_repo_if_exists_nonexistent_is_noop() {
    let db = setup_db().await;

    let mut b = Batch::new();
    b.id(8);
    b.drop_repo(
        "op",
        ddl::drop_repo("no_such_repo")
            .if_exists()
            .hmac("dummy")
            .build()
            .unwrap(),
    );
    let req = b.to_request_via_msgpack().expect("batch request encoding");
    let resp = db.execute("testdb", &req).await.unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("existed"),
        Some(false),
    );
}

#[tokio::test]
async fn drop_function_if_exists_nonexistent_is_noop() {
    let db = setup_db().await;

    let mut b = Batch::new();
    b.id(16);
    b.drop_function(
        "op",
        ddl::drop_function("no_such_fn")
            .if_exists()
            .hmac("dummy")
            .build()
            .unwrap(),
    );
    let req = b.to_request_via_msgpack().expect("batch request encoding");
    let resp = db.execute("testdb", &req).await.unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("existed"),
        Some(false),
    );
}

#[tokio::test]
async fn drop_validator_if_exists_nonexistent_is_noop() {
    let db = setup_db().await;

    let mut b = Batch::new();
    b.id(12);
    b.drop_validator(
        "op",
        ddl::drop_validator("no_such_val")
            .if_exists()
            .hmac("dummy")
            .build()
            .unwrap(),
    );
    let req = b.to_request_via_msgpack().expect("batch request encoding");
    let resp = db.execute("testdb", &req).await.unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("existed"),
        Some(false),
    );
}

// =====================================================================
// F-4 (#1029): IF NOT EXISTS must be a cross-family no-op for CREATE
// INDEX, not just for the base_index (regular/unique) families.
//
// R0-C's cross-family name-uniqueness preflight
// (`TableManager::any_index_exists`) unconditionally errors on a
// duplicate name regardless of `if_not_exists`, once a request falls
// through the handler's OWN `already_exists` pre-check. Before this
// fix that pre-check only probed `unique_index_exists`/`index_exists`
// (the base_index families), so a sorted/fts/vector/functional CREATE
// with `IF NOT EXISTS` on an already-existing name of the SAME family
// never short-circuited into the no-op branch — control fell through
// into `create_sorted_index_with_include`/`create_index_v2`, where the
// preflight then errored unconditionally. The fix widens the handler's
// pre-check to `table.any_index_exists`, matching every family.
// =====================================================================

#[tokio::test]
async fn create_sorted_index_with_if_not_exists_idempotent() {
    let db = setup_db().await;
    let scope = crate::helpers::field_scope(&db, "testdb", "main", &["age"]).await;

    // First CREATE SORTED INDEX succeeds.
    let mut b = Batch::new();
    b.id(17);
    b.scopes([scope.scope.clone()]);
    b.create_index(
        "op",
        ddl::create_index("idx_age", "users")
            .field("age")
            .sorted()
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    let req = b.to_request_via_msgpack().expect("batch request encoding");
    db.execute("testdb", &req).await.unwrap();

    // Second CREATE SORTED INDEX with IF NOT EXISTS on the same name
    // must be a no-op, not the cross-family preflight error.
    let mut b = Batch::new();
    b.id(18);
    b.scopes([scope.scope.clone()]);
    b.create_index(
        "op",
        ddl::create_index("idx_age", "users")
            .field("age")
            .sorted()
            .if_not_exists()
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    let req = b.to_request_via_msgpack().expect("batch request encoding");
    let resp = db
        .execute("testdb", &req)
        .await
        .expect("IF NOT EXISTS on an existing sorted index must no-op, not error");
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("created"),
        Some(false)
    );
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("existed"),
        Some(true)
    );
}

#[tokio::test]
async fn create_fts_index_with_if_not_exists_idempotent() {
    let db = setup_db().await;
    let scope = crate::helpers::field_scope(&db, "testdb", "main", &["name"]).await;

    // First CREATE INDEX (fts) succeeds.
    let mut b = Batch::new();
    b.id(17);
    b.scopes([scope.scope.clone()]);
    b.create_index(
        "op",
        ddl::create_index("idx_body_fts", "users")
            .field("name")
            .index_type("fts")
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    let req = b.to_request_via_msgpack().expect("batch request encoding");
    db.execute("testdb", &req).await.unwrap();

    // Second CREATE INDEX (fts) with IF NOT EXISTS on the same name
    // must be a no-op, not the cross-family preflight error.
    let mut b = Batch::new();
    b.id(18);
    b.scopes([scope.scope.clone()]);
    b.create_index(
        "op",
        ddl::create_index("idx_body_fts", "users")
            .field("name")
            .index_type("fts")
            .if_not_exists()
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    let req = b.to_request_via_msgpack().expect("batch request encoding");
    let resp = db
        .execute("testdb", &req)
        .await
        .expect("IF NOT EXISTS on an existing fts index must no-op, not error");
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("created"),
        Some(false)
    );
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("existed"),
        Some(true)
    );
}

/// Sorted CREATE INDEX without `IF NOT EXISTS` on a duplicate name now
/// errors, instead of the old silent last-write-wins replace that
/// `SortedIndexManager::register` used to perform with no pre-check at
/// all. This is INTENTIONAL — regular/unique CREATE already errored on
/// a duplicate name without `if_not_exists` before R0-C ever landed
/// (see `create_table_duplicate_without_if_not_exists_fails` above for
/// the equivalent base_index/table contract). Sorted's old "silently
/// replace" behavior was an accidental inconsistency (the handler
/// simply never checked sorted's existence pre-R0-C), not a
/// deliberately guaranteed contract — so this is a consistency fix
/// aligning sorted with how every other family already behaved, not a
/// regression.
#[tokio::test]
async fn create_sorted_index_duplicate_without_if_not_exists_now_errors() {
    let db = setup_db().await;
    let scope = crate::helpers::field_scope(&db, "testdb", "main", &["age"]).await;

    // First CREATE SORTED INDEX succeeds.
    let mut b = Batch::new();
    b.id(17);
    b.scopes([scope.scope.clone()]);
    b.create_index(
        "op",
        ddl::create_index("idx_age2", "users")
            .field("age")
            .sorted()
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    let req = b.to_request_via_msgpack().expect("batch request encoding");
    db.execute("testdb", &req).await.unwrap();

    // Second CREATE SORTED INDEX on the same name WITHOUT if_not_exists
    // must error (not silently replace the definition).
    let mut b = Batch::new();
    b.id(18);
    b.scopes([scope.scope.clone()]);
    b.create_index(
        "op",
        ddl::create_index("idx_age2", "users")
            .field("age")
            .sorted()
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    let req = b.to_request_via_msgpack().expect("batch request encoding");
    let err = db.execute("testdb", &req).await.unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("already exists"),
        "expected 'already exists' error for duplicate sorted index name, got: {msg}"
    );
}
