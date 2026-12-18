//! End-to-end tests for admin (DDL) operations via ShamirDb::execute.
//!
//! All batch requests are built with `shamir_query_builder` and round-tripped
//! through MessagePack to mirror the real wire path.

use std::rc::Rc;

use shamir_db::engine::repo::repo_types::BoxRepoFactory;
use shamir_db::engine::repo::RepoConfig;
use shamir_db::engine::table::TableConfig;
use shamir_db::query::batch::{BatchRequest, BatchResponse};
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::doc;
use shamir_query_builder::write::insert;
use shamir_query_builder::Query;
use shamir_query_types::read::OpSlot;

async fn setup_shamir() -> ShamirDb {
    let shamir = ShamirDb::init_memory().await.unwrap();
    let db = shamir.create_db("testdb").await.expect("create_db");

    let repo_config =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("users"));

    db.add_repo(repo_config).await.unwrap();
    shamir
}

async fn exec_built(shamir: &ShamirDb, req: BatchRequest) -> BatchResponse {
    shamir.execute("testdb", &req).await.unwrap()
}

use crate::scope_util::{self, field_scope};

/// Resolver + wire scope for the fixture repo (FK1 numeric wire).
async fn repo_scope(shamir: &ShamirDb) -> scope_util::RepoScope {
    field_scope(shamir, "testdb", "main", &["name", "email", "price"]).await
}

// ============================================================================
// List operations
// ============================================================================

#[tokio::test]
async fn test_list_databases() {
    let shamir = setup_shamir().await;

    let mut b = Batch::new();
    b.id(1);
    b.list_databases("dbs", ddl::list_databases());
    let resp = shamir
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .unwrap();

    let rec_val = resp.results[&OpSlot(0)].records[0].as_value().into_owned();
    let dbs = rec_val["databases"].as_array().unwrap();
    assert!(dbs.iter().any(|v| v == "testdb"));
}

#[tokio::test]
async fn test_list_repos() {
    let shamir = setup_shamir().await;

    let mut b = Batch::new();
    b.id(1);
    b.list_repos("repos", ddl::list_repos());
    let resp = shamir
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .unwrap();

    let rec_val = resp.results[&OpSlot(0)].records[0].as_value().into_owned();
    let repos = rec_val["repos"].as_array().unwrap();
    assert!(repos.iter().any(|v| v == "main"));
}

#[tokio::test]
async fn test_list_tables() {
    let shamir = setup_shamir().await;

    let mut b = Batch::new();
    b.id(1);
    b.list_tables("tables", ddl::list_tables().repo("main"));
    let resp = shamir
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .unwrap();

    let rec_val = resp.results[&OpSlot(0)].records[0].as_value().into_owned();
    let tables = rec_val["tables"].as_array().unwrap();
    assert!(tables.iter().any(|v| v == "users"));
}

// ============================================================================
// Create/drop repo
// ============================================================================

#[tokio::test]
async fn test_create_repo() {
    let shamir = setup_shamir().await;

    let mut b = Batch::new();
    b.id(1);
    b.create_repo(
        "create",
        ddl::create_repo("hot_cache")
            .engine("in_memory")
            .tables(["sessions", "tokens"]),
    );
    let resp = shamir
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_str("created_repo"),
        Some("hot_cache")
    );

    // Verify it exists
    let mut b = Batch::new();
    b.id(2);
    b.list_repos("repos", ddl::list_repos());
    let resp = shamir
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .unwrap();
    let rec_val = resp.results[&OpSlot(0)].records[0].as_value().into_owned();
    let repos = rec_val["repos"].as_array().unwrap();
    assert!(repos.iter().any(|v| v == "hot_cache"));
}

#[tokio::test]
async fn test_drop_repo() {
    let shamir = setup_shamir().await;

    // Create then drop
    let mut b = Batch::new();
    b.id(1);
    b.create_repo("create", ddl::create_repo("temp").engine("in_memory"));
    b.drop_repo(
        "drop",
        ddl::drop_repo("temp")
            .hmac("dummy")
            .build()
            .expect("build DropRepo"),
    );
    let resp = shamir
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .unwrap();
    assert_eq!(
        resp.results[&OpSlot(1)].records[0].get_value_bool("existed"),
        Some(true)
    );
}

// ============================================================================
// Create/drop index
// ============================================================================

