//! End-to-end test for `DescribeTable` (Phase E.6).
//!
//! Creates a table with a schema, an index, and custom retention, then runs
//! `describe_table` and asserts every section is present and correct.

use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::ddl::Retention;
use shamir_query_types::read::OpSlot;

use crate::scope_util::field_scope;

// ═══════════════════════════════════════════════════════════════════════
// Helpers
// ═══════════════════════════════════════════════════════════════════════

/// Execute a batch and return the response.
async fn exec(db: &ShamirDb, db_name: &str, batch: &Batch) -> shamir_db::query::BatchResponse {
    db.execute(db_name, &batch.try_build().expect("batch request encoding"))
        .await
        .expect("batch should succeed")
}

fn set_retention_ok(resp: &shamir_db::query::BatchResponse, slot: u64) -> Option<bool> {
    crate::admin_bool::admin_get_bool(&resp.results[&OpSlot(slot)].records[0], 2)
}

// ═══════════════════════════════════════════════════════════════════════
// Test: describe_table returns all sections
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn describe_table_returns_all_sections() {
    let db = ShamirDb::init_memory().await.unwrap();
    db.create_db("testdb").await.expect("create_db");

    // 1. Create repo + table.
    let mut b = Batch::new();
    b.id(1);
    b.create_repo("cr", ddl::create_repo("main").tables(["users"]));
    let resp = exec(&db, "testdb", &b).await;
    assert!(resp.results.contains_key(&OpSlot(0)));

    // 2. Set retention to "keep all" (default Retention = Forever = all None).
    let mut b = Batch::new();
    b.id(2);
    b.set_retention(
        "ret",
        ddl::set_retention("users", Retention::default())
            .hmac("direct-db-test")
            .build()
            .unwrap(),
    );
    let resp = exec(&db, "testdb", &b).await;
    assert_eq!(set_retention_ok(&resp, 0), Some(true));

    // 3. Create a unique index on "email".
    let scope = field_scope(&db, "testdb", "main", &["email"]).await;
    let mut b = Batch::new();
    b.id(3);
    b.scopes([scope.scope.clone()]);
    b.create_index(
        "idx",
        ddl::create_index("email_idx", "users")
            .field("email")
            .unique()
            .build(scope.resolver.as_ref())
            .expect("build create_index"),
    );
    let resp = exec(&db, "testdb", &b).await;
    assert!(resp.results.contains_key(&OpSlot(0)));

    // 4. Set schema (email: string, required). This auto-binds a schema
    //    validator to the table.
    let mut b = Batch::new();
    b.id(4);
    b.set_table_schema(
        "sch",
        ddl::set_table_schema("users").rules([ddl::field(["email"])
            .string()
            .required()
            .build(scope.resolver.as_ref())
            .expect("build field rule")]),
    );
    let resp = exec(&db, "testdb", &b).await;
    let r = crate::record_names::schema_mutation_receipt(&resp.results[&OpSlot(0)].records[0]);
    assert_eq!(crate::record_names::mutation_ok(&r), Some(true));

    // ═══════════════════════════════════════════════════════════════
    // DESCRIBE
    // ═══════════════════════════════════════════════════════════════

    let mut b = Batch::new();
    b.id(10);
    b.describe_table("desc", ddl::describe_table("users"));
    let resp = exec(&db, "testdb", &b).await;
    let d = crate::record_names::describe_table_receipt(&resp.results[&OpSlot(0)].records[0]);

    // ── describe_table / repo ────────────────────────────────────
    assert_eq!(d.table, "users");
    assert_eq!(d.repo, "main");

    // ── schema ───────────────────────────────────────────────────
    assert!(!d.schema.is_empty(), "schema should have rules");
    // The first rule should have path=["email"], type="string".
    let scope = field_scope(&db, "testdb", "main", &["email"]).await;
    let email_id = scope
        .resolver
        .field("email")
        .expect("fixture scope field id");
    let first = &d.schema[0];
    assert_eq!(first.path.segments(), &[email_id]);
    assert_eq!(first.r#type, "string");
    assert_eq!(first.constraints.required, Some(true));

    // schema_version > 0
    assert!(d.schema_version > 0);

    // ── indexes ──────────────────────────────────────────────────
    assert!(!d.indexes.is_empty(), "should have at least one index");
    // Find the email_idx by name.
    assert!(
        d.indexes.iter().any(|i| i.name == "email_idx"),
        "email_idx not found in indexes"
    );

    // ── validators ───────────────────────────────────────────────
    // The schema validator is auto-bound by set_table_schema.
    assert!(
        !d.validators.is_empty(),
        "expected at least 1 validator (schema), got 0"
    );

    // ── retention ────────────────────────────────────────────────
    assert!(
        d.retention.is_some(),
        "retention should not be absent after set_retention"
    );
    // keep_all (Forever) = all None, so max_count should be None. The
    // retention producer always emits Some (never omitted), so flatten the
    // double option and fail loudly if the member were ever dropped.
    let retention = d
        .retention
        .flatten()
        .expect("retention member missing after set_retention");
    assert!(retention.max_count.is_none());

    // ── access meta ──────────────────────────────────────────────
    assert!(d.owner.is_some(), "owner section missing");
    assert!(d.mode.is_some(), "mode section missing");
}
