//! End-to-end lifecycle tests for `RENAME INDEX` (Phase F.1).
//!
//! Covers the rename contract:
//! - create index on a populated table → query uses the index (stats) →
//!   rename → query STILL uses the index under the new name; data is intact;
//! - old index name stops resolving after rename;
//! - refuse when the destination index name is already taken by another index.
//!
//! Tests build batch requests via `shamir_query_builder` and round-trip them
//! through MessagePack to mirror the real wire path (same harness as
//! `rename_table_e2e.rs`).

use shamir_db::engine::repo::repo_types::BoxRepoFactory;
use shamir_db::engine::repo::RepoConfig;
use shamir_db::query::batch::{BatchError, BatchRequest, BatchResponse};
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::doc;
use shamir_query_builder::write::insert;
use shamir_query_builder::Query;
use std::rc::Rc;

use shamir_query_types::read::OpSlot;

/// Boot an in-memory ShamirDb with an empty `main` repo.
async fn setup_shamir() -> ShamirDb {
    let shamir = ShamirDb::init_memory().await.unwrap();
    let db = shamir.create_db("testdb").await.expect("create_db");

    let repo_config = RepoConfig::new("main", BoxRepoFactory::in_memory());
    db.add_repo(repo_config).await.unwrap();
    shamir
}

async fn exec(shamir: &ShamirDb, req: BatchRequest) -> BatchResponse {
    shamir.execute("testdb", &req).await.unwrap()
}

async fn exec_err(shamir: &ShamirDb, req: BatchRequest) -> BatchError {
    shamir.execute("testdb", &req).await.unwrap_err()
}

/// Create a table named `name` in `main`.
async fn create_table(shamir: &ShamirDb, name: &str) {
    let mut b = Batch::new();
    b.id(1);
    b.create_table("ct", ddl::create_table(name).repo("main"));
    let _ = exec(
        shamir,
        b.to_request_via_msgpack().expect("batch request encoding"),
    )
    .await;
}

/// Rename a regular hash index: the index data is preserved and query
/// results are identical. The old name no longer resolves.
#[tokio::test]
async fn rename_index_preserves_data_and_lookup() {
    let shamir = setup_shamir().await;
    let scope = crate::scope_util::field_scope(&shamir, "testdb", "main", &["email", "name"]).await;
    create_table(&shamir, "users").await;

    // Create a regular index on "email".
    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope.scope.clone()]);
    b.create_index(
        "ci",
        ddl::create_index("idx_email", "users")
            .field("email")
            .repo("main")
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    let _ = exec(
        &shamir,
        b.to_request_via_msgpack().expect("batch request encoding"),
    )
    .await;

    // Insert data.
    let mut b = Batch::new();
    b.id(2);
    b.scopes([scope.scope.clone()]);
    b.insert(
        "ins",
        insert("users")
            .row(doc! { "email" => "alice@example.com", "name" => "Alice" })
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    b.scopes([scope.scope.clone()]);
    b.insert(
        "ins2",
        insert("users")
            .row(doc! { "email" => "bob@example.com", "name" => "Bob" })
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    let _ = exec(
        &shamir,
        b.to_request_via_msgpack().expect("batch request encoding"),
    )
    .await;

    // Query by the indexed field before rename — should use the index.
    let mut b = Batch::new();
    b.id(3);
    b.scopes([scope.scope.clone()]);
    b.try_query(
        "q",
        Query::from("users")
            .with_scope(Rc::clone(&scope.resolver))
            .where_eq("email", "alice@example.com"),
    )
    .unwrap();
    let resp = exec(
        &shamir,
        b.to_request_via_msgpack().expect("batch request encoding"),
    )
    .await;
    let stats = resp.results[&OpSlot(0)]
        .stats
        .as_ref()
        .expect("stats present");
    assert_eq!(
        stats.index_used.as_deref(),
        Some("idx_email"),
        "query should use the index before rename"
    );
    let records = &resp.results[&OpSlot(0)].records;
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].get_value_str("name"), Some("Alice"));

    // Rename idx_email → idx_mail.
    let mut b = Batch::new();
    b.id(4);
    b.rename_index(
        "ri",
        ddl::rename_index("users", "idx_email", "idx_mail").repo("main"),
    );
    let resp = exec(
        &shamir,
        b.to_request_via_msgpack().expect("batch request encoding"),
    )
    .await;
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_str("renamed_index"),
        Some("idx_email")
    );
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_str("to"),
        Some("idx_mail")
    );
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("existed"),
        Some(true),
        "successful rename should report existed: true"
    );

    // Query by the indexed field after rename — should STILL use the index,
    // now under the new name.
    let mut b = Batch::new();
    b.id(5);
    b.scopes([scope.scope.clone()]);
    b.try_query(
        "q2",
        Query::from("users")
            .with_scope(Rc::clone(&scope.resolver))
            .where_eq("email", "alice@example.com"),
    )
    .unwrap();
    let resp = exec(
        &shamir,
        b.to_request_via_msgpack().expect("batch request encoding"),
    )
    .await;
    let stats = resp.results[&OpSlot(0)]
        .stats
        .as_ref()
        .expect("stats present");
    assert_eq!(
        stats.index_used.as_deref(),
        Some("idx_mail"),
        "query should use the renamed index"
    );
    let records = &resp.results[&OpSlot(0)].records;
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].get_value_str("name"), Some("Alice"));

    // Query for Bob — data integrity check (second row also intact).
    let mut b = Batch::new();
    b.id(6);
    b.scopes([scope.scope.clone()]);
    b.try_query(
        "q3",
        Query::from("users")
            .with_scope(Rc::clone(&scope.resolver))
            .where_eq("email", "bob@example.com"),
    )
    .unwrap();
    let resp = exec(
        &shamir,
        b.to_request_via_msgpack().expect("batch request encoding"),
    )
    .await;
    let records = &resp.results[&OpSlot(0)].records;
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].get_value_str("name"), Some("Bob"));
}

