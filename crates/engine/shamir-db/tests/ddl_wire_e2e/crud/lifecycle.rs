//! Validator and function lifecycle e2e tests.

use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::ddl::WriteOp;

use crate::helpers::*;
use shamir_query_types::read::OpSlot;

// ═══════════════════════════════════════════════════════════════════════
// 1. create_validator over wire → bind → rejected insert → unbind → ok
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn create_validator_bind_reject_unbind_roundtrip() {
    let db = setup_db().await;
    // "age" is interned too: the rejecting guest names it in its error
    // reply, and guest field names resolve through the repo interner.
    let scope = crate::helpers::field_scope(&db, "testdb", "main", &["name", "age"]).await;

    // Step 1: create_validator over the wire
    let rejecting_wasm = make_wat_returning(&rejection_single_error());
    let mut b = Batch::new();
    b.id(1);
    b.create_validator(
        "op",
        ddl::create_validator("v_reject")
            .wasm(wasm_b64(&rejecting_wasm))
            .hmac("dummy-tag")
            .build()
            .expect("valid create validator"),
    );
    let create_req = b.to_request_via_msgpack().expect("batch request encoding");
    let resp = db.execute("testdb", &create_req).await.unwrap();
    let rec = &resp.results[&OpSlot(0)].records[0];
    assert_eq!(rec.get_value_str("created_validator"), Some("v_reject"));
    assert!(rec.get_value("id").is_some(), "should return validator id");

    // Step 2: bind_validator over the wire
    let mut b = Batch::new();
    b.id(2);
    b.bind_validator(
        "op",
        ddl::bind_validator("v_reject", "users")
            .db("testdb")
            .ops([WriteOp::Insert])
            .priority(1500),
    );
    let bind_req = b.to_request_via_msgpack().expect("batch request encoding");
    let resp = db.execute("testdb", &bind_req).await.unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_str("bound_validator"),
        Some("v_reject")
    );

    // Step 3: insert should fail (validator rejects)
    let mut b = Batch::new();
    b.id(3);
    b.scopes([scope.scope.clone()]);
    b.insert(
        "op",
        shamir_query_builder::write::insert("users")
            .row(shamir_query_builder::doc! { "name" => "test" })
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    let insert_req = b.to_request_via_msgpack().expect("batch request encoding");
    let err = db.execute("testdb", &insert_req).await.unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("validation") || msg.contains("rejected") || msg.contains("error"),
        "expected validation error, got: {msg}"
    );

    // Step 4: unbind_validator
    let mut b = Batch::new();
    b.id(4);
    b.unbind_validator(
        "op",
        ddl::unbind_validator("v_reject", "users").db("testdb"),
    );
    let unbind_req = b.to_request_via_msgpack().expect("batch request encoding");
    let resp = db.execute("testdb", &unbind_req).await.unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_str("unbound_validator"),
        Some("v_reject")
    );

    // Step 5: insert should succeed now
    let mut b = Batch::new();
    b.id(5);
    b.scopes([scope.scope.clone()]);
    b.insert(
        "op",
        shamir_query_builder::write::insert("users")
            .row(shamir_query_builder::doc! { "name" => "test" })
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    let insert_req = b.to_request_via_msgpack().expect("batch request encoding");
    assert!(
        db.execute("testdb", &insert_req).await.is_ok(),
        "insert should succeed after unbind"
    );
}

// ═══════════════════════════════════════════════════════════════════════
// 2. create_function over wire
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn create_function_over_wire() {
    let db = setup_db().await;

    let wasm = accept_wasm();
    let mut b = Batch::new();
    b.id(6);
    b.create_function(
        "op",
        ddl::create_function("test_fn")
            .wasm(wasm_b64(&wasm))
            .build()
            .expect("valid create function"),
    );
    let create_req = b.to_request_via_msgpack().expect("batch request encoding");
    let resp = db.execute("testdb", &create_req).await.unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_str("created_function"),
        Some("test_fn")
    );

    // Verify it's in the catalogue
    let functions = db.list_functions().await.unwrap();
    assert!(
        functions.contains(&"test_fn".to_string()),
        "function should be in catalogue"
    );
}

