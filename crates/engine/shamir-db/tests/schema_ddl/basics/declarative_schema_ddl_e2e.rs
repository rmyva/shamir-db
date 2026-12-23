//! Honest round-trip e2e for declarative schema DDL.
//!
//! These tests exercise the **real DDL execution path** — `SetTableSchema`
//! / `AddSchemaRule` / `RemoveSchemaRule` / `GetTableSchema` batch ops
//! executed by the public `ShamirDb::execute` entry point — and prove the
//! schema is persisted, survives a durable reopen, and is re-compiled by
//! `boot_compile_schemas`.
//!
//! This is distinct from `declarative_schema_e2e.rs`, which tests the
//! *engine* layer via direct `register_and_bind_schema*` (bypassing the DDL
//! and catalogue persistence). Both suites are needed: the engine suite
//! covers validation semantics; this suite covers the server execution and
//! durability contract.

use shamir_db::shamir_db::SystemStoreConfig;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;

use crate::record_names::record_field_names;
use crate::record_util::record_doc;
use crate::scope_util::field_scope;
use shamir_query_builder::ddl;
use shamir_query_builder::write::insert;
use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::{BindingSlot, OpSlot};
use shamir_types::mpack;
use shamir_types::types::value::QueryValue;

// ═══════════════════════════════════════════════════════════════════════
// Helpers
// ═══════════════════════════════════════════════════════════════════════

/// Re-open a durable ShamirDb on the same system-store path, retrying
/// briefly while the previous session's store still holds the file lock
/// (the MemBuffer-wrapped store releases the lock a few ms after the owning
/// `ShamirDb` is dropped).
///
/// Matches the retry-on-"Locked" pattern from `validators_lifecycle.rs`.
async fn reopen_durable(sys_path: std::path::PathBuf) -> ShamirDb {
    for _ in 0..100 {
        match ShamirDb::init(SystemStoreConfig::Fjall(sys_path.clone())).await {
            Ok(db) => return db,
            Err(e) => {
                let m = e.to_string();
                if m.contains("Cannot acquire lock")
                    || m.contains("already open")
                    || m.contains("Locked")
                {
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                } else {
                    panic!("unexpected reopen error: {e}");
                }
            }
        }
    }
    panic!("fjall lock was not released within the retry window");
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
) -> crate::record_names::SchemaMutationReceipt {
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
        .expect("set_table_schema should succeed");
    crate::record_names::schema_mutation_receipt(&resp.results[&OpSlot(0)].records[0])
}

fn r_bool(receipt: &crate::record_names::SchemaMutationReceipt) -> Option<bool> {
    crate::record_names::mutation_ok(receipt)
}
fn r_int(receipt: &crate::record_names::SchemaMutationReceipt) -> i64 {
    receipt.schema_version as i64
}

/// Execute an insert into `table` (default repo "main") and return Ok/Err.
async fn try_insert(
    db: &ShamirDb,
    db_name: &str,
    table: &str,
    record: shamir_types::types::value::QueryValue,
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
        .map(|_| ())
        .map_err(|e| e.to_string())
}

// ═══════════════════════════════════════════════════════════════════════
// Test 1: set_table_schema persists and validates live writes
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn ddl_set_table_schema_persists_and_validates() {
    let db = ShamirDb::init_memory().await.unwrap();
    db.create_db("testdb").await.expect("create_db");

    // Create a durable repo + table via wire DDL.
    let mut b = Batch::new();
    b.id(1);
    b.create_repo("cr", ddl::create_repo("main").tables(["users"]));
    db.execute("testdb", &b.try_build().expect("batch request encoding"))
        .await
        .unwrap();

    // Set a schema: email required string, age int 0..=150.
    let result = exec_set_schema(
        &db,
        "testdb",
        "ss",
        "users",
        vec![
            ddl::field(["email"]).string().max_len(255).required(),
            ddl::field(["age"]).int().min(0).max(150),
        ],
        None,
        &["email", "age"],
    )
    .await;

    // The response should include ok=true and schema_version=1.
    assert_eq!(r_bool(&result), Some(true));
    assert_eq!(Some(r_int(&result)), Some(1));

    // Valid write — accepted.
    let ok = try_insert(
        &db,
        "testdb",
        "users",
        mpack!({"email": "alice@example.com", "age": 30}),
    )
    .await;
    assert!(ok.is_ok(), "valid write should succeed: {:?}", ok.err());

    // Invalid: missing required email.
    let bad = try_insert(&db, "testdb", "users", mpack!({"age": 25})).await;
    assert!(bad.is_err(), "missing required should be rejected");
    crate::record_names::assert_validator_fault(&bad.unwrap_err(), 86);

    // Invalid: age out of range.
    let bad2 = try_insert(
        &db,
        "testdb",
        "users",
        mpack!({"email": "bob@example.com", "age": 200}),
    )
    .await;
    assert!(bad2.is_err(), "age > 150 should be rejected");
    crate::record_names::assert_validator_fault(&bad2.unwrap_err(), 88);
}

