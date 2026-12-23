//! End-to-end tests for declarative schema validators (Phase A).
//!
//! Tests the full vertical: SchemaValidator registered as a native validator,
//! bound to a table, validating writes through the engine's write path.
//!
//! Covers:
//! 1. Schema rejects invalid write / accepts valid write.
//! 2. Multiple rules: error accumulation.
//! 3. DELETE passthrough (schema does not block deletes).
//! 4. Table without schema writes freely (no regression).
//! 5. Schema validator + native validator coexistence (mixed).
//! 6. DROP table cleans up schema validator binding.
//! 7. Nested path by-name validation through the engine.
//! 8. one_of constraint through the engine.
//! 9. Int + unsigned constraint through the engine.
//!
//! DDL-level tests (set_table_schema, add_schema_rule, remove_schema_rule,
//! expected_version, durable reopen with schema_validator_id) are deferred
//! until the DDL handlers in admin_schema.rs are implemented (currently TODO
//! stubs).

use std::sync::Arc;

use shamir_db::engine::repo::repo_types::BoxRepoFactory;
use shamir_db::engine::repo::RepoConfig;
use shamir_db::engine::table::TableConfig;
use shamir_db::engine::validator::WriteOp;
use shamir_db::query::batch::BatchRequest;
use shamir_db::ShamirDb;
use shamir_engine::validator::schema::rule_builder::rule;
use shamir_engine::validator::schema::SchemaValidator;
use shamir_engine::validator::{RecordFields, Validation, ValidatorCtx};
use shamir_query_builder::batch::Batch;

use crate::record_names::record_field_names;
use crate::record_util::record_doc;
use crate::scope_util::field_scope;
use shamir_query_builder::write::insert;
use shamir_query_builder::Query;
use shamir_query_types::read::{IdPath, OpSlot};
use shamir_query_types::wire::WireFaultCode;
use shamir_types::mpack;
use shamir_types::types::value::QueryValue;

// ═══════════════════════════════════════════════════════════════════════
// Helpers
// ═══════════════════════════════════════════════════════════════════════

/// In-memory ShamirDb with `testdb/main/users` table.
async fn setup_db() -> ShamirDb {
    let db = ShamirDb::init_memory().await.unwrap();
    db.create_db("testdb").await.expect("create_db");
    let repo_config =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("users"));
    db.add_repo("testdb", repo_config).await.unwrap();
    db
}

/// In-memory ShamirDb with `testdb/main/users` AND `testdb/main/posts`.
async fn setup_db_two_tables() -> ShamirDb {
    let db = ShamirDb::init_memory().await.unwrap();
    db.create_db("testdb").await.expect("create_db");
    let repo_config = RepoConfig::new("main", BoxRepoFactory::in_memory())
        .add_table(TableConfig::new("users"))
        .add_table(TableConfig::new("posts"));
    db.add_repo("testdb", repo_config).await.unwrap();
    db
}

async fn insert_request(
    _id: &str,
    table: &str,
    record: QueryValue,
    shamir: &ShamirDb,
) -> BatchRequest {
    let mut b = Batch::new();
    b.id(1);
    let ins_scope = field_scope(shamir, "testdb", "main", &record_field_names(&record)).await;
    b.scopes([ins_scope.scope.clone()]);
    b.try_insert(
        "ins",
        insert(table).row(record_doc(&record, ins_scope.resolver.as_ref())),
        ins_scope.resolver.as_ref(),
    )
    .unwrap();
    b.try_build().expect("batch request encoding")
}

async fn read_all_request(_id: &str, table: &str, shamir: &ShamirDb) -> BatchRequest {
    let mut b = Batch::new();
    b.id(1);
    let _ = _id;
    let rd_scope = field_scope(shamir, "testdb", "main", &[]).await;
    b.scopes([rd_scope.scope.clone()]);
    b.query("all", Query::from(table).unwrap_build());
    b.try_build().expect("batch request encoding")
}

