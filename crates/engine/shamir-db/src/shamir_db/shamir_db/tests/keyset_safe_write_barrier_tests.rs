//! F-37 (#845, P0) — `keyset_safe` activation write-barrier tests (lib scope).
//!
//! These exercise the REAL `ShamirDb::execute` schema DDL path
//! (`SetTableSchema` / `AddSchemaRule`) — the same entry point a client request
//! uses — and prove two things:
//!
//! 1. **Regression (non-racing case):** a `SetTableSchema` (and
//!    `AddSchemaRule`) DDL on a genuinely EMPTY table still stamps
//!    `keyset_safe = true` onto a new/type-changed rule exactly as before
//!    F-37 — no functional regression to the already-correct non-racing path.
//!    (No pre-existing F-17 test covered this: `declarative_schema_stamping_e2e`
//!    is `created_at`/`updated_at` stamping, not `keyset_safe`;
//!    `schema_rollback_tests` uses `keyset_safe: false` literals and never
//!    exercises the empty-table proof through the real DDL handler. Confirmed
//!    by grepping `crates/engine/shamir-db` for `keyset_safe`.)
//!
//! 2. **Barrier engagement:** the DDL genuinely acquires the table's shared
//!    `unique_write_lock` (the SAME lock the non-tx writer path takes when
//!    `needs_write_barrier()` is true). Held externally, a `SetTableSchema`
//!    DDL BLOCKS until the lock is released — proving the F-37 wiring engages
//!    the write barrier the engine-level test
//!    (`table::tests::schema_activation_barrier_tests`) proved serializes
//!    writers. By composition: during the DDL's count→persist→activate window
//!    the barrier flag is up + the lock is held → a concurrent INSERT blocks
//!    on the lock.
//!
//! The mechanical "writer blocks while the barrier flag is up" proof lives at
//! the engine level, where the primitive (`needs_write_barrier()` +
//! `schema_activation_barrier`) lives; these tests prove the DDL path above it
//! actually drives that primitive.

use shamir_query_types::read::receipts::{
    SchemaGetReceipt, SchemaMutationReceipt, SchemaReceiptDto, TypedReplyDto,
};
use shamir_query_types::read::OpSlot;
use std::time::Duration;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::{doc, write::insert};

use crate::engine::repo::repo_types::BoxRepoFactory;
use crate::engine::repo::RepoConfig;
use crate::engine::table::TableConfig;
use crate::query::batch::BatchRequest;
use crate::ShamirDb;

use crate::shamir_db::dict_scope::field_scope;

// ── helpers ──────────────────────────────────────────────────────────────

/// In-memory ShamirDb with a single empty table `testdb/main/users`.
async fn setup() -> ShamirDb {
    let db = ShamirDb::init_memory().await.unwrap();
    db.create_db("testdb").await.expect("create_db");
    let repo_config =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("users"));
    db.add_repo("testdb", repo_config).await.unwrap();
    db
}

/// Run a `set_table_schema` DDL (one string rule on `email`) and return the
/// typed schema mutation receipt. The success reply is now
/// `TypedReplyDto::SchemaReceipt(SchemaReceiptDto::Mutation { operation_tag: 52, receipt })`.
async fn exec_set_schema(db: &ShamirDb) -> SchemaMutationReceipt {
    let scope = field_scope(db, "testdb", "main", &["email"]).await;
    let rules: Vec<_> = vec![ddl::field(["email"])
        .string()
        .required()
        .build(scope.resolver.as_ref())
        .unwrap()];
    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope.scope.clone()]);
    b.set_table_schema("ss", ddl::set_table_schema("users").rules(rules));
    let resp = db
        .execute("testdb", &b.try_build().expect("batch request encoding"))
        .await
        .expect("set_table_schema should succeed");
    match &resp.results[&OpSlot(0)].records[0] {
        shamir_query_types::read::QueryRecord::TypedReply(dto) => match &**dto {
            TypedReplyDto::SchemaReceipt(SchemaReceiptDto::Mutation { receipt, .. }) => {
                receipt.clone()
            }
            other => panic!("expected the set-table-schema typed mutation receipt, got: {other:?}"),
        },
        other => panic!("expected the set-table-schema typed mutation receipt, got: {other:?}"),
    }
}