// ═══════════════════════════════════════════════════════════════════════
// Test 2 (CRITICAL): schema survives durable reopen
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn ddl_schema_survives_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let sys_path = dir.path().join("meta.redb");

    // Session 1: set up durable db/repo/table, set a schema, insert a valid row.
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

        // Set schema: email required.
        let _ = exec_set_schema(
            &db,
            "testdb",
            "ss",
            "users",
            vec![ddl::field(["email"]).string().required()],
            None,
            &["email"],
        )
        .await;

        // Insert a valid row.
        let ok = try_insert(
            &db,
            "testdb",
            "users",
            mpack!({"email": "alice@example.com"}),
        )
        .await;
        assert!(ok.is_ok());
    }
    // ShamirDb dropped here — the file lock is released asynchronously.

    // Session 2: reopen on the SAME path. boot_compile_schemas must
    // re-build the schema validator from the persisted catalogue record.
    let db = reopen_durable(sys_path).await;

    // Without re-setting the schema, an invalid write (missing email) must
    // STILL be rejected — proving the schema survived the reopen.
    let bad = try_insert(&db, "testdb", "users", mpack!({"name": "bob"})).await;
    assert!(
        bad.is_err(),
        "schema should survive reopen: missing email must still be rejected"
    );
    crate::record_names::assert_validator_fault(&bad.unwrap_err(), 86);

    // A valid write should still succeed.
    let ok = try_insert(
        &db,
        "testdb",
        "users",
        mpack!({"email": "carol@example.com"}),
    )
    .await;
    assert!(ok.is_ok(), "valid write should succeed after reopen");
}

// ═══════════════════════════════════════════════════════════════════════
// Test 3: expected_version optimistic concurrency
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn ddl_expected_version_conflict() {
    let db = ShamirDb::init_memory().await.unwrap();
    db.create_db("testdb").await.expect("create_db");

    let mut b = Batch::new();
    b.id(1);
    b.create_repo("cr", ddl::create_repo("main").tables(["users"]));
    db.execute("testdb", &b.try_build().expect("batch request encoding"))
        .await
        .unwrap();

    // First set: version goes 0 → 1.
    let r1 = exec_set_schema(
        &db,
        "testdb",
        "ss1",
        "users",
        vec![ddl::field(["email"]).string().required()],
        None,
        &["email"],
    )
    .await;
    assert_eq!(Some(r_int(&r1)), Some(1));

    // Stale expected_version=0 → conflict.
    let scope = field_scope(&db, "testdb", "main", &["email"]).await;
    let mut b = Batch::new();
    b.id(2);
    b.scopes([scope.scope.clone()]);
    b.set_table_schema(
        "ss_stale",
        ddl::set_table_schema("users")
            .rules(vec![ddl::field(["email"])
                .string()
                .required()
                .build(scope.resolver.as_ref())
                .expect("build field rule")])
            .expected_version(0),
    );
    let resp = db
        .execute("testdb", &b.try_build().expect("batch request encoding"))
        .await;
    assert!(resp.is_err(), "stale expected_version should error");
    let err = resp.unwrap_err().to_string();
    assert!(
        err.contains("version_conflict"),
        "error should contain version_conflict, got: {err}"
    );

    // Correct expected_version=1 → succeeds, version → 2.
    let r2 = exec_set_schema(
        &db,
        "testdb",
        "ss2",
        "users",
        vec![
            ddl::field(["email"]).string().required(),
            ddl::field(["age"]).int().min(0),
        ],
        Some(1),
        &["email", "age"],
    )
    .await;
    assert_eq!(Some(r_int(&r2)), Some(2));
}

