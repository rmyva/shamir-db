//! Migration lifecycle tests driven through `ShamirDb::execute` (the
//! `execute()`-level view of Start/Status/Commit/Rollback and the
//! experimental-API gate). Split out of `tests/core/execute_tests.rs`: the
//! parent folder is at the 7-entry layout cap, so this file lives beside the
//! other migration tests and is `#[path]`-included from there.

use shamir_query_builder::batch::Batch;
use shamir_query_builder::write::{doc, insert, Doc};
use shamir_query_builder::Query;
use shamir_query_types::read::{OpSlot, QueryRecord};
use shamir_query_types::write::DVal;

use crate::engine::repo::repo_types::BoxRepoFactory;
use crate::engine::repo::RepoConfig;
use crate::engine::table::TableConfig;
use crate::ShamirDb;

use crate::shamir_db::dict_scope::{field_scope, RepoScope};

/// Resolver + wire scope for the fixture repo (FK1 numeric wire).
async fn repo_scope(shamir: &ShamirDb) -> RepoScope {
    field_scope(shamir, "testdb", "main", &["name"]).await
}

/// Numeric admin reply rows are `Result(DVal::Array(values), None)` — read
/// a member by its declaration index in the handler's `mpack!` order.
fn reply_str(record: &QueryRecord, index: usize) -> Option<String> {
    let QueryRecord::Result(DVal::Array(values), _) = record else {
        panic!("expected a numeric admin reply row, got {record:?}")
    };
    match values.get(index) {
        Some(DVal::String(v)) => Some(v.clone()),
        other => panic!("reply member {index} is not a string: {other:?}"),
    }
}

/// Read an integer member by its declaration index.
fn reply_i64(record: &QueryRecord, index: usize) -> Option<i64> {
    let QueryRecord::Result(DVal::Array(values), _) = record else {
        panic!("expected a numeric admin reply row, got {record:?}")
    };
    match values.get(index) {
        Some(DVal::Int(v)) => Some(*v),
        other => panic!("reply member {index} is not an integer: {other:?}"),
    }
}

async fn setup_shamir() -> ShamirDb {
    let shamir = ShamirDb::init_memory().await.unwrap();
    let db = shamir.create_db("testdb").await.expect("create_db");

    let repo_config = RepoConfig::new("main", BoxRepoFactory::in_memory())
        .add_table(TableConfig::new("users"))
        .add_table(TableConfig::new("orders"));

    db.add_repo(repo_config).await.unwrap();
    shamir
}

/// Two-field test row (keeps seed batches under the layout line budget).
#[allow(dead_code)]
fn doc2<A, B>(k1: &str, v1: A, k2: &str, v2: B) -> Doc
where
    A: Into<shamir_query_types::filter::FilterValue>,
    B: Into<shamir_query_types::filter::FilterValue>,
{
    doc().set(k1, v1).unwrap().set(k2, v2).unwrap()
}

// ============================================================================
// Migration ops -- Phase A stubs return "not yet implemented"
// ============================================================================
#[tokio::test]
async fn concurrent_migration_start_rejects_duplicate_source() {
    let shamir = setup_shamir().await;
    shamir.enable_experimental_migration_api();
    let make_request = |destination| {
        let mut batch = Batch::new();
        batch.id(1);
        batch
            .try_op(
                "mig",
                shamir_query_builder::ddl::start_migration("users", destination, "in_memory")
                    .hmac("x"),
            )
            .unwrap();
        batch.try_build().unwrap()
    };
    let a = make_request("cold_a");
    let b = make_request("cold_b");
    let (first, second) = tokio::join!(shamir.execute("testdb", &a), shamir.execute("testdb", &b));
    assert_ne!(first.is_ok(), second.is_ok());
}