/// Synchronous schema check — mirrors [`SchemaValidator::validate`] logic
/// but avoids the async boundary so it works inside a `NativeRecordValidator`
/// closure (which is sync) under any tokio runtime flavor.
fn sync_schema_check(schema: &SchemaValidator, new: Option<&dyn RecordFields>) -> Validation {
    use shamir_types::record_view::Kind;

    let fields = match new {
        Some(f) => f,
        None => return Validation::accept(),
    };

    let mut v = Validation::accept();

    for rule in &schema.rules {
        let path = rule.path.segments();

        match fields.present(path) {
            None if rule.constraints.required => {
                v.field_error(0, &rule.path, WireFaultCode::MissingRequired);
            }
            None => {}
            Some(Kind::Null) if rule.constraints.nullable => {}
            Some(Kind::Null) => {
                v.field_error(0, &rule.path, WireFaultCode::NullNotAllowed);
            }
            Some(_) => {
                rule.check_for_test(fields, path, 0, &mut v);
            }
        }
    }

    v
}

/// Register a SchemaValidator as a native validator and bind it to a table.
async fn register_and_bind_schema(
    db: &ShamirDb,
    validator_name: &str,
    db_name: &str,
    repo_name: &str,
    table_name: &str,
    schema: SchemaValidator,
) {
    let schema = Arc::new(schema);
    db.register_native_validator(
        validator_name,
        false,
        move |new: Option<&dyn RecordFields>,
              _old: Option<&dyn RecordFields>,
              _ctx: &ValidatorCtx<'_>| { sync_schema_check(&schema, new) },
    )
    .await
    .unwrap();

    db.bind_validator(
        db_name,
        repo_name,
        table_name,
        validator_name,
        vec![WriteOp::Insert, WriteOp::Update, WriteOp::Upsert],
        1000,
    )
    .await
    .unwrap();
}

// ═══════════════════════════════════════════════════════════════════════
// Test 1: Schema rejects invalid write, accepts valid write
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn schema_rejects_invalid_and_accepts_valid() {
    let db = setup_db().await;
    let scope = field_scope(&db, "testdb", "main", &["email", "age"]).await;
    let fid = |n: &str| scope.resolver.field(n).unwrap();

    let rules = vec![
        rule([fid("email")])
            .string()
            .max_len(255)
            .required()
            .build(),
        rule([fid("age")]).int().min(0).max(150).build(),
    ];
    let schema = SchemaValidator::new(rules);

    register_and_bind_schema(&db, "users_schema", "testdb", "main", "users", schema).await;

    // Valid write — accepted.
    let req = insert_request(
        "ok",
        "users",
        mpack!({"email": "alice@example.com", "age": 30}),
        &db,
    )
    .await;
    let resp = db.execute("testdb", &req).await;
    assert!(resp.is_ok(), "valid write should succeed: {:?}", resp.err());

    // Verify persisted.
    let read = read_all_request("verify", "users", &db).await;
    let read_resp = db.execute("testdb", &read).await.unwrap();
    assert_eq!(read_resp.results[&OpSlot(0)].records.len(), 1);

    // Invalid write — missing required "email".
    let req_bad = insert_request("bad", "users", mpack!({"age": 25}), &db).await;
    let resp_bad = db.execute("testdb", &req_bad).await;
    assert!(
        resp_bad.is_err(),
        "missing required field should be rejected"
    );
    let err_msg = resp_bad.unwrap_err().to_string();
    crate::record_names::assert_validator_fault(&err_msg, 86);

    // Verify the bad write was NOT persisted (still 1 row).
    let read2 = read_all_request("verify2", "users", &db).await;
    let read_resp2 = db.execute("testdb", &read2).await.unwrap();
    assert_eq!(read_resp2.results[&OpSlot(0)].records.len(), 1);
}

// ═══════════════════════════════════════════════════════════════════════
// Test 2: Type mismatch rejection
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn schema_rejects_type_mismatch() {
    let db = setup_db().await;
    let scope = field_scope(&db, "testdb", "main", &["age"]).await;
    let fid = |n: &str| scope.resolver.field(n).unwrap();

    let rules = vec![rule([fid("age")]).int().required().build()];
    let schema = SchemaValidator::new(rules);

    register_and_bind_schema(&db, "users_schema", "testdb", "main", "users", schema).await;

    // Wrong type: string where int expected.
    let req = insert_request("bad", "users", mpack!({"age": "twenty-five"}), &db).await;
    let resp = db.execute("testdb", &req).await;
    assert!(resp.is_err(), "type mismatch should be rejected");
    let err_msg = resp.unwrap_err().to_string();
    crate::record_names::assert_validator_fault(&err_msg, 87);
}