// ═══════════════════════════════════════════════════════════════════════
// 3. create_function with replace=true
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn create_function_replace_over_wire() {
    let db = setup_db().await;

    let wasm = accept_wasm();
    let mut b = Batch::new();
    b.id(6);
    b.create_function(
        "op",
        ddl::create_function("replaceable_fn")
            .wasm(wasm_b64(&wasm))
            .build()
            .expect("valid create function"),
    );
    let req = b.to_request_via_msgpack().expect("batch request encoding");
    db.execute("testdb", &req).await.unwrap();

    // Replace with same name
    let mut b = Batch::new();
    b.id(7);
    b.create_function(
        "op",
        ddl::create_function("replaceable_fn")
            .wasm(wasm_b64(&wasm))
            .hmac("dummy-tag")
            .replace()
            .build()
            .expect("valid replacement function"),
    );
    let req2 = b.to_request_via_msgpack().expect("batch request encoding");
    let resp = db.execute("testdb", &req2).await.unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_str("created_function"),
        Some("replaceable_fn")
    );
}

// ═══════════════════════════════════════════════════════════════════════
// 4. create_function_folder over wire
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn create_function_folder_over_wire() {
    let db = setup_db().await;

    let mut b = Batch::new();
    b.id(8);
    b.create_function_folder("op", ddl::create_function_folder(["reports", "daily"]));
    let req = b.to_request_via_msgpack().expect("batch request encoding");
    let resp = db.execute("testdb", &req).await.unwrap();
    let result = resp.results[&OpSlot(0)].records[0].as_value().into_owned();
    assert_eq!(
        result["created_function_folder"].as_array().unwrap(),
        &[
            shamir_types::types::value::QueryValue::Str("reports".to_string()),
            shamir_types::types::value::QueryValue::Str("daily".to_string()),
        ]
    );
}

// ═══════════════════════════════════════════════════════════════════════
// 5. name uniqueness: create_validator twice → error
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn create_validator_duplicate_rejected() {
    let db = setup_db().await;

    let wasm = accept_wasm();
    let mut b = Batch::new();
    b.id(9);
    b.create_validator(
        "op",
        ddl::create_validator("v_dup")
            .wasm(wasm_b64(&wasm))
            .hmac("dummy-tag")
            .build()
            .expect("valid create validator"),
    );
    let create_req = b.to_request_via_msgpack().expect("batch request encoding");
    db.execute("testdb", &create_req).await.unwrap();

    // Second create with replace=false → should fail
    let err = db.execute("testdb", &create_req).await.unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("already exists"),
        "expected 'already exists' error, got: {msg}"
    );
}

// ═══════════════════════════════════════════════════════════════════════
// 6. drop_function over wire
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn drop_function_over_wire() {
    let db = setup_db().await;

    let wasm = accept_wasm();
    let mut b = Batch::new();
    b.id(6);
    b.create_function(
        "op",
        ddl::create_function("fn_drop_test")
            .wasm(wasm_b64(&wasm))
            .build()
            .expect("valid create function"),
    );
    let create_req = b.to_request_via_msgpack().expect("batch request encoding");
    db.execute("testdb", &create_req).await.unwrap();

    let mut b = Batch::new();
    b.id(10);
    b.drop_function(
        "op",
        ddl::drop_function("fn_drop_test")
            .hmac("dummy-tag")
            .build()
            .expect("valid drop function"),
    );
    let drop_req = b.to_request_via_msgpack().expect("batch request encoding");
    let resp = db.execute("testdb", &drop_req).await.unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_bool("existed"),
        Some(true)
    );

    // Verify removed from catalogue
    let functions = db.list_functions().await.unwrap();
    assert!(
        !functions.contains(&"fn_drop_test".to_string()),
        "function should be removed from catalogue"
    );
}