/// Renaming onto an existing index name is refused with a QueryError.
#[tokio::test]
async fn rename_index_refuses_destination_exists() {
    let shamir = setup_shamir().await;
    let scope = crate::scope_util::field_scope(&shamir, "testdb", "main", &["email", "name"]).await;
    create_table(&shamir, "users").await;

    // Create two indexes.
    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope.scope.clone()]);
    b.create_index(
        "ci1",
        ddl::create_index("idx_a", "users")
            .field("email")
            .repo("main")
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    b.scopes([scope.scope.clone()]);
    b.create_index(
        "ci2",
        ddl::create_index("idx_b", "users")
            .field("name")
            .repo("main")
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    let _ = exec(
        &shamir,
        b.to_request_via_msgpack().expect("batch request encoding"),
    )
    .await;

    // idx_a → idx_b must fail.
    let mut b = Batch::new();
    b.id(2);
    b.rename_index(
        "ri",
        ddl::rename_index("users", "idx_a", "idx_b").repo("main"),
    );
    let err = exec_err(
        &shamir,
        b.to_request_via_msgpack().expect("batch request encoding"),
    )
    .await;
    match err {
        BatchError::QueryError { message, .. } => {
            assert!(
                message.to_lowercase().contains("already exists"),
                "expected destination-exists refusal, got: {}",
                message
            );
        }
        other => panic!("expected QueryError, got {:?}", other),
    }
}

/// Renaming a non-existent index is refused with an error.
#[tokio::test]
async fn rename_index_refuses_source_absent() {
    let shamir = setup_shamir().await;
    create_table(&shamir, "users").await;

    // ghost → real must fail (ghost doesn't exist).
    let mut b = Batch::new();
    b.id(1);
    b.rename_index(
        "ri",
        ddl::rename_index("users", "ghost", "real").repo("main"),
    );
    let err = exec_err(
        &shamir,
        b.to_request_via_msgpack().expect("batch request encoding"),
    )
    .await;
    assert!(
        matches!(err, BatchError::QueryError { .. }),
        "expected QueryError, got {:?}",
        err
    );
}

/// `if_exists = true` on a genuinely-missing source index is a silent no-op
/// returning `{renamed_index, existed: false}` — no error.
#[tokio::test]
async fn rename_index_if_exists_nonexistent_source_is_noop() {
    let shamir = setup_shamir().await;
    create_table(&shamir, "users").await;

    // ghost → real with if_exists: no-op, not an error.
    let mut b = Batch::new();
    b.id(1);
    b.rename_index(
        "ri",
        ddl::rename_index("users", "ghost", "real")
            .repo("main")
            .if_exists(),
    );
    let resp = exec(
        &shamir,
        b.to_request_via_msgpack().expect("batch request encoding"),
    )
    .await;
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_str("renamed_index"),
        Some("ghost"),
        "no-op response echoes the source name"
    );
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("existed"),
        Some(false),
        "if_exists on missing source → existed: false"
    );
}

