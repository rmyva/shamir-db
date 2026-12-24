//! Phase ②.4c — DEFAULT stamp-enforcement e2e tests.
//!
//! Exercises the REAL DDL execution path: create table, set schema with a
//! `default` rule, insert rows with / without / explicit-null on the default
//! field, and verify the stamp fires correctly (absent → default, explicit
//! value preserved, explicit NULL preserved, required+default passes,
//! replay-idempotent via durable reopen, no-default behaves as before).
//!
//! ## Invariant (DDL-EVOLUTION-PLAN §②.4a — variant B)
//!
//! Literal-default replay-safe by construction: the stamp fires ONLY for an
//! ABSENT field. After the first write the field is present (carrying the
//! stamped default), so reload/replay never re-stamps. Explicit values
//! (including explicit `Null`) are NEVER overwritten. Only INSERT (not
//! UPDATE) — the upsert-update branch is untouched.

use crate::wait_released::wait_released;
use shamir_db::shamir_db::SystemStoreConfig;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;

use crate::record_names::{record_field_names, row_field};
use crate::record_util::record_doc;
use crate::scope_util::field_scope;
use shamir_query_builder::ddl;
use shamir_query_builder::write::{doc, insert, upsert};
use shamir_query_builder::Query;
use shamir_query_types::read::OpSlot;
use shamir_types::mpack;
use shamir_types::types::value::QueryValue;

// ═══════════════════════════════════════════════════════════════════════
// Helpers (mirrors declarative_schema_unique_e2e.rs)
// ═══════════════════════════════════════════════════════════════════════

/// Reopens once the dropped instance has released its stores.
async fn reopen_durable(sys_path: std::path::PathBuf) -> ShamirDb {
    wait_released(&sys_path).await;
    ShamirDb::init(SystemStoreConfig::Fjall(sys_path))
        .await
        .expect("reopen the system store")
}

/// Execute a `set_table_schema` DDL op and return the response result map.
async fn exec_set_schema(
    db: &ShamirDb,
    db_name: &str,
    alias: &str,
    table: &str,
    rules: Vec<ddl::FieldBuilder>,
    expected_version: Option<u64>,
    rule_fields: &[&str],
) -> Result<crate::record_names::SchemaMutationReceipt, String> {
    let scope = field_scope(db, db_name, "main", rule_fields).await;
    let rules: Vec<_> = rules
        .into_iter()
        .map(|b| b.build(scope.resolver.as_ref()).expect("build field rule"))
        .collect();
    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope.scope.clone()]);
    let mut builder = ddl::set_table_schema(table).rules(rules);
    if let Some(v) = expected_version {
        builder = builder.expected_version(v);
    }
    b.set_table_schema(alias, builder);
    let resp = db
        .execute(db_name, &b.try_build().expect("batch request encoding"))
        .await
        .map_err(|e| e.to_string())?;
    Ok(crate::record_names::schema_mutation_receipt(
        &resp.results[&OpSlot(0)].records[0],
    ))
}