// ═══════════════════════════════════════════════════════════════════════
// Test 4: add_schema_rule / remove_schema_rule / get_table_schema
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn ddl_add_remove_get_schema() {
    let db = ShamirDb::init_memory().await.unwrap();
    db.create_db("testdb").await.expect("create_db");

    let mut b = Batch::new();
    b.id(1);
    b.create_repo("cr", ddl::create_repo("main").tables(["users"]));
    db.execute("testdb", &b.try_build().expect("batch request encoding"))
        .await
        .unwrap();

    // Initial schema: email required.
    let _ = exec_set_schema(
        &db,
        "testdb",
        "ss",
        "users",
        vec![ddl::field(["email"]).string().required()],
        None,
        &["email"],
    )
    .await;

    // Add a rule: age int min 0.
    let scope = field_scope(&db, "testdb", "main", &["age"]).await;
    let mut b = Batch::new();
    b.id(2);
    b.scopes([scope.scope.clone()]);
    b.try_add_schema_rule(
        "ar",
        ddl::add_schema_rule("users").rule(ddl::field(["age"]).int().min(0).max(150)),
        scope.resolver.as_ref(),
    )
    .unwrap();
    let resp = db
        .execute("testdb", &b.try_build().expect("batch request encoding"))
        .await
        .unwrap();
    let result = crate::record_names::schema_mutation_receipt(&resp.results[&OpSlot(0)].records[0]);
    assert_eq!(r_bool(&result), Some(true));
    assert_eq!(Some(r_int(&result)), Some(2));

    // Now age is required-ish: insert with age=-5 should fail.
    let neg_record = {
        let mut m = shamir_types::types::common::new_map();
        m.insert(
            "email".to_string(),
            shamir_types::types::value::QueryValue::Str("x@x.com".into()),
        );
        m.insert(
            "age".to_string(),
            shamir_types::types::value::QueryValue::Int(-5),
        );
        shamir_types::types::value::QueryValue::Map(m)
    };
    let bad = try_insert(&db, "testdb", "users", neg_record).await;
    assert!(bad.is_err());
    crate::record_names::assert_validator_fault(&bad.unwrap_err(), 88);

    // Remove the age rule.
    let mut b = Batch::new();
    b.id(3);
    b.remove_schema_rule(
        "rr",
        ddl::remove_schema_rule("users", ["age"])
            .build(scope.resolver.as_ref())
            .expect("build remove rule"),
    );
    let resp = db
        .execute("testdb", &b.try_build().expect("batch request encoding"))
        .await
        .unwrap();
    let result = crate::record_names::schema_mutation_receipt(&resp.results[&OpSlot(0)].records[0]);
    assert_eq!(r_bool(&result), Some(true));
    assert_eq!(crate::record_names::mutation_removed(&result), Some(true));

    // Now age=-5 should pass (rule removed).
    let neg_record = {
        let mut m = shamir_types::types::common::new_map();
        m.insert(
            "email".to_string(),
            shamir_types::types::value::QueryValue::Str("y@y.com".into()),
        );
        m.insert(
            "age".to_string(),
            shamir_types::types::value::QueryValue::Int(-5),
        );
        shamir_types::types::value::QueryValue::Map(m)
    };
    let ok = try_insert(&db, "testdb", "users", neg_record).await;
    assert!(ok.is_ok(), "age rule removed, negative should pass");

    // Get table schema — should show only the email rule now.
    let mut b = Batch::new();
    b.id(4);
    b.get_table_schema("gs", ddl::get_table_schema("users"));
    let resp = db
        .execute("testdb", &b.try_build().expect("batch request encoding"))
        .await
        .unwrap();
    let receipt = crate::record_names::schema_get_receipt(&resp.results[&OpSlot(0)].records[0]);
    let schema = &receipt.schema;
    // Should have exactly 1 rule (email), age was removed.
    let gs_scope = field_scope(&db, "testdb", "main", &["email", "age"]).await;
    let path_has = |name: &str| {
        let id = gs_scope
            .resolver
            .field(name)
            .expect("fixture scope field id");
        schema.iter().any(|r| r.path.segments().contains(&id))
    };
    let has_email = path_has("email");
    let has_age = path_has("age");
    assert!(has_email, "email rule should be present");
    assert!(!has_age, "age rule should have been removed");
}