#[tokio::test]
async fn test_create_index_via_query() {
    let shamir = setup_shamir().await;
    let scope = repo_scope(&shamir).await;

    // Insert data first
    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope.scope.clone()]);
    b.insert(
        "seed",
        insert("users")
            .rows([
                doc! { "name" => "Alice", "email" => "alice@test.com" },
                doc! { "name" => "Bob", "email" => "bob@test.com" },
            ])
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    exec_built(
        &shamir,
        b.to_request_via_msgpack().expect("batch request encoding"),
    )
    .await;

    // Create index
    let mut b = Batch::new();
    b.id(2);
    b.scopes([scope.scope.clone()]);
    b.op(
        "idx",
        ddl::create_index("email_idx", "users")
            .fields(vec![vec!["email".to_owned()]])
            .unique()
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    let resp = shamir
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_str("created_index"),
        Some("email_idx")
    );
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("unique"),
        Some(true)
    );

    // Now query using the index
    let mut b = Batch::new();
    b.id(3);
    b.scopes([scope.scope.clone()]);
    b.try_query(
        "find",
        Query::from("users")
            .with_scope(Rc::clone(&scope.resolver))
            .where_eq("email", "alice@test.com"),
    )
    .unwrap();
    let resp = exec_built(
        &shamir,
        b.to_request_via_msgpack().expect("batch request encoding"),
    )
    .await;
    assert_eq!(resp.results[&OpSlot(0)].records.len(), 1);
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_str("name"),
        Some("Alice")
    );
}

#[tokio::test]
async fn test_drop_index_via_query() {
    let shamir = setup_shamir().await;
    let scope = repo_scope(&shamir).await;

    // Create then drop index
    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope.scope.clone()]);
    b.op(
        "create",
        ddl::create_index("name_idx", "users")
            .fields(vec![vec!["name".to_owned()]])
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    b.drop_index(
        "drop",
        ddl::drop_index("name_idx", "users")
            .hmac("dummy")
            .build()
            .expect("build DropIndex"),
    );
    let resp = shamir
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .unwrap();
    assert_eq!(
        resp.results[&OpSlot(1)].records[0].get_value_bool("existed"),
        Some(true)
    );
}

// ============================================================================
// Full DDL + DML pipeline
// ============================================================================