#[tokio::test]
async fn migration_identity_is_database_scoped() {
    let shamir = setup_shamir().await;
    shamir.enable_experimental_migration_api();
    let second = shamir.create_db("otherdb").await.unwrap();
    second
        .add_repo(
            RepoConfig::new("main", BoxRepoFactory::in_memory())
                .add_table(TableConfig::new("users")),
        )
        .await
        .unwrap();
    let mut batch = Batch::new();
    batch.id(1);
    batch
        .try_op(
            "mig",
            shamir_query_builder::ddl::start_migration("users", "cold", "in_memory").hmac("x"),
        )
        .unwrap();
    let request = batch.try_build().unwrap();
    shamir.execute("testdb", &request).await.unwrap();
    shamir.execute("otherdb", &request).await.unwrap();
    assert!(shamir.execute("testdb", &request).await.is_err());
}

#[tokio::test]
async fn test_migration_lifecycle_in_memory() {
    use shamir_query_builder::ddl;

    let shamir = setup_shamir().await;
    let scope = repo_scope(&shamir).await;
    // F-5 (#795): the migration API is gated as experimental and disabled
    // by default; this test exercises the StartMigration success path, so
    // opt in (the shared setup_shamir() helper is intentionally NOT
    // modified — it's shared with CRUD tests and with the gate-off
    // rejection test below).
    shamir.enable_experimental_migration_api();

    // Seed some data
    let mut b = Batch::new();
    b.id(0);
    b.scopes([scope.scope.clone()]);
    b.op_silent(
        "s",
        insert("users")
            .row(doc().set("name", "Alice").unwrap())
            .row(doc().set("name", "Bob").unwrap())
            .row(doc().set("name", "Carol").unwrap())
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    let seed = b.try_build().unwrap();
    shamir.execute("testdb", &seed).await.unwrap();

    // Start migration: users from main -> cold (in_memory)
    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope.scope.clone()]);
    b.try_op(
        "mig",
        ddl::start_migration("users", "cold", "in_memory").hmac("x"),
    )
    .unwrap();
    let req = b.try_build().expect("batch request encoding");
    let resp = shamir.execute("testdb", &req).await.unwrap();
    let mig_result = &resp.results[&OpSlot(0)].records[0];
    // Declaration order: [migration_id, phase, table, src_repo, dst_repo,
    // dst_engine].
    assert_eq!(reply_str(mig_result, 1).as_deref(), Some("cutover_ready"));
    let migration_id = reply_str(mig_result, 0).unwrap();

    // Query status
    let mut b = Batch::new();
    b.id(2);
    b.scopes([scope.scope.clone()]);
    b.migration_status("s", ddl::migration_status(&migration_id));
    let status_req = b.try_build().unwrap();
    let status_resp = shamir.execute("testdb", &status_req).await.unwrap();
    let status = &status_resp.results[&OpSlot(0)].records[0];
    // Declaration order: [..., phase=1, ..., records_copied=8, shadow_lag=9].
    assert_eq!(reply_str(status, 1).as_deref(), Some("cutover_ready"));
    assert_eq!(reply_i64(status, 8), Some(3));

    // Commit
    let mut b = Batch::new();
    b.id(3);
    b.scopes([scope.scope.clone()]);
    b.try_op("c", ddl::commit_migration(&migration_id).hmac("x"))
        .expect("build op");
    let commit_req = b.try_build().expect("batch request encoding");
    let commit_resp = shamir.execute("testdb", &commit_req).await.unwrap();
    let commit = &commit_resp.results[&OpSlot(0)].records[0];
    // Declaration order: [migration_id, phase, tail_drained, src_records,
    // dst_records, records_copied].
    assert_eq!(reply_str(commit, 1).as_deref(), Some("committed"));
    assert_eq!(reply_i64(commit, 3), Some(3));
    assert_eq!(reply_i64(commit, 4), Some(3));

    // Read from the destination table
    let mut b = Batch::new();
    b.id(4);
    b.scopes([scope.scope.clone()]);
    b.try_query(
        "r",
        Query::with_repo("cold", "users").with_scope(scope.resolver.clone()),
    )
    .expect("query build");
    let read_req = b.try_build().unwrap();
    let read_resp = shamir.execute("testdb", &read_req).await.unwrap();
    assert_eq!(read_resp.results[&OpSlot(0)].records.len(), 3);
}
#[tokio::test]
async fn test_migration_rollback() {
    use shamir_query_builder::ddl;

    let shamir = setup_shamir().await;
    let scope = repo_scope(&shamir).await;
    // F-5 (#795): opt in to the experimental migration API — this test
    // exercises the StartMigration success path before rolling back.
    shamir.enable_experimental_migration_api();

    // Seed
    let mut b = Batch::new();
    b.id(0);
    b.scopes([scope.scope.clone()]);
    b.op_silent(
        "s",
        insert("users")
            .row(doc().set("name", "Alice").unwrap())
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    let seed = b.try_build().unwrap();
    shamir.execute("testdb", &seed).await.unwrap();

    // Start migration
    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope.scope.clone()]);
    b.try_op(
        "mig",
        ddl::start_migration("users", "rollback_dst", "in_memory").hmac("x"),
    )
    .unwrap();
    let req = b.try_build().expect("batch request encoding");
    let resp = shamir.execute("testdb", &req).await.unwrap();
    let migration_id = reply_str(&resp.results[&OpSlot(0)].records[0], 0).unwrap();

    // Rollback
    let mut b = Batch::new();
    b.id(2);
    b.scopes([scope.scope.clone()]);
    b.try_op("r", ddl::rollback_migration(&migration_id).hmac("x"))
        .expect("build op");
    let rb_req = b.try_build().expect("batch request encoding");
    let rb_resp = shamir.execute("testdb", &rb_req).await.unwrap();
    assert_eq!(
        reply_str(&rb_resp.results[&OpSlot(0)].records[0], 1).as_deref(),
        Some("rolled_back")
    );

    // Status should fail (migration removed)
    let mut b = Batch::new();
    b.id(3);
    b.scopes([scope.scope.clone()]);
    b.migration_status("s", ddl::migration_status(&migration_id));
    let status_req = b.try_build().unwrap();
    let status_err = shamir.execute("testdb", &status_req).await.unwrap_err();
    assert!(matches!(
        status_err,
        crate::query::batch::BatchError::QueryError { .. }
    ));
}
#[tokio::test]
async fn test_migration_unknown_id() {
    use shamir_query_builder::ddl;

    let shamir = setup_shamir().await;

    let mut b = Batch::new();
    b.id(1);
    b.try_op("c", ddl::commit_migration("nonexistent").hmac("x"))
        .expect("build op");
    let req = b.try_build().expect("batch request encoding");
    let err = shamir.execute("testdb", &req).await.unwrap_err();
    assert!(matches!(
        err,
        crate::query::batch::BatchError::QueryError { .. }
    ));
}
// ============================================================================
// F-5 (#795): the online migration API is gated as experimental, disabled
// by default. The next two tests pin the gate's on/off behavior at the
// execute() level (the index-preservation tests in
// `tests/migration_index2.rs` incidentally cover the ON path via their
// own setup; these two pin both transitions deliberately).
// ============================================================================