/// Insert a record on the **autocommit** (non-transactional) batch path.
async fn try_insert_autocommit(
    db: &ShamirDb,
    db_name: &str,
    table: &str,
    record: QueryValue,
) -> Result<(), String> {
    let mut b = Batch::new();
    b.id(1);
    let ins_scope = field_scope(db, db_name, "main", &record_field_names(&record)).await;
    b.scopes([ins_scope.scope.clone()]);
    b.try_insert(
        "ins",
        insert(table).row(record_doc(&record, ins_scope.resolver.as_ref())),
        ins_scope.resolver.as_ref(),
    )
    .unwrap();
    db.execute(db_name, &b.try_build().expect("batch request encoding"))
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Read all rows from a table (numeric read rows; compare fields through
/// `crate::record_names::row_field` with a resolver-issued field id).
async fn read_all(
    db: &ShamirDb,
    db_name: &str,
    table: &str,
) -> Vec<shamir_query_types::read::QueryRecord> {
    let mut b = Batch::new();
    b.id(1);
    let rd_scope = field_scope(db, db_name, "main", &[]).await;
    b.scopes([rd_scope.scope.clone()]);
    b.query("all", Query::from(table).unwrap_build());
    let resp = db
        .execute(db_name, &b.try_build().expect("batch request encoding"))
        .await
        .map_err(|e| e.to_string())
        .unwrap();
    resp.results[&OpSlot(0)].records.clone()
}

/// Helper: set up db + repo with a `users` table (no index needed for default).
async fn setup() -> ShamirDb {
    let db = ShamirDb::init_memory().await.unwrap();
    db.create_db("testdb").await.expect("create_db");
    let mut b = Batch::new();
    b.id(1);
    b.create_repo("cr", ddl::create_repo("main").tables(["users"]));
    db.execute("testdb", &b.try_build().expect("batch request encoding"))
        .await
        .unwrap();
    db
}

// ═══════════════════════════════════════════════════════════════════════
// Test 1: default on insert — absent field → default value
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn default_stamps_absent_field_on_insert() {
    let db = setup().await;

    // Schema: status has a default "active"; name required.
    let result = exec_set_schema(
        &db,
        "testdb",
        "ss",
        "users",
        vec![
            ddl::field(["name"]).string().required(),
            ddl::field(["status"]).string().default(mpack!("active")),
        ],
        None,
        &["name", "status"],
    )
    .await;
    assert!(
        result.is_ok(),
        "set_table_schema with default should succeed: {:?}",
        result.err()
    );

    // Insert WITHOUT status → stamp should fill "active".
    let ok = try_insert_autocommit(
        &db,
        "testdb",
        "users",
        mpack!({
            "name": "Alice"
        }),
    )
    .await;
    assert!(ok.is_ok(), "insert without default field: {:?}", ok.err());

    let rows = read_all(&db, "testdb", "users").await;
    assert_eq!(rows.len(), 1);
    let rs = field_scope(&db, "testdb", "main", &["name", "status"]).await;
    let id = |n: &str| rs.resolver.field(n).unwrap();
    assert_eq!(row_field(&rows[0], id("name")), Some(mpack!("Alice")));
    assert_eq!(
        row_field(&rows[0], id("status")),
        Some(mpack!("active")),
        "absent field should be stamped with default 'active'"
    );
}

// ═══════════════════════════════════════════════════════════════════════
// Test 2: explicit value NOT overwritten
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn default_does_not_override_explicit_value() {
    let db = setup().await;

    let result = exec_set_schema(
        &db,
        "testdb",
        "ss",
        "users",
        vec![
            ddl::field(["name"]).string().required(),
            ddl::field(["status"]).string().default(mpack!("active")),
        ],
        None,
        &["name", "status"],
    )
    .await;
    assert!(result.is_ok());

    // Insert WITH explicit status="pending" → default must NOT override.
    let ok = try_insert_autocommit(
        &db,
        "testdb",
        "users",
        mpack!({
            "name": "Bob",
            "status": "pending"
        }),
    )
    .await;
    assert!(ok.is_ok(), "insert with explicit value: {:?}", ok.err());

    let rows = read_all(&db, "testdb", "users").await;
    assert_eq!(rows.len(), 1);
    let rs = field_scope(&db, "testdb", "main", &["status"]).await;
    assert_eq!(
        row_field(&rows[0], rs.resolver.field("status").unwrap()),
        Some(mpack!("pending")),
        "explicit value must NOT be overridden by default"
    );
}

// ═══════════════════════════════════════════════════════════════════════
// Test 3: explicit NULL NOT overwritten (KEYSTONE replay-safe invariant)
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn default_does_not_override_explicit_null() {
    let db = setup().await;

    let result = exec_set_schema(
        &db,
        "testdb",
        "ss",
        "users",
        vec![
            ddl::field(["name"]).string().required(),
            // status is nullable with a default; explicit NULL must survive.
            ddl::field(["status"])
                .string()
                .nullable()
                .default(mpack!("active")),
        ],
        None,
        &["name", "status"],
    )
    .await;
    assert!(result.is_ok());

    // Insert with explicit status = NULL → default must NOT override.
    let ok = try_insert_autocommit(
        &db,
        "testdb",
        "users",
        mpack!({
            "name": "Carol",
            "status": null
        }),
    )
    .await;
    assert!(
        ok.is_ok(),
        "insert with explicit null on nullable+default field: {:?}",
        ok.err()
    );

    let rows = read_all(&db, "testdb", "users").await;
    assert_eq!(rows.len(), 1);
    let rs = field_scope(&db, "testdb", "main", &["status"]).await;
    assert_eq!(
        row_field(&rows[0], rs.resolver.field("status").unwrap()),
        Some(QueryValue::Null),
        "explicit NULL must NOT be overridden by default (keystone invariant)"
    );
}

// ═══════════════════════════════════════════════════════════════════════
// Test 4: required + default → passes (default satisfies required)
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn required_plus_default_passes_on_absent_field() {
    let db = setup().await;

    let result = exec_set_schema(
        &db,
        "testdb",
        "ss",
        "users",
        vec![
            ddl::field(["name"]).string().required(),
            // role is BOTH required AND has a default — absent field is
            // stamped before validation, so required is satisfied.
            ddl::field(["role"])
                .string()
                .required()
                .default(mpack!("user")),
        ],
        None,
        &["name", "role"],
    )
    .await;
    assert!(result.is_ok());

    // Insert WITHOUT role → default stamps "user" BEFORE validation,
    // so required passes (no missing_required error).
    let ok = try_insert_autocommit(
        &db,
        "testdb",
        "users",
        mpack!({
            "name": "Dave"
        }),
    )
    .await;
    assert!(
        ok.is_ok(),
        "required+default absent field should pass (default satisfies required): {:?}",
        ok.err()
    );

    let rows = read_all(&db, "testdb", "users").await;
    assert_eq!(rows.len(), 1);
    let rs = field_scope(&db, "testdb", "main", &["role"]).await;
    assert_eq!(
        row_field(&rows[0], rs.resolver.field("role").unwrap()),
        Some(mpack!("user")),
        "required+default absent field should be stamped with default"
    );
}

// ═══════════════════════════════════════════════════════════════════════
// Test 5: replay-idempotent — stamped value survives durable reopen
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn default_stamp_survives_durable_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let sys_path = dir.path().join("meta.redb");

    // Session 1: set schema with default, insert absent-field row.
    {
        let db = ShamirDb::init(SystemStoreConfig::Fjall(sys_path.clone()))
            .await
            .unwrap();
        db.create_db("testdb").await.expect("create_db");
        let mut b = Batch::new();
        b.id(1);
        b.create_repo("cr", ddl::create_repo("main").tables(["users"]));
        db.execute("testdb", &b.try_build().expect("batch request encoding"))
            .await
            .unwrap();

        let result = exec_set_schema(
            &db,
            "testdb",
            "ss",
            "users",
            vec![
                ddl::field(["name"]).string().required(),
                ddl::field(["status"]).string().default(mpack!("active")),
            ],
            None,
            &["name", "status"],
        )
        .await;
        assert!(result.is_ok());

        let ok = try_insert_autocommit(
            &db,
            "testdb",
            "users",
            mpack!({
                "name": "Eve"
            }),
        )
        .await;
        assert!(ok.is_ok());

        // Verify stamp fired in session 1.
        let rows = read_all(&db, "testdb", "users").await;
        let rs1 = field_scope(&db, "testdb", "main", &["status"]).await;
        assert_eq!(
            row_field(&rows[0], rs1.resolver.field("status").unwrap()),
            Some(mpack!("active"))
        );
    }
    // ShamirDb dropped — fjall store flushes to disk.

    // Session 2: reopen — schema + data survive; stamped value unchanged.
    let db = reopen_durable(sys_path).await;

    let rows = read_all(&db, "testdb", "users").await;
    assert_eq!(rows.len(), 1);
    let rs = field_scope(&db, "testdb", "main", &["name", "status"]).await;
    let id = |n: &str| rs.resolver.field(n).unwrap();
    assert_eq!(
        row_field(&rows[0], id("status")),
        Some(mpack!("active")),
        "stamped default must survive durable reopen (replay-safe)"
    );
    assert_eq!(row_field(&rows[0], id("name")), Some(mpack!("Eve")));
}

// ═══════════════════════════════════════════════════════════════════════
// Test 6: no default → behavior unchanged (required still rejects absence)
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn no_default_behaves_as_before() {
    let db = setup().await;

    // Schema with NO default: status required.
    let result = exec_set_schema(
        &db,
        "testdb",
        "ss",
        "users",
        vec![
            ddl::field(["name"]).string().required(),
            ddl::field(["status"]).string().required(),
        ],
        None,
        &["name", "status"],
    )
    .await;
    assert!(result.is_ok());

    // Insert WITHOUT status → required should reject (no default to rescue).
    let bad = try_insert_autocommit(
        &db,
        "testdb",
        "users",
        mpack!({
            "name": "Frank"
        }),
    )
    .await;
    assert!(
        bad.is_err(),
        "required field without default must still reject absence"
    );
    let err = bad.unwrap_err();
    crate::record_names::assert_validator_fault(&err, 86);

    // Verify nothing was persisted.
    let rows = read_all(&db, "testdb", "users").await;
    assert_eq!(rows.len(), 0, "rejected insert must not persist");
}

/// An upsert of a row that exists keeps what the row holds: a default fills a
/// field on insert only.
#[tokio::test]
async fn default_does_not_reset_a_field_when_an_upsert_merges() {
    let db = setup().await;
    exec_set_schema(
        &db,
        "testdb",
        "ss",
        "users",
        vec![
            ddl::field(["name"]).string().required(),
            ddl::field(["status"]).string().default(mpack!("new")),
        ],
        None,
        &["name", "status", "note"],
    )
    .await
    .unwrap();
    let scope = field_scope(&db, "testdb", "main", &["name", "status", "note"]).await;
    let id = |name: &str| scope.resolver.field(name).unwrap();

    for (name, note) in [("Ann", "seen"), ("Bob", "first")] {
        if name == "Ann" {
            let stored = mpack!({
                "name": "Ann",
                "status": "paid"
            });
            try_insert_autocommit(&db, "testdb", "users", stored)
                .await
                .unwrap();
        }
        let mut b = Batch::new();
        b.id(1);
        b.scopes([scope.scope.clone()]);
        let value = doc().set("name", name).unwrap().set("note", note).unwrap();
        b.try_upsert(
            "ups",
            upsert("users")
                .scoped(scope.resolver.clone())
                .key(doc().set("name", name).unwrap())
                .value(value),
        )
        .unwrap();
        db.execute("testdb", &b.try_build().expect("batch request encoding"))
            .await
            .unwrap();
    }

    let mut found: Vec<_> = read_all(&db, "testdb", "users")
        .await
        .iter()
        .map(|row| {
            ["name", "status", "note"].map(|field| match row_field(row, id(field)) {
                Some(QueryValue::Str(text)) => text.to_string(),
                other => panic!("{field}: {other:?}"),
            })
        })
        .collect();
    found.sort();
    assert_eq!(
        found,
        [["Ann", "paid", "seen"], ["Bob", "new", "first"]],
        "a merge keeps the status, an insert gets the default"
    );
}