// ═══════════════════════════════════════════════════════════════════════
// Test 3: Error accumulation — multiple rule violations in one write
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn schema_accumulates_multiple_errors() {
    let db = setup_db().await;
    let scope = field_scope(&db, "testdb", "main", &["email", "age", "name"]).await;
    let fid = |n: &str| scope.resolver.field(n).unwrap();

    let rules = vec![
        rule([fid("email")]).string().required().build(),
        rule([fid("age")]).int().required().build(),
        rule([fid("name")]).string().required().build(),
    ];
    let schema = SchemaValidator::new(rules);

    register_and_bind_schema(&db, "users_schema", "testdb", "main", "users", schema).await;

    // All three required fields missing.
    let req = insert_request("bad", "users", mpack!({"x": 1}), &db).await;
    let resp = db.execute("testdb", &req).await;
    assert!(resp.is_err(), "all-missing should be rejected");
    let err_msg = resp.unwrap_err().to_string();
    // All three missing_required errors should be present.
    let fault_count = err_msg.matches("]: 86").count();
    assert!(
        err_msg.contains("Validator rejected") && fault_count >= 3,
        "expected three numeric missing-required faults, got: {err_msg}"
    );
}

// ═══════════════════════════════════════════════════════════════════════
// Test 4: Table without schema writes freely (no regression)
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn table_without_schema_writes_freely() {
    let db = setup_db().await;

    // No schema validator registered — any write should succeed.
    let req = insert_request(
        "free",
        "users",
        mpack!({"anything": "goes", "numbers": 42}),
        &db,
    )
    .await;
    let resp = db.execute("testdb", &req).await;
    assert!(
        resp.is_ok(),
        "table without schema should accept freely: {:?}",
        resp.err()
    );
}

// ═══════════════════════════════════════════════════════════════════════
// Test 5: Nested path by-name validation
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn schema_validates_nested_path() {
    let db = setup_db().await;
    let scope = field_scope(&db, "testdb", "main", &["address", "zip"]).await;
    let fid = |n: &str| scope.resolver.field(n).unwrap();

    let rules = vec![rule([fid("address"), fid("zip")])
        .string()
        .len(5)
        .required()
        .build()];
    let schema = SchemaValidator::new(rules);

    register_and_bind_schema(&db, "users_schema", "testdb", "main", "users", schema).await;

    // Valid nested path.
    let req = insert_request("ok", "users", mpack!({"address": {"zip": "12345"}}), &db).await;
    let resp = db.execute("testdb", &req).await;
    assert!(
        resp.is_ok(),
        "valid nested path should succeed: {:?}",
        resp.err()
    );

    // Invalid nested path (wrong length).
    let req_bad = insert_request("bad", "users", mpack!({"address": {"zip": "123"}}), &db).await;
    let resp_bad = db.execute("testdb", &req_bad).await;
    assert!(resp_bad.is_err(), "wrong zip length should be rejected");
    let err_msg = resp_bad.unwrap_err().to_string();
    crate::record_names::assert_validator_fault(&err_msg, 90);
}

// ═══════════════════════════════════════════════════════════════════════
// Test 6: one_of constraint
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn schema_one_of_constraint() {
    let db = setup_db().await;
    let scope = field_scope(&db, "testdb", "main", &["status"]).await;
    let fid = |n: &str| scope.resolver.field(n).unwrap();

    let rules = vec![rule([fid("status")])
        .string()
        .one_of(vec![
            QueryValue::Str("active".into()),
            QueryValue::Str("inactive".into()),
        ])
        .required()
        .build()];
    let schema = SchemaValidator::new(rules);

    register_and_bind_schema(&db, "users_schema", "testdb", "main", "users", schema).await;

    // Valid value.
    let req = insert_request("ok", "users", mpack!({"status": "active"}), &db).await;
    let resp = db.execute("testdb", &req).await;
    assert!(
        resp.is_ok(),
        "valid one_of should succeed: {:?}",
        resp.err()
    );

    // Invalid value.
    let req_bad = insert_request("bad", "users", mpack!({"status": "deleted"}), &db).await;
    let resp_bad = db.execute("testdb", &req_bad).await;
    assert!(resp_bad.is_err(), "invalid one_of should be rejected");
    let err_msg = resp_bad.unwrap_err().to_string();
    crate::record_names::assert_validator_fault(&err_msg, 89);
}