/// A fresh `ShamirDb` (no `enable_experimental_migration_api()` call)
/// must reject `StartMigration` with a structured `QueryError` whose
/// `code` is `experimental_feature_disabled` and whose message names the
/// opt-in method — not a panic, not a generic / unclassified error.
#[tokio::test]
async fn test_start_migration_rejected_without_experimental_opt_in() {
    use shamir_query_builder::ddl;

    let shamir = setup_shamir().await;
    // Deliberately do NOT call shamir.enable_experimental_migration_api().

    let mut b = Batch::new();
    b.id(1);
    b.try_op(
        "mig",
        ddl::start_migration("users", "cold", "in_memory").hmac("x"),
    )
    .unwrap();
    let req = b.try_build().expect("batch request encoding");
    let err = shamir.execute("testdb", &req).await.unwrap_err();

    // Structured error with the specific code, NOT a generic QueryError.
    match err {
        crate::query::batch::BatchError::QueryError { code, message, .. } => {
            assert_eq!(
                code.as_deref(),
                Some("experimental_feature_disabled"),
                "expected experimental_feature_disabled code, got code={code:?}, msg={message}"
            );
            // The message must tell the caller exactly what to do and why.
            assert!(
                message.contains("enable_experimental_migration_api"),
                "message must name the opt-in method; got: {message}"
            );
        }
        other => panic!("expected QueryError, got {other:?}"),
    }

    // Sanity: no migration was started (the gate short-circuits before any
    // state is touched). The destination repo must not have been created.
    let db = shamir.get_db("testdb").expect("testdb exists");
    assert!(
        !db.has_repo("cold"),
        "the experimental gate must short-circuit before the dst repo is created"
    );
    assert!(
        shamir.active_migrations().is_empty(),
        "no MigrationCoordinator should be registered when the gate rejects"
    );
}