// ═══════════════════════════════════════════════════════════════════════
// 7. rename_function over wire
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn rename_function_over_wire() {
    let db = setup_db().await;

    let wasm = accept_wasm();
    let mut b = Batch::new();
    b.id(6);
    b.create_function(
        "op",
        ddl::create_function("fn_old")
            .wasm(wasm_b64(&wasm))
            .build()
            .expect("valid create function"),
    );
    let create_req = b.to_request_via_msgpack().expect("batch request encoding");
    db.execute("testdb", &create_req).await.unwrap();

    let mut b = Batch::new();
    b.id(11);
    b.rename_function("op", ddl::rename_function("fn_old", "fn_new"));
    let rename_req = b.to_request_via_msgpack().expect("batch request encoding");
    let resp = db.execute("testdb", &rename_req).await.unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_str("renamed_function"),
        Some("fn_old")
    );
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_str("to"),
        Some("fn_new")
    );

    let functions = db.list_functions().await.unwrap();
    assert!(functions.contains(&"fn_new".to_string()));
    assert!(!functions.contains(&"fn_old".to_string()));
}

// ═══════════════════════════════════════════════════════════════════════
// 8. rename_validator over wire
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn rename_validator_over_wire() {
    let db = setup_db().await;

    let wasm = accept_wasm();
    let mut b = Batch::new();
    b.id(1);
    b.create_validator(
        "op",
        ddl::create_validator("v_old")
            .wasm(wasm_b64(&wasm))
            .hmac("dummy-tag")
            .build()
            .expect("valid create validator"),
    );
    let create_req = b.to_request_via_msgpack().expect("batch request encoding");
    db.execute("testdb", &create_req).await.unwrap();

    let mut b = Batch::new();
    b.id(12);
    b.rename_validator("op", ddl::rename_validator("v_old", "v_new"));
    let rename_req = b.to_request_via_msgpack().expect("batch request encoding");
    let resp = db.execute("testdb", &rename_req).await.unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_str("renamed_validator"),
        Some("v_old")
    );
    assert_eq!(
        resp.results[&OpSlot(0)].records[0].get_value_str("to"),
        Some("v_new")
    );
}

// ═══════════════════════════════════════════════════════════════════════
// 9. list_validators over wire
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn list_validators_over_wire() {
    let db = setup_db().await;

    let wasm = accept_wasm();
    let mut b = Batch::new();
    b.id(1);
    b.create_validator(
        "op",
        ddl::create_validator("v_list_test")
            .wasm(wasm_b64(&wasm))
            .hmac("dummy-tag")
            .build()
            .expect("valid create validator"),
    );
    let create_req = b.to_request_via_msgpack().expect("batch request encoding");
    db.execute("testdb", &create_req).await.unwrap();

    // Bind it
    let mut b = Batch::new();
    b.id(2);
    b.bind_validator(
        "op",
        ddl::bind_validator("v_list_test", "users")
            .db("testdb")
            .ops([WriteOp::Insert, WriteOp::Update])
            .priority(2000),
    );
    let bind_req = b.to_request_via_msgpack().expect("batch request encoding");
    db.execute("testdb", &bind_req).await.unwrap();

    // List
    let mut b = Batch::new();
    b.id(13);
    b.list_validators("op", ddl::list_validators("users").db("testdb"));
    let list_req = b.to_request_via_msgpack().expect("batch request encoding");
    let resp = db.execute("testdb", &list_req).await.unwrap();
    let result = resp.results[&OpSlot(0)].records[0].as_value().into_owned();
    let validators = result["validators"].as_array().unwrap();
    assert!(
        !validators.is_empty(),
        "should have at least one validator binding"
    );
    assert_eq!(result["table"], "users");
}