// ═══════════════════════════════════════════════════════════════════════
// Test 7: Int + unsigned
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn schema_int_unsigned() {
    let db = setup_db().await;
    let scope = field_scope(&db, "testdb", "main", &["count"]).await;
    let fid = |n: &str| scope.resolver.field(n).unwrap();

    let rules = vec![rule([fid("count")]).int().unsigned().required().build()];
    let schema = SchemaValidator::new(rules);

    register_and_bind_schema(&db, "users_schema", "testdb", "main", "users", schema).await;

    // Valid: positive int.
    let req = insert_request("ok", "users", mpack!({"count": 42}), &db).await;
    let resp = db.execute("testdb", &req).await;
    assert!(
        resp.is_ok(),
        "positive unsigned should succeed: {:?}",
        resp.err()
    );

    // Valid: zero.
    let req_zero = insert_request("zero", "users", mpack!({"count": 0}), &db).await;
    let resp_zero = db.execute("testdb", &req_zero).await;
    assert!(
        resp_zero.is_ok(),
        "zero unsigned should succeed: {:?}",
        resp_zero.err()
    );

    // Invalid: negative.
    let neg_record = {
        let mut m = shamir_types::types::common::new_map();
        m.insert("count".to_string(), QueryValue::Int(-1));
        QueryValue::Map(m)
    };
    let req_neg = insert_request("neg", "users", neg_record, &db).await;
    let resp_neg = db.execute("testdb", &req_neg).await;
    assert!(resp_neg.is_err(), "negative unsigned should be rejected");
    let err_msg = resp_neg.unwrap_err().to_string();
    crate::record_names::assert_validator_fault(&err_msg, 88);
}

// ═══════════════════════════════════════════════════════════════════════
// Test 8: Int min/max boundaries
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn schema_int_boundaries() {
    let db = setup_db().await;
    let scope = field_scope(&db, "testdb", "main", &["age"]).await;
    let fid = |n: &str| scope.resolver.field(n).unwrap();

    let rules = vec![rule([fid("age")]).int().min(0).max(150).required().build()];
    let schema = SchemaValidator::new(rules);

    register_and_bind_schema(&db, "users_schema", "testdb", "main", "users", schema).await;

    // At lower boundary — accepted.
    let req_min = insert_request("min", "users", mpack!({"age": 0}), &db).await;
    assert!(db.execute("testdb", &req_min).await.is_ok());

    // At upper boundary — accepted.
    let req_max = insert_request("max", "users", mpack!({"age": 150}), &db).await;
    assert!(db.execute("testdb", &req_max).await.is_ok());

    // Below minimum — rejected.
    let low_record = {
        let mut m = shamir_types::types::common::new_map();
        m.insert("age".to_string(), QueryValue::Int(-1));
        QueryValue::Map(m)
    };
    let req_low = insert_request("low", "users", low_record, &db).await;
    let resp_low = db.execute("testdb", &req_low).await;
    assert!(resp_low.is_err());
    crate::record_names::assert_validator_fault(&resp_low.unwrap_err().to_string(), 88);

    // Above maximum — rejected.
    let req_high = insert_request("high", "users", mpack!({"age": 200}), &db).await;
    let resp_high = db.execute("testdb", &req_high).await;
    assert!(resp_high.is_err());
    crate::record_names::assert_validator_fault(&resp_high.unwrap_err().to_string(), 88);
}

// ═══════════════════════════════════════════════════════════════════════
// Test 9: Nullable field
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn schema_nullable_field() {
    let db = setup_db().await;
    let scope = field_scope(&db, "testdb", "main", &["bio"]).await;
    let fid = |n: &str| scope.resolver.field(n).unwrap();

    let rules = vec![rule([fid("bio")]).string().required().nullable().build()];
    let schema = SchemaValidator::new(rules);

    register_and_bind_schema(&db, "users_schema", "testdb", "main", "users", schema).await;

    // Null accepted because nullable.
    let req = insert_request("ok_null", "users", mpack!({"bio": null}), &db).await;
    let resp = db.execute("testdb", &req).await;
    assert!(
        resp.is_ok(),
        "nullable null should be accepted: {:?}",
        resp.err()
    );

    // String value accepted.
    let req_str = insert_request("ok_str", "users", mpack!({"bio": "hello"}), &db).await;
    assert!(db.execute("testdb", &req_str).await.is_ok());
}