/// After `enable_experimental_migration_api()` the same `StartMigration`
/// op proceeds normally (returns `cutover_ready`). This is the dedicated
/// ON-path counterpart to the test above.
#[tokio::test]
async fn test_start_migration_succeeds_after_experimental_opt_in() {
    use shamir_query_builder::ddl;

    let shamir = setup_shamir().await;
    let scope = repo_scope(&shamir).await;
    shamir.enable_experimental_migration_api();

    // Seed one row so the source table exists and is non-empty.
    let mut b = Batch::new();
    b.id(0);
    b.scopes([scope.scope.clone()]);
    b.op_silent(
        "s",
        insert("users")
            .row(doc().set("name", "Alice").unwrap())
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    shamir
        .execute("testdb", &b.try_build().unwrap())
        .await
        .unwrap();

    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope.scope.clone()]);
    b.try_op(
        "mig",
        ddl::start_migration("users", "cold", "in_memory").hmac("x"),
    )
    .unwrap();
    let resp = shamir
        .execute("testdb", &b.try_build().unwrap())
        .await
        .expect("StartMigration must succeed after enable_experimental_migration_api()");
    let mig = &resp.results[&OpSlot(0)].records[0];
    assert_eq!(reply_str(mig, 1).as_deref(), Some("cutover_ready"));
    assert!(
        shamir
            .active_migrations()
            .iter()
            .any(|e| e.value().targets_table("main", "users")),
        "a MigrationCoordinator targeting main/users must be registered after a successful StartMigration"
    );
}

#[tokio::test]
async fn start_migration_unknown_source_repo_is_typed_unknown_repo() {
    let shamir = setup_shamir().await;
    shamir.enable_experimental_migration_api();
    let mut b = Batch::new();
    b.id(1);
    b.try_op(
        "mig",
        shamir_query_builder::ddl::start_migration("users", "cold", "in_memory")
            .repo("missing_repo")
            .hmac("x"),
    )
    .unwrap();
    let request = b.try_build().expect("batch request encoding");
    let err = shamir.execute("testdb", &request).await.unwrap_err();
    match err {
        crate::query::batch::BatchError::QueryError { code, message, .. } => {
            assert_eq!(
                code.as_deref(),
                Some("unknown_repo"),
                "missing migration source repo must be typed unknown_repo: {message}"
            );
        }
        other => panic!("expected QueryError, got {other:?}"),
    }
}

#[tokio::test]
async fn start_migration_existing_destination_repo_is_typed_exists() {
    let shamir = setup_shamir().await;
    shamir.enable_experimental_migration_api();
    let mut b = Batch::new();
    b.id(1);
    b.try_op(
        "mig",
        shamir_query_builder::ddl::start_migration("users", "main", "in_memory").hmac("x"),
    )
    .unwrap();
    let request = b.try_build().expect("batch request encoding");
    let err = shamir.execute("testdb", &request).await.unwrap_err();
    match err {
        crate::query::batch::BatchError::QueryError { code, message, .. } => {
            assert_eq!(
                code.as_deref(),
                Some("exists"),
                "existing migration destination repo must be typed exists: {message}"
            );
        }
        other => panic!("expected QueryError, got {other:?}"),
    }
}