#[tokio::test]
async fn test_ddl_then_dml_pipeline() {
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.create_db("app").await.expect("create_db");

    // Step 1: Create repo with tables
    let mut b = Batch::new();
    b.id(1);
    b.create_repo(
        "repo",
        ddl::create_repo("main")
            .engine("in_memory")
            .tables(["products", "orders"]),
    );
    shamir
        .execute(
            "app",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .unwrap();

    // Step 2: Insert data + create index (mixed admin + write)
    let scope = field_scope(&shamir, "app", "main", &["name", "price"]).await;
    let mut b = Batch::new();
    b.id(2);
    b.scopes([scope.scope.clone()]);
    b.insert(
        "products",
        insert("products")
            .rows([
                doc! { "name" => "Widget", "price" => 10 },
                doc! { "name" => "Gadget", "price" => 25 },
                doc! { "name" => "Widget Pro", "price" => 50 },
            ])
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    b.op(
        "idx",
        ddl::create_index("price_idx", "products")
            .fields(vec![vec!["price".to_owned()]])
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    let resp = shamir
        .execute(
            "app",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .unwrap();
    assert_eq!(resp.results[&OpSlot(0)].records.len(), 3);

    // Step 3: Query using index
    let mut b = Batch::new();
    b.id(3);
    b.scopes([scope.scope.clone()]);
    b.try_query(
        "cheap",
        Query::from("products")
            .with_scope(Rc::clone(&scope.resolver))
            .where_eq("price", 10),
    )
    .unwrap();
    let resp = shamir
        .execute(
            "app",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .unwrap();
    assert_eq!(resp.results[&OpSlot(0)].records.len(), 1);
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_str("name"),
        Some("Widget")
    );
}

// ============================================================================
// List indexes
// ============================================================================

#[tokio::test]
async fn test_list_indexes() {
    let shamir = setup_shamir().await;
    let scope = repo_scope(&shamir).await;

    // Seed + create indexes (mixed admin + write)
    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope.scope.clone()]);
    b.insert(
        "seed",
        insert("users")
            .rows([doc! { "name" => "Alice", "email" => "a@test.com" }])
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    b.op(
        "idx1",
        ddl::create_index("name_idx", "users")
            .fields(vec![vec!["name".to_owned()]])
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    b.op(
        "idx2",
        ddl::create_index("email_idx", "users")
            .fields(vec![vec!["email".to_owned()]])
            .unique()
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    shamir
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .unwrap();

    // List indexes
    let mut b = Batch::new();
    b.id(2);
    b.list_indexes("idxs", ddl::list_indexes("users"));
    let resp = shamir
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .unwrap();

    let rec = resp.results[&OpSlot(0)].records[0].as_value().into_owned();
    let indexes = rec["indexes"].as_array().unwrap();
    assert_eq!(indexes.len(), 2);

    // Check we have both regular and unique
    let names: Vec<&str> = indexes
        .iter()
        .map(|i| i["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&"name_idx"));
    assert!(names.contains(&"email_idx"));

    // Check unique flags
    let email_idx = indexes.iter().find(|i| i["name"] == "email_idx").unwrap();
    assert_eq!(email_idx["unique"], true);
    let name_idx = indexes.iter().find(|i| i["name"] == "name_idx").unwrap();
    assert_eq!(name_idx["unique"], false);
}

// ============================================================================
// Create/drop table -- actually works
// ============================================================================

#[tokio::test]
async fn test_create_table_then_use_it() {
    let shamir = setup_shamir().await;
    let scope = repo_scope(&shamir).await;

    // Create a new table via DDL
    let mut b = Batch::new();
    b.id(1);
    b.create_table("ct", ddl::create_table("products").repo("main"));
    let resp = shamir
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_str("created_table"),
        Some("products")
    );

    // Verify it appears in list
    let mut b = Batch::new();
    b.id(2);
    b.list_tables("tables", ddl::list_tables().repo("main"));
    let resp = shamir
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .unwrap();
    let rec = resp.results[&OpSlot(0)].records[0].as_value().into_owned();
    let tables = rec["tables"].as_array().unwrap();
    assert!(tables.iter().any(|v| v == "products"));

    // Actually insert data into the new table
    let mut b = Batch::new();
    b.id(3);
    b.scopes([scope.scope.clone()]);
    b.insert(
        "ins",
        insert("products")
            .rows([
                doc! { "name" => "Widget", "price" => 10 },
                doc! { "name" => "Gadget", "price" => 25 },
            ])
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    let resp = exec_built(
        &shamir,
        b.to_request_via_msgpack().expect("batch request encoding"),
    )
    .await;
    assert_eq!(resp.results[&OpSlot(0)].records.len(), 2);

    // Read back
    let mut b = Batch::new();
    b.id(4);
    b.scopes([scope.scope.clone()]);
    b.try_query("all", Query::from("products")).unwrap();
    let resp = exec_built(
        &shamir,
        b.to_request_via_msgpack().expect("batch request encoding"),
    )
    .await;
    assert_eq!(resp.results[&OpSlot(0)].records.len(), 2);
}

#[tokio::test]
async fn test_drop_table() {
    let shamir = setup_shamir().await;
    let scope = repo_scope(&shamir).await;

    // Drop existing table
    let mut b = Batch::new();
    b.id(1);
    b.drop_table(
        "dt",
        ddl::drop_table("users")
            .repo("main")
            .hmac("dummy")
            .build()
            .expect("build DropTable"),
    );
    let resp = shamir
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("existed"),
        Some(true)
    );

    // Verify it's gone -- insert should fail with table not found
    let mut b = Batch::new();
    b.id(2);
    b.scopes([scope.scope.clone()]);
    b.insert(
        "ins",
        insert("users")
            .row(doc! { "name" => "Alice" })
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    let err = shamir
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        shamir_db::query::batch::BatchError::QueryError { .. }
    ));
}

#[tokio::test]
async fn test_drop_nonexistent_table() {
    let shamir = setup_shamir().await;

    let mut b = Batch::new();
    b.id(1);
    b.drop_table(
        "dt",
        ddl::drop_table("nonexistent")
            .repo("main")
            .hmac("dummy")
            .build()
            .expect("build DropTable"),
    );
    let resp = shamir
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("existed"),
        Some(false)
    );
}

// ============================================================================
// Error cases
// ============================================================================

#[tokio::test]
async fn test_admin_unknown_repo_error() {
    let shamir = setup_shamir().await;

    let mut b = Batch::new();
    b.id(1);
    b.list_tables("tables", ddl::list_tables().repo("nonexistent"));
    let err = shamir
        .execute(
            "testdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        shamir_db::query::batch::BatchError::QueryError { .. }
    ));
}