// ═══════════════════════════════════════════════════════════════════════
// Test 5: Phase B scalar/format/compare through DDL + reopen
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn ddl_phase_b_through_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let sys_path = dir.path().join("meta.redb");

    // Session 1: set schema with Phase B fields.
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

        // Schema: email format, start <= end (cross-field).
        let _ = exec_set_schema(
            &db,
            "testdb",
            "ss",
            "users",
            vec![
                ddl::field(["email"]).string().format("email").required(),
                ddl::field(["end"])
                    .int()
                    .compare(["start".to_string()], ">="),
            ],
            None,
            &["email", "end", "start"],
        )
        .await;

        // Valid: email format ok, end >= start.
        let ok = try_insert(
            &db,
            "testdb",
            "users",
            mpack!({"email": "alice@example.com", "start": 10, "end": 20}),
        )
        .await;
        assert!(ok.is_ok(), "valid phase B write: {:?}", ok.err());

        // Invalid email format.
        let bad = try_insert(
            &db,
            "testdb",
            "users",
            mpack!({"email": "garbage", "start": 10, "end": 20}),
        )
        .await;
        assert!(bad.is_err(), "bad format should be rejected");
        crate::record_names::assert_validator_fault(&bad.unwrap_err(), 94);
    }

    // Session 2: reopen.
    let db = reopen_durable(sys_path).await;

    // Phase B rules should survive reopen.
    let bad = try_insert(
        &db,
        "testdb",
        "users",
        mpack!({"email": "still-garbage", "start": 10, "end": 20}),
    )
    .await;
    assert!(bad.is_err(), "format check should survive reopen");
    crate::record_names::assert_validator_fault(&bad.unwrap_err(), 94);

    // Valid write still works.
    let ok = try_insert(
        &db,
        "testdb",
        "users",
        mpack!({"email": "bob@example.com", "start": 5, "end": 15}),
    )
    .await;
    assert!(ok.is_ok(), "valid write after reopen should pass");
}

// ═══════════════════════════════════════════════════════════════════════
// Test 6: legacy rule-catalogue projection compatibility (#2073, lane E)
// ═══════════════════════════════════════════════════════════════════════

/// The independently pinned legacy rule projection: the exact logical
/// catalogue rule set a pre-conversion writer produced, in the flat
/// (de-interned, string-path) projection the schema getter hands back.
/// Hand-frozen from the current master writer's contract
/// (`schema_codec::serialise_rules_flat` / `insert_constraint_fields`).
///
/// - paths are `List[Str]` (de-interned through the repo interner; a swapped
///   or lost interner mapping changes a path and fails here);
/// - flat constraints with numeric `Int` bounds (`max_len: 255`,
///   `required: true`);
/// - A binding-slot `Param` default persists in the historical named
///   expression form with the numeric slot (`{"$param": <slot>}`): a writer or reader
///   that drops the expression (degrades it to a literal, or to nothing)
///   fails the exact comparison below;
/// - `keyset_safe: true` is emitted for string rules (observed in the first
///   CI run of the current writer); the other false flags (`auto_now`,
///   `auto_now_add`, `nullable`, `unsigned`, `unique`) are absent: a writer
///   that starts emitting false flags, or drops `keyset_safe`, fails here;
/// - protocol keys are the named strings (`path`, `type`, `max_len`, ...):
///   any numeric protocol key re-projection fails here.
///
/// This literal is NOT derived by calling today's serializer; it is a
/// hand-pinned value the live projection must keep matching.
fn legacy_rule_projection() -> QueryValue {
    let email = {
        let mut m = shamir_types::types::common::new_map();
        m.insert(
            "path".to_string(),
            QueryValue::List(vec![QueryValue::Str("email".to_string())]),
        );
        m.insert("type".to_string(), QueryValue::Str("string".to_string()));
        m.insert("max_len".to_string(), QueryValue::Int(255));
        m.insert("required".to_string(), QueryValue::Bool(true));
        m.insert("keyset_safe".to_string(), QueryValue::Bool(true));
        QueryValue::Map(m)
    };
    let created_by = {
        let mut m = shamir_types::types::common::new_map();
        m.insert(
            "path".to_string(),
            QueryValue::List(vec![QueryValue::Str("created_by".to_string())]),
        );
        m.insert("type".to_string(), QueryValue::Str("string".to_string()));
        let mut default = shamir_types::types::common::new_map();
        // A binding-slot `Param` default persists in the historical named
        // expression form with the numeric slot (`{"$param": <slot>}`).
        default.insert("$param".to_string(), QueryValue::Int(0));
        m.insert("default".to_string(), QueryValue::Map(default));
        m.insert("keyset_safe".to_string(), QueryValue::Bool(true));
        QueryValue::Map(m)
    };
    QueryValue::List(vec![email, created_by])
}

/// Give the second stored rule of `users` the `$param` default an earlier
/// server accepted.
async fn store_parameter_default(db: &ShamirDb) {
    let mut row = db
        .system_store()
        .load_table_record("testdb", "main", "users")
        .await
        .expect("load the table row")
        .expect("the table row");
    let QueryValue::Map(fields) = &mut row else {
        panic!("a table row is a map");
    };
    let Some(QueryValue::List(rules)) = fields.get_mut("schema") else {
        panic!("a stored schema");
    };
    let QueryValue::Map(created_by) = &mut rules[1] else {
        panic!("a stored rule is a map");
    };
    let mut parameter = shamir_types::types::common::new_map();
    parameter.insert("$param".to_string(), QueryValue::Int(0));
    created_by.insert("default".to_string(), QueryValue::Map(parameter));
    db.system_store()
        .save_table_meta(&row)
        .await
        .expect("store the table row");
}