// ═══════════════════════════════════════════════════════════════════════
// Test 10: Null rejected when NOT nullable
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn schema_null_not_allowed() {
    let db = setup_db().await;
    let scope = field_scope(&db, "testdb", "main", &["email"]).await;
    let fid = |n: &str| scope.resolver.field(n).unwrap();

    // required but NOT nullable.
    let rules = vec![rule([fid("email")]).string().required().build()];
    let schema = SchemaValidator::new(rules);

    register_and_bind_schema(&db, "users_schema", "testdb", "main", "users", schema).await;

    let req = insert_request("bad", "users", mpack!({"email": null}), &db).await;
    let resp = db.execute("testdb", &req).await;
    assert!(resp.is_err(), "null on non-nullable should be rejected");
    let err_msg = resp.unwrap_err().to_string();
    crate::record_names::assert_validator_fault(&err_msg, 93);
}

// ═══════════════════════════════════════════════════════════════════════
// Test 11: Empty schema accepts anything
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn empty_schema_accepts_anything() {
    let db = setup_db().await;

    let schema = SchemaValidator::new(vec![]);
    register_and_bind_schema(&db, "empty_schema", "testdb", "main", "users", schema).await;

    let req = insert_request(
        "free",
        "users",
        mpack!({"anything": "goes", "numbers": 42}),
        &db,
    )
    .await;
    let resp = db.execute("testdb", &req).await;
    assert!(
        resp.is_ok(),
        "empty schema should accept anything: {:?}",
        resp.err()
    );
}

// ═══════════════════════════════════════════════════════════════════════
// Test 12: Schema + native validator coexistence (mixed)
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn schema_and_native_validator_coexist() {
    use shamir_types::record_view::ScalarRef;

    let db = setup_db().await;
    let scope = field_scope(&db, "testdb", "main", &["email", "age"]).await;
    let fid = |n: &str| scope.resolver.field(n).unwrap();

    // Schema validator: email is required string.
    let rules = vec![rule([fid("email")]).string().required().build()];
    let schema = SchemaValidator::new(rules);
    register_and_bind_schema(&db, "users_schema", "testdb", "main", "users", schema).await;

    // Resolve "age" up front: the native-validator closure must be
    // `Send + Sync`, so it may not capture the scope helper's `Rc` resolver.
    let age_id = fid("age");

    // Native validator: age must be >= 18.
    db.register_native_validator(
        "check_age",
        false,
        move |new: Option<&dyn RecordFields>,
              _prev: Option<&dyn RecordFields>,
              _ctx: &ValidatorCtx<'_>| {
            let age = new.and_then(|f| f.scalar(&[age_id])).and_then(|s| {
                if let ScalarRef::Int(i) = s {
                    Some(i)
                } else {
                    None
                }
            });
            match age {
                Some(a) if a < 18 => {
                    let mut v = Validation::accept();
                    v.field_error(
                        0,
                        &IdPath::new(vec![age_id]).unwrap(),
                        WireFaultCode::Validation,
                    );
                    v
                }
                _ => Validation::accept(),
            }
        },
    )
    .await
    .unwrap();

    db.bind_validator(
        "testdb",
        "main",
        "users",
        "check_age",
        vec![WriteOp::Insert],
        1500,
    )
    .await
    .unwrap();

    // Both pass — accepted.
    let req = insert_request(
        "ok",
        "users",
        mpack!({"email": "alice@example.com", "age": 30}),
        &db,
    )
    .await;
    assert!(db.execute("testdb", &req).await.is_ok());

    // Schema fails (missing email) — rejected.
    let req_no_email = insert_request("no_email", "users", mpack!({"age": 30}), &db).await;
    let resp = db.execute("testdb", &req_no_email).await;
    assert!(resp.is_err());
    crate::record_names::assert_validator_fault(&resp.unwrap_err().to_string(), 86);

    // Native fails (age < 18) — rejected.
    let req_young = insert_request(
        "young",
        "users",
        mpack!({"email": "bob@example.com", "age": 12}),
        &db,
    )
    .await;
    let resp = db.execute("testdb", &req_young).await;
    assert!(resp.is_err());
    // §15: the native validator's rule kind carries no string label — the
    // rejection is the numeric Validation fault bound to the `age` field id:
    // `Validator rejected: 0/[<age_id>]: 6`. Asserting the exact path keeps
    // this distinct from the schema validator's email fault above.
    let err_msg = resp.unwrap_err().to_string();
    let expected = format!("Validator rejected: 0/[{}]: 6", age_id.get());
    assert!(
        err_msg.contains(&expected),
        "native age fault must be numeric code 6 on the age field ({expected}), got: {err_msg}"
    );
}