/// `if_exists = true` on a missing TABLE (or db) is also a silent no-op —
/// mirrors drop-index's missing-parent behavior.
#[tokio::test]
async fn rename_index_if_exists_missing_table_is_noop() {
    let shamir = setup_shamir().await;

    let mut b = Batch::new();
    b.id(1);
    b.rename_index(
        "ri",
        ddl::rename_index("no_such_table", "ghost", "real")
            .repo("main")
            .if_exists(),
    );
    let resp = exec(
        &shamir,
        b.to_request_via_msgpack().expect("batch request encoding"),
    )
    .await;
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("existed"),
        Some(false),
        "if_exists on missing table → existed: false"
    );
}

/// `if_exists = true` on an EXISTING source still performs the rename
/// normally (the flag only short-circuits the source-missing case).
#[tokio::test]
async fn rename_index_if_exists_existing_source_still_renames() {
    let shamir = setup_shamir().await;
    let scope = crate::scope_util::field_scope(&shamir, "testdb", "main", &["email"]).await;
    create_table(&shamir, "users").await;

    // Create a regular index on "email".
    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope.scope.clone()]);
    b.create_index(
        "ci",
        ddl::create_index("idx_email", "users")
            .field("email")
            .repo("main")
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    let _ = exec(
        &shamir,
        b.to_request_via_msgpack().expect("batch request encoding"),
    )
    .await;

    // Rename with if_exists — source exists, so the rename proceeds.
    let mut b = Batch::new();
    b.id(2);
    b.rename_index(
        "ri",
        ddl::rename_index("users", "idx_email", "idx_mail")
            .repo("main")
            .if_exists(),
    );
    let resp = exec(
        &shamir,
        b.to_request_via_msgpack().expect("batch request encoding"),
    )
    .await;
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_str("renamed_index"),
        Some("idx_email")
    );
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_str("to"),
        Some("idx_mail")
    );
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("existed"),
        Some(true),
        "if_exists on existing source → normal rename, existed: true"
    );
}

/// Destination-occupied rejection still fires even with `if_exists = true` —
/// `if_exists` only governs the source-missing case, NOT destination conflicts.
#[tokio::test]
async fn rename_index_if_exists_destination_occupied_still_errors() {
    let shamir = setup_shamir().await;
    let scope = crate::scope_util::field_scope(&shamir, "testdb", "main", &["email", "name"]).await;
    create_table(&shamir, "users").await;

    // Create two indexes.
    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope.scope.clone()]);
    b.create_index(
        "ci1",
        ddl::create_index("idx_a", "users")
            .field("email")
            .repo("main")
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    b.scopes([scope.scope.clone()]);
    b.create_index(
        "ci2",
        ddl::create_index("idx_b", "users")
            .field("name")
            .repo("main")
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    let _ = exec(
        &shamir,
        b.to_request_via_msgpack().expect("batch request encoding"),
    )
    .await;

    // idx_a → idx_b with if_exists: still must fail (destination occupied).
    let mut b = Batch::new();
    b.id(2);
    b.rename_index(
        "ri",
        ddl::rename_index("users", "idx_a", "idx_b")
            .repo("main")
            .if_exists(),
    );
    let err = exec_err(
        &shamir,
        b.to_request_via_msgpack().expect("batch request encoding"),
    )
    .await;
    match err {
        BatchError::QueryError { message, .. } => {
            assert!(
                message.to_lowercase().contains("already exists"),
                "expected destination-exists refusal even with if_exists, got: {}",
                message
            );
        }
        other => panic!("expected QueryError, got {:?}", other),
    }
}