#[tokio::test]
async fn ddl_legacy_rule_projection_survives_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let sys_path = dir.path().join("meta.redb");

    // Session 1: install the rules whose projection is frozen above — an
    // email rule with flat numeric constraints and a false-flag shape, plus
    // the `$param` default on `created_by` that an earlier server stored.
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

        // A parameter lives in one request: refused as a default.
        let scope = field_scope(&db, "testdb", "main", &["email", "created_by"]).await;
        let parameter = ddl::field(["created_by"])
            .string()
            .default(FilterValue::Param {
                slot: BindingSlot(0),
            })
            .build(scope.resolver.as_ref())
            .expect("build field rule");
        let mut b = Batch::new();
        b.id(3);
        b.scopes([scope.scope.clone()]);
        b.set_table_schema("ss", ddl::set_table_schema("users").rules(vec![parameter]));
        let error = db
            .execute("testdb", &b.try_build().expect("batch request encoding"))
            .await
            .expect_err("a parameter default");
        assert_eq!(error.code(), Some("bad_schema"), "{error}");

        let result = exec_set_schema(
            &db,
            "testdb",
            "ss",
            "users",
            vec![
                ddl::field(["email"]).string().max_len(255).required(),
                ddl::field(["created_by"]).string(),
            ],
            None,
            &["email", "created_by"],
        )
        .await;
        assert_eq!(r_bool(&result), Some(true));
        assert_eq!(Some(r_int(&result)), Some(1));
        store_parameter_default(&db).await;
    }

    // Session 2: reopen and read through the schema getter. The getter's
    // rule projection (the writer's stored rule projection, de-interned)
    // must equal the pinned legacy fixture exactly.
    let db = reopen_durable(sys_path).await;
    let mut b = Batch::new();
    b.id(2);
    b.get_table_schema("gs", ddl::get_table_schema("users"));
    let resp = db
        .execute("testdb", &b.try_build().expect("batch request encoding"))
        .await
        .unwrap();
    let receipt = crate::record_names::schema_get_receipt(&resp.results[&OpSlot(0)].records[0]);
    assert_eq!(receipt.table, "users");
    assert_eq!(receipt.schema_version, 1);
    // Typed projection check against the pinned legacy fixture (name,
    // type, constraints, keyset flag, and the typed `default` member).
    let legacy = legacy_rule_projection();
    let legacy_rules = legacy.as_array().expect("legacy rules list");
    assert_eq!(
        receipt.schema.len(),
        legacy_rules.len(),
        "rule projection drifted from the pinned legacy catalogue bytes"
    );
    let reopen_scope = field_scope(&db, "testdb", "main", &["email", "created_by"]).await;
    for (rule, legacy_rule) in receipt.schema.iter().zip(legacy_rules.iter()) {
        let name = legacy_rule
            .get("path")
            .and_then(|v| v.as_array())
            .and_then(|p| p.first())
            .and_then(|p| p.as_str())
            .expect("legacy rule path");
        let id = reopen_scope
            .resolver
            .field(name)
            .expect("fixture scope field id");
        assert!(
            rule.path.segments().contains(&id),
            "rule path drifted for {name}"
        );
        assert_eq!(rule.r#type, "string", "rule type drifted for {name}");
        assert!(rule.keyset_safe, "keyset_safe drifted for {name}");
        if name == "email" {
            assert_eq!(rule.constraints.max_len, Some(255));
            assert_eq!(rule.constraints.required, Some(true));
            assert_eq!(rule.constraints.default, None);
        } else if name == "created_by" {
            assert_eq!(
                rule.constraints.default,
                Some(FilterValue::Param {
                    slot: BindingSlot(0)
                })
            );
        }
    }

    // The rule is still enforced after the reopen: missing required email
    // fails, a conforming record passes.
    let bad = try_insert(&db, "testdb", "users", mpack!({"created_by": "system"})).await;
    assert!(bad.is_err(), "missing required email must be rejected");
    crate::record_names::assert_validator_fault(&bad.unwrap_err(), 86);
    let ok = try_insert(
        &db,
        "testdb",
        "users",
        mpack!({"email": "alice@example.com", "created_by": "system"}),
    )
    .await;
    assert!(ok.is_ok(), "conforming write must pass: {:?}", ok.err());
}