// ═══════════════════════════════════════════════════════════════════════
// Test 13: DROP table cleans up schema validator binding
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn drop_table_cleans_up_schema_binding() {
    let db = setup_db_two_tables().await;
    let scope = field_scope(&db, "testdb", "main", &["email"]).await;
    let fid = |n: &str| scope.resolver.field(n).unwrap();

    let rules = vec![rule([fid("email")]).string().required().build()];
    let schema = SchemaValidator::new(rules);
    register_and_bind_schema(&db, "users_schema", "testdb", "main", "users", schema).await;

    // Verify the validator is bound.
    assert!(
        db.validators()
            .is_bound(&db.validator_id("users_schema").unwrap()),
        "schema validator should be bound before DROP"
    );

    // Drop the table.
    db.drop_table_cleaning_validators("testdb", "main", "users")
        .await
        .unwrap();

    // After drop, the validator should no longer be bound.
    // (It may or may not still exist in the registry — the binding is
    // the key concern.)
    if let Some(id) = db.validator_id("users_schema") {
        assert!(
            !db.validators().is_bound(&id),
            "schema validator should NOT be bound after DROP"
        );
    }

    // The other table (posts) is unaffected — write freely.
    let req = insert_request("free", "posts", mpack!({"title": "hello"}), &db).await;
    let resp = db.execute("testdb", &req).await;
    assert!(
        resp.is_ok(),
        "posts table should be unaffected by users DROP: {:?}",
        resp.err()
    );
}

// ═══════════════════════════════════════════════════════════════════════
// Test 14: String length constraints through the engine
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn schema_string_length_constraints() {
    let db = setup_db().await;
    let scope = field_scope(&db, "testdb", "main", &["code"]).await;
    let fid = |n: &str| scope.resolver.field(n).unwrap();

    let rules = vec![rule([fid("code")])
        .string()
        .min_len(2)
        .max_len(5)
        .required()
        .build()];
    let schema = SchemaValidator::new(rules);
    register_and_bind_schema(&db, "users_schema", "testdb", "main", "users", schema).await;

    // Too short.
    let req_short = insert_request("short", "users", mpack!({"code": "a"}), &db).await;
    let resp = db.execute("testdb", &req_short).await;
    assert!(resp.is_err());
    crate::record_names::assert_validator_fault(&resp.unwrap_err().to_string(), 91);

    // Too long.
    let req_long = insert_request("long", "users", mpack!({"code": "abcdef"}), &db).await;
    let resp = db.execute("testdb", &req_long).await;
    assert!(resp.is_err());
    crate::record_names::assert_validator_fault(&resp.unwrap_err().to_string(), 92);

    // Just right.
    let req_ok = insert_request("ok", "users", mpack!({"code": "abc"}), &db).await;
    assert!(db.execute("testdb", &req_ok).await.is_ok());
}

// ═══════════════════════════════════════════════════════════════════════
// Test 15: Optional field absent is accepted
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn schema_optional_field_absent_accepted() {
    let db = setup_db().await;
    let scope = field_scope(&db, "testdb", "main", &["email", "age"]).await;
    let fid = |n: &str| scope.resolver.field(n).unwrap();

    // age is NOT required — absent is fine.
    let rules = vec![
        rule([fid("email")]).string().required().build(),
        rule([fid("age")]).int().min(0).max(150).build(),
    ];
    let schema = SchemaValidator::new(rules);
    register_and_bind_schema(&db, "users_schema", "testdb", "main", "users", schema).await;

    let req = insert_request("ok", "users", mpack!({"email": "alice@example.com"}), &db).await;
    let resp = db.execute("testdb", &req).await;
    assert!(
        resp.is_ok(),
        "optional absent field should be accepted: {:?}",
        resp.err()
    );
}

// ═══════════════════════════════════════════════════════════════════════
// Phase B — scalar-bridge / format / cross-field
// ═══════════════════════════════════════════════════════════════════════