/// The wire `GetTableSchema` reply is now a typed GET receipt: assert it
/// succeeds and that the (single) rule carries `keyset_safe == true`.
async fn assert_get_table_schema_shows_keyset_safe(db: &ShamirDb) -> SchemaGetReceipt {
    let mut b = Batch::new();
    b.id(1);
    b.get_table_schema("gs", ddl::get_table_schema("users"));
    let resp = db
        .execute("testdb", &b.try_build().expect("batch request encoding"))
        .await
        .expect("get_table_schema must succeed with a typed receipt");
    match &resp.results[&OpSlot(0)].records[0] {
        shamir_query_types::read::QueryRecord::TypedReply(dto) => match &**dto {
            TypedReplyDto::SchemaReceipt(SchemaReceiptDto::Get(receipt)) => {
                assert_eq!(
                    receipt.schema.len(),
                    1,
                    "expected exactly one declared rule, got: {:?}",
                    receipt.schema
                );
                assert!(
                    receipt.schema[0].keyset_safe,
                    "the bound rule must carry keyset_safe = true"
                );
                receipt.clone()
            }
            other => panic!("expected the get-table-schema typed GET receipt, got: {other:?}"),
        },
        other => panic!("expected the get-table-schema typed GET receipt, got: {other:?}"),
    }
}

/// Read the persisted `keyset_safe` flag of the first rule straight from the
/// system-store catalogue (the wire introspection op refuses its map payload).
async fn catalogue_first_rule_keyset_safe(db: &ShamirDb) -> Option<bool> {
    let rec = db
        .system_store()
        .load_table_record("testdb", "main", "users")
        .await
        .unwrap()
        .expect("users catalogue row");
    let schema = rec.get("schema").expect("schema section");
    let first = schema.as_array()?.first()?.clone();
    first.get("keyset_safe").and_then(|v| v.as_bool())
}

/// Build a `set_table_schema` request for one string rule on `email`.
async fn set_schema_request(db: &ShamirDb) -> BatchRequest {
    let scope = field_scope(db, "testdb", "main", &["email"]).await;
    let rules: Vec<_> = vec![ddl::field(["email"])
        .string()
        .required()
        .build(scope.resolver.as_ref())
        .unwrap()];
    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope.scope.clone()]);
    b.set_table_schema("ss", ddl::set_table_schema("users").rules(rules));
    b.try_build().expect("batch request encoding")
}

// ═══════════════════════════════════════════════════════════════════════
// 1. Regression: DDL on a genuinely empty table stamps keyset_safe = true
//    (the non-racing case, unchanged by F-37).
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn keyset_safe_true_for_empty_table_after_set_table_schema() {
    let db = setup().await;

    // Table is genuinely empty: no rows yet.
    let users = db.get_table("testdb", "main", "users").await.unwrap();
    assert_eq!(
        users.counter_for_test().get().await.unwrap(),
        0,
        "precondition: empty table"
    );

    let r = exec_set_schema(&db).await;
    assert_eq!(r.ok, Some(Some(true)), "set_table_schema must report ok");

    // The new string rule on `email` must carry keyset_safe = true: the table
    // was empty at bind time, so the count()==0 proof holds.
    let get = assert_get_table_schema_shows_keyset_safe(&db).await;
    assert_eq!(get.table, "users");
    assert_eq!(get.repo, "main");
    assert_eq!(
        catalogue_first_rule_keyset_safe(&db).await,
        Some(true),
        "F-17/F-37: a new rule bound on an empty table must be keyset_safe = true \
         (no regression to the non-racing proof path)"
    );
}

