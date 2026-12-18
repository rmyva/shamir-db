//! Structured error codes tests.

use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_types::access::Actor;

use crate::helpers::*;

// =====================================================================
// DDL S5: structured error codes
// =====================================================================

/// Create existing DB without if_not_exists -> code == "exists".
#[tokio::test]
async fn error_code_exists_create_db_duplicate() {
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.create_db("bootstrap").await.expect("create_db");
    shamir.create_db("dup_db").await.expect("create_db");

    let mut b = Batch::new();
    b.id(1);
    b.create_db("op", ddl::create_db("dup_db"));
    let req = b.to_request_via_msgpack().expect("batch request encoding");
    let err = shamir.execute("bootstrap", &req).await.unwrap_err();
    assert_eq!(
        err.code(),
        Some("exists"),
        "expected code 'exists', got: {:?} ({})",
        err.code(),
        err
    );
}

/// Create existing table without if_not_exists -> code == "exists".
#[tokio::test]
async fn error_code_exists_create_table_duplicate() {
    let db = setup_db().await;

    let mut b = Batch::new();
    b.id(1);
    b.create_table("op", ddl::create_table("users").repo("main"));
    let req = b.to_request_via_msgpack().expect("batch request encoding");
    let err = db.execute("testdb", &req).await.unwrap_err();
    assert_eq!(
        err.code(),
        Some("exists"),
        "expected code 'exists', got: {:?} ({})",
        err.code(),
        err
    );
}

/// Create existing repo without if_not_exists -> code == "exists".
#[tokio::test]
async fn error_code_exists_create_repo_duplicate() {
    let db = setup_db().await;

    let mut b = Batch::new();
    b.id(1);
    b.create_repo("op", ddl::create_repo("main").engine("in_memory"));
    let req = b.to_request_via_msgpack().expect("batch request encoding");
    let err = db.execute("testdb", &req).await.unwrap_err();
    assert_eq!(
        err.code(),
        Some("exists"),
        "expected code 'exists', got: {:?} ({})",
        err.code(),
        err
    );
}

/// Drop non-empty DB without cascade -> code == "still_referenced".
#[tokio::test]
async fn error_code_still_referenced_drop_db() {
    let db = setup_db().await;

    let mut b = Batch::new();
    b.id(1);
    b.drop_db(
        "op",
        ddl::drop_db("testdb")
            .hmac("dummy")
            .build()
            .expect("build drop_db"),
    );
    let req = b.to_request_via_msgpack().expect("batch request encoding");
    let err = db.execute("testdb", &req).await.unwrap_err();
    assert_eq!(
        err.code(),
        Some("still_referenced"),
        "expected code 'still_referenced', got: {:?} ({})",
        err.code(),
        err
    );
}

/// Drop non-empty repo without cascade -> code == "still_referenced".
#[tokio::test]
async fn error_code_still_referenced_drop_repo() {
    let db = setup_db().await;

    let mut b = Batch::new();
    b.id(1);
    b.drop_repo(
        "op",
        ddl::drop_repo("main")
            .hmac("dummy")
            .build()
            .expect("build drop_repo"),
    );
    let req = b.to_request_via_msgpack().expect("batch request encoding");
    let err = db.execute("testdb", &req).await.unwrap_err();
    assert_eq!(
        err.code(),
        Some("still_referenced"),
        "expected code 'still_referenced', got: {:?} ({})",
        err.code(),
        err
    );
}

/// DDL op by unprivileged user -> code == "access_denied".
#[tokio::test]
async fn error_code_access_denied_ddl() {
    let db = setup_db().await;

    // Restrict the database to owner-only.
    let mut b = Batch::new();
    b.id(1);
    let chown_h = b.chown(
        "chown",
        ddl::chown(ddl::res::database("testdb"), 1)
            .hmac("dummy")
            .build()
            .expect("build chown"),
    );
    let chmod_h = b.chmod(
        "chmod",
        ddl::chmod(ddl::res::database("testdb"), 0o700)
            .hmac("dummy")
            .build()
            .expect("build chmod"),
    );
    b.after(&chmod_h, &chown_h);
    let chmod_req = b.to_request_via_msgpack().expect("batch request encoding");
    db.execute("testdb", &chmod_req).await.unwrap();

    // Non-owner user tries to create a table (needs traversal through db).
    let user_actor = Actor::User(999);
    let mut b = Batch::new();
    b.id(2);
    b.create_table("op", ddl::create_table("forbidden_table").repo("main"));
    let req = b.to_request_via_msgpack().expect("batch request encoding");
    let err = db.execute_as(user_actor, "testdb", &req).await.unwrap_err();
    assert_eq!(
        err.code(),
        Some("access_denied"),
        "expected code 'access_denied', got: {:?} ({})",
        err.code(),
        err
    );
}

/// GrantRole for non-existent user -> code == "not_found". Task #559:
/// grant_role now routes through `UserAdminPort`; without a port installed
/// it returns `not_supported` (not `not_found`), so this test now asserts
/// the `not_supported` cutover behavior.
#[tokio::test]
async fn error_code_not_found_grant_role_user() {
    let db = setup_db().await;

    // Grant to a non-existent user. With no UserAdminPort installed (the
    // shamir-db test setup), the op returns not_supported after the
    // Manage(Root) authorization gate passes for Actor::System.
    let mut b = Batch::new();
    b.id(1);
    b.grant_role(
        "op",
        ddl::grant_role("testrole", "ghost_user")
            .hmac("dummy")
            .build()
            .expect("build grant_role"),
    );
    let req = b.to_request_via_msgpack().expect("batch request encoding");
    let err = db.execute("testdb", &req).await.unwrap_err();
    assert_eq!(
        err.code(),
        Some("not_supported"),
        "expected code 'not_supported' (no port installed), got: {:?} ({})",
        err.code(),
        err
    );
}

/// Create existing index without if_not_exists -> code == "exists".
#[tokio::test]
async fn error_code_exists_create_index_duplicate() {
    let db = setup_db().await;
    let scope = crate::helpers::field_scope(&db, "testdb", "main", &["name"]).await;

    // Create an index.
    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope.scope.clone()]);
    b.create_index(
        "op",
        ddl::create_index("idx_name", "users")
            .repo("main")
            .fields(vec![vec!["name".to_string()]])
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    let req = b.to_request_via_msgpack().expect("batch request encoding");
    db.execute("testdb", &req).await.unwrap();

    // Try to create the same index again.
    let err = db.execute("testdb", &req).await.unwrap_err();
    assert_eq!(
        err.code(),
        Some("exists"),
        "expected code 'exists', got: {:?} ({})",
        err.code(),
        err
    );
}