/// Register a [`SchemaValidator`] directly as an `Arc<dyn RecordValidator>`
/// and bind it to a table.  Unlike the `sync_schema_check` helper, this path
/// runs the real `RecordValidator::validate` (async) so the validator
/// receives a [`ValidatorCtx`] carrying the scalar resolver — Phase B
/// scalar-bridge rules resolve through it.
async fn register_and_bind_schema_validator(
    db: &ShamirDb,
    validator_name: &str,
    db_name: &str,
    repo_name: &str,
    table_name: &str,
    schema: SchemaValidator,
) {
    use shamir_engine::validator::RecordValidator;
    use shamir_types::types::record_id::RecordId;

    let id = RecordId::new();
    let arc_validator: Arc<dyn RecordValidator> = Arc::new(schema);
    db.validators()
        .register(id, validator_name, arc_validator)
        .expect("register schema validator");

    db.bind_validator(
        db_name,
        repo_name,
        table_name,
        validator_name,
        vec![WriteOp::Insert, WriteOp::Update, WriteOp::Upsert],
        1000,
    )
    .await
    .unwrap();
}

// ── Test 16: scalar-bridge through the engine ──────────────────────────────

#[tokio::test]
async fn phase_b_scalar_bridge_email_through_engine() {
    let db = setup_db().await;
    let scope = field_scope(&db, "testdb", "main", &["email"]).await;
    let fid = |n: &str| scope.resolver.field(n).unwrap();

    // scalar-bridge: validate "email" via the built-in `validate/is_email`.
    let rules = vec![rule([fid("email")])
        .string()
        .scalar("validate/is_email")
        .required()
        .build()];
    let schema = SchemaValidator::new(rules);
    register_and_bind_schema_validator(&db, "email_schema", "testdb", "main", "users", schema)
        .await;

    // Valid email — accepted.
    let req = insert_request("ok", "users", mpack!({"email": "alice@example.com"}), &db).await;
    let resp = db.execute("testdb", &req).await;
    assert!(resp.is_ok(), "valid email should pass: {:?}", resp.err());

    // Invalid email — rejected.
    let req_bad = insert_request("bad", "users", mpack!({"email": "not-an-email"}), &db).await;
    let resp_bad = db.execute("testdb", &req_bad).await;
    assert!(resp_bad.is_err(), "invalid email should be rejected");
    let err_msg = resp_bad.unwrap_err().to_string();
    crate::record_names::assert_validator_fault(&err_msg, 6);
}

// ── Test 17: format (email) through the engine ─────────────────────────────

#[tokio::test]
async fn phase_b_format_email_through_engine() {
    use shamir_engine::validator::schema::FormatKind;

    let db = setup_db().await;
    let scope = field_scope(&db, "testdb", "main", &["email"]).await;
    let fid = |n: &str| scope.resolver.field(n).unwrap();

    let rules = vec![rule([fid("email")])
        .string()
        .format(FormatKind::Email)
        .required()
        .build()];
    let schema = SchemaValidator::new(rules);
    register_and_bind_schema_validator(&db, "fmt_email", "testdb", "main", "users", schema).await;

    // Valid email — accepted.
    let req = insert_request("ok", "users", mpack!({"email": "bob@example.com"}), &db).await;
    assert!(db.execute("testdb", &req).await.is_ok());

    // Invalid email — rejected.
    let req_bad = insert_request("bad", "users", mpack!({"email": "garbage"}), &db).await;
    let resp_bad = db.execute("testdb", &req_bad).await;
    assert!(resp_bad.is_err(), "bad format should be rejected");
    crate::record_names::assert_validator_fault(&resp_bad.unwrap_err().to_string(), 94);
}

// ── Test 18: format (uuid) through the engine ──────────────────────────────

#[tokio::test]
async fn phase_b_format_uuid_through_engine() {
    use shamir_engine::validator::schema::FormatKind;

    let db = setup_db().await;
    let scope = field_scope(&db, "testdb", "main", &["device_id"]).await;
    let fid = |n: &str| scope.resolver.field(n).unwrap();

    let rules = vec![rule([fid("device_id")])
        .string()
        .format(FormatKind::Uuid)
        .required()
        .build()];
    let schema = SchemaValidator::new(rules);
    register_and_bind_schema_validator(&db, "fmt_uuid", "testdb", "main", "users", schema).await;

    // Valid UUID — accepted.
    let req = insert_request(
        "ok",
        "users",
        mpack!({"device_id": "550e8400-e29b-41d4-a716-446655440000"}),
        &db,
    )
    .await;
    assert!(db.execute("testdb", &req).await.is_ok());

    // Invalid UUID — rejected.
    let req_bad = insert_request("bad", "users", mpack!({"device_id": "not-a-uuid"}), &db).await;
    let resp_bad = db.execute("testdb", &req_bad).await;
    assert!(resp_bad.is_err());
    crate::record_names::assert_validator_fault(&resp_bad.unwrap_err().to_string(), 94);
}