/// AddSchemaRule shares `stamp_keyset_safe`'s count-based proof and therefore
/// F-37's barrier fix. Regression: adding a NEW rule to an empty table also
/// stamps `keyset_safe = true`.
#[tokio::test]
async fn keyset_safe_true_for_empty_table_after_add_schema_rule() {
    let db = setup().await;
    let users = db.get_table("testdb", "main", "users").await.unwrap();
    assert_eq!(users.counter_for_test().get().await.unwrap(), 0);

    // Add a single rule via add_schema_rule.
    let scope = field_scope(&db, "testdb", "main", &["name"]).await;
    let rule = ddl::field(["name"])
        .string()
        .required()
        .build(scope.resolver.as_ref())
        .unwrap();
    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope.scope.clone()]);
    b.try_add_schema_rule(
        "asr",
        ddl::add_schema_rule("users").rule(rule),
        scope.resolver.as_ref(),
    )
    .unwrap();
    db.execute("testdb", &b.try_build().expect("batch request encoding"))
        .await
        .expect("add_schema_rule should succeed");

    assert_get_table_schema_shows_keyset_safe(&db).await;
    assert_eq!(
        catalogue_first_rule_keyset_safe(&db).await,
        Some(true),
        "AddSchemaRule's shared stamp_keyset_safe proof must stamp keyset_safe = true \
         for a new rule on an empty table"
    );
}

// ═══════════════════════════════════════════════════════════════════════
// 2. Barrier engagement: the SetTableSchema DDL acquires unique_write_lock.
//
// Determinism: the test pre-acquires the table's `unique_write_lock` (the SAME
// Arc the DDL's `begin_schema_activation_barrier` locks — `TableManager::clone`
// Arc-shares it), spawns the DDL, and asserts it BLOCKS (it is parked inside
// `begin_schema_activation_barrier` on `unique_write_lock().lock_owned().await`).
// Releasing the lock lets the DDL proceed and stamp keyset_safe = true. This is
// the sibling of `create_index_v2_acquires_write_barrier` (engine) applied to
// the schema DDL — proving the DDL engages the barrier the engine-level test
// proved serializes writers.
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn set_table_schema_ddl_acquires_unique_write_barrier() {
    let db = setup().await;

    // Pre-acquire the table's unique_write_lock — the exact lock the F-37 DDL
    // path takes inside begin_schema_activation_barrier.
    let users = db.get_table("testdb", "main", "users").await.unwrap();
    let held = users.unique_write_lock_for_test().lock_owned().await;

    // Spawn the DDL; it must block acquiring the lock we hold.
    let db_ddl = db.clone();
    let ddl_task = tokio::spawn(async move {
        let request = set_schema_request(&db_ddl).await;
        db_ddl.execute("testdb", &request).await
    });

    // Give the spawned DDL time to dispatch through execute_batch and reach the
    // lock acquisition in begin_schema_activation_barrier. Robust: the DDL
    // structurally cannot complete while we hold the lock (mirrors the engine
    // sibling test's is_finished() probe).
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(
        !ddl_task.is_finished(),
        "F-37: set_table_schema must BLOCK on unique_write_lock held externally — \
         proving the DDL engages the schema-activation write barrier (pre-fix it \
         would complete immediately, proving the keyset_safe count-proof race \
         window was open)"
    );

    // Release the lock — the DDL acquires it, raises the barrier, runs the
    // count→persist→activate sequence, and stamps keyset_safe.
    drop(held);
    ddl_task
        .await
        .unwrap()
        .expect("set_table_schema must complete once the lock is released");

    // The non-racing proof still held: empty table → keyset_safe = true.
    assert_get_table_schema_shows_keyset_safe(&db).await;
    assert_eq!(
        catalogue_first_rule_keyset_safe(&db).await,
        Some(true),
        "after the barrier releases, the DDL must still stamp keyset_safe = true \
         for the empty table"
    );
}

// ═══════════════════════════════════════════════════════════════════════
// The emptiness proof reads the records: a counter that claims zero (a
// restart used to leave it so) proves nothing.
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn keyset_safe_false_when_the_counter_claims_an_occupied_table_is_empty() {
    let db = setup().await;
    let scope = field_scope(&db, "testdb", "main", &["email"]).await;
    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope.scope.clone()]);
    let row = insert("users").row(doc! { "email" => "a@b.c" });
    b.insert("ins", row.build(&*scope.resolver).unwrap());
    db.execute("testdb", &b.try_build().expect("batch request encoding"))
        .await
        .expect("insert one row");

    let users = db.get_table("testdb", "main", "users").await.unwrap();
    users.counter_for_test().set_to(0).await.unwrap();

    exec_set_schema(&db).await;
    assert_ne!(
        catalogue_first_rule_keyset_safe(&db).await,
        Some(true),
        "an occupied table must not earn the empty-table proof"
    );
}