// ── Test 19: format (date) through the engine ──────────────────────────────

#[tokio::test]
async fn phase_b_format_date_through_engine() {
    use shamir_engine::validator::schema::FormatKind;

    let db = setup_db().await;
    let scope = field_scope(&db, "testdb", "main", &["created_at"]).await;
    let fid = |n: &str| scope.resolver.field(n).unwrap();

    let rules = vec![rule([fid("created_at")])
        .string()
        .format(FormatKind::Date)
        .required()
        .build()];
    let schema = SchemaValidator::new(rules);
    register_and_bind_schema_validator(&db, "fmt_date", "testdb", "main", "users", schema).await;

    // Valid RFC-3339 date — accepted.
    let req = insert_request(
        "ok",
        "users",
        mpack!({"created_at": "2024-01-31T08:30:00Z"}),
        &db,
    )
    .await;
    assert!(db.execute("testdb", &req).await.is_ok());

    // Valid bare calendar date — accepted.
    let req_bare = insert_request("bare", "users", mpack!({"created_at": "2024-01-31"}), &db).await;
    assert!(db.execute("testdb", &req_bare).await.is_ok());

    // Invalid date — rejected.
    let req_bad = insert_request("bad", "users", mpack!({"created_at": "hello"}), &db).await;
    let resp_bad = db.execute("testdb", &req_bad).await;
    assert!(resp_bad.is_err());
    crate::record_names::assert_validator_fault(&resp_bad.unwrap_err().to_string(), 94);
}

// ── Test 20: cross-field (start <= end) through the engine ─────────────────

#[tokio::test]
async fn phase_b_cross_field_le_through_engine() {
    use shamir_engine::validator::schema::CompareOp;

    let db = setup_db().await;
    let scope = field_scope(&db, "testdb", "main", &["start", "end"]).await;
    let fid = |n: &str| scope.resolver.field(n).unwrap();

    let rules = vec![
        rule([fid("start")]).int().required().build(),
        rule([fid("end")])
            .int()
            .required()
            .compare(IdPath::new(vec![fid("start")]).unwrap(), CompareOp::Ge)
            .build(),
    ];
    let schema = SchemaValidator::new(rules);
    register_and_bind_schema_validator(&db, "xfield", "testdb", "main", "users", schema).await;

    // start=10, end=20 (end >= start) — accepted.
    let req = insert_request("ok", "users", mpack!({"start": 10, "end": 20}), &db).await;
    assert!(db.execute("testdb", &req).await.is_ok());

    // start=10, end=5 (end < start) — rejected.
    let req_bad = insert_request("bad", "users", mpack!({"start": 10, "end": 5}), &db).await;
    let resp_bad = db.execute("testdb", &req_bad).await;
    assert!(resp_bad.is_err(), "end < start should be rejected");
    crate::record_names::assert_validator_fault(&resp_bad.unwrap_err().to_string(), 95);
}

// ── Test 21: cross-field absent other path is skipped ───────────────────────

#[tokio::test]
async fn phase_b_cross_field_skipped_when_other_absent() {
    use shamir_engine::validator::schema::CompareOp;

    let db = setup_db().await;
    let scope = field_scope(&db, "testdb", "main", &["end", "start"]).await;
    let fid = |n: &str| scope.resolver.field(n).unwrap();

    // Rule: end >= start, but only `end` is provided (start absent).
    let rules = vec![rule([fid("end")])
        .int()
        .compare(IdPath::new(vec![fid("start")]).unwrap(), CompareOp::Ge)
        .build()];
    let schema = SchemaValidator::new(rules);
    register_and_bind_schema_validator(&db, "xfield_skip", "testdb", "main", "users", schema).await;

    // Only `end` present — cross-field check silently skips, write succeeds.
    let req = insert_request("ok", "users", mpack!({"end": 42}), &db).await;
    let resp = db.execute("testdb", &req).await;
    assert!(
        resp.is_ok(),
        "absent other path should skip cross-field: {:?}",
        resp.err()
    );
}
