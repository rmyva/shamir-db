//! Function wire ops e2e: describe / export / check / alter + create
//! `lang`/`optimize` validation, over the msgpack wire executor.

use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_types::read::receipts::{FunctionTierKind, FunctionTierMode};
use shamir_query_types::read::OpSlot;
use shamir_query_types::read::QueryRecord;
use shamir_types::access::{ResourceMeta, ResourcePath};

use crate::helpers::*;

// ── small local extraction helpers (index-based, no whole-record asserts) ──

fn resp_record(resp: &shamir_db::query::BatchResponse) -> QueryRecord {
    resp.results[&OpSlot(0)].records[0].clone()
}

// ═══════════════════════════════════════════════════════════════════════
// 1. create with optimize "never" → describe shows mode never, tier fast
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn create_optimize_never_describes_never_and_fast_tier() {
    let db = setup_db().await;

    let wasm = accept_wasm();
    let mut b = Batch::new();
    b.id(1);
    b.create_function(
        "op",
        ddl::create_function("fn_never")
            .wasm(wasm_b64(&wasm))
            .optimize("never")
            .build()
            .expect("valid create function"),
    );
    let create_req = b.try_build().expect("batch request encoding");
    db.execute("testdb", &create_req).await.unwrap();

    let mut b = Batch::new();
    b.id(2);
    b.describe_function("op", ddl::describe_function("fn_never"));
    let req = b.try_build().expect("batch request encoding");
    // The describe reply is now the typed id-17 receipt: optimize "never"
    // and the fast tier decode verbatim.
    let resp = db.execute("testdb", &req).await.unwrap();
    let receipt = describe_function_receipt(&resp);
    assert_eq!(receipt.name, "fn_never");
    assert_eq!(receipt.optimize, FunctionTierMode::Never);
    let tier = receipt
        .tier
        .as_ref()
        .and_then(|t| t.as_ref())
        .expect("live tier");
    assert_eq!(tier.tier, FunctionTierKind::Fast);
    assert_eq!(tier.mode, FunctionTierMode::Never);
    assert_eq!(
        receipt.state,
        shamir_query_types::read::receipts::DescribeFunctionState::Loaded
    );
}

// ═══════════════════════════════════════════════════════════════════════
// 2. export returns the uploaded bytes (base64) and the describe hash
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn export_returns_uploaded_bytes_and_hash() {
    let db = setup_db().await;

    let wasm = accept_wasm();
    let mut b = Batch::new();
    b.id(1);
    b.create_function(
        "op",
        ddl::create_function("fn_export")
            .wasm(wasm_b64(&wasm))
            .build()
            .expect("valid create function"),
    );
    let create_req = b.try_build().expect("batch request encoding");
    db.execute("testdb", &create_req).await.unwrap();

    // Describe first: capture the hash (never assert a hard-coded hex).
    let mut b = Batch::new();
    b.id(2);
    b.describe_function("op", ddl::describe_function("fn_export"));
    let req = b.try_build().expect("batch request encoding");
    // The typed id-17 receipt carries the hash.
    let resp = db.execute("testdb", &req).await.unwrap();
    let described_hash = describe_function_receipt(&resp)
        .hash
        .and_then(|h| h)
        .expect("describe carries the module hash");

    let mut b = Batch::new();
    b.id(3);
    b.export_function("op", ddl::export_function("fn_export"));
    let req = b.try_build().expect("batch request encoding");
    let resp = db.execute("testdb", &req).await.unwrap();
    let rec = resp_record(&resp);

    assert_eq!(admin_str(&rec, 0), wasm_b64(&wasm));
    admin_null(&rec, 1);
    // Cross-check the exported bytes against describe's hash.
    assert!(!admin_str(&rec, 2).is_empty());
    assert_eq!(
        admin_str(&rec, 2),
        described_hash,
        "the export hash member matches the describe receipt"
    );
}

// ═══════════════════════════════════════════════════════════════════════
// 3. check of a valid module → report; nothing persisted
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn check_valid_module_reports_and_persists_nothing() {
    let db = setup_db().await;
    let before = db.list_functions().await.unwrap();

    let wasm = accept_wasm();
    let mut b = Batch::new();
    b.id(4);
    b.try_check_function("op", ddl::check_function().wasm(wasm_b64(&wasm)))
        .expect("valid check function");
    let req = b.try_build().expect("batch request encoding");
    let resp = db.execute("testdb", &req).await.unwrap();
    let rec = resp_record(&resp);

    assert!(admin_bool(&rec, 0));
    assert!(admin_int(&rec, 1) > 0);
    admin_int(&rec, 2);
    admin_null(&rec, 3);
    assert!(!admin_str(&rec, 4).is_empty());
    admin_int(&rec, 5);
    admin_int(&rec, 6);
    admin_int(&rec, 7);

    // A check must not persist anything: the catalogue is unchanged.
    assert_eq!(db.list_functions().await.unwrap(), before);
}

// ═══════════════════════════════════════════════════════════════════════
// 4. check of a SIMD module is an error naming the feature
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn check_simd_module_names_the_rejected_feature() {
    let db = setup_db().await;

    let simd_wat = r#"
(module
  (func (export "simd_fn") (result v128) (v128.const i32x4 0 0 0 0)))
"#;
    let wasm = wat::parse_str(simd_wat).expect("WAT parse failed");
    let mut b = Batch::new();
    b.id(4);
    b.try_check_function("op", ddl::check_function().wasm(wasm_b64(&wasm)))
        .expect("valid check function");
    let req = b.try_build().expect("batch request encoding");
    let err = db.execute("testdb", &req).await.unwrap_err();
    let msg = err.to_string().to_lowercase();
    assert!(
        msg.contains("simd"),
        "admission error should name the rejected feature, got: {err}"
    );
}

// ═══════════════════════════════════════════════════════════════════════
// 5. alter changes the described optimize mode
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn alter_changes_described_mode() {
    let db = setup_db().await;

    let wasm = accept_wasm();
    let mut b = Batch::new();
    b.id(1);
    b.create_function(
        "op",
        ddl::create_function("fn_alter")
            .wasm(wasm_b64(&wasm))
            .build()
            .expect("valid create function"),
    );
    let create_req = b.try_build().expect("batch request encoding");
    db.execute("testdb", &create_req).await.unwrap();

    let mut b = Batch::new();
    b.id(5);
    b.alter_function("op", ddl::alter_function("fn_alter", "now"));
    let req = b.try_build().expect("batch request encoding");
    let resp = db.execute("testdb", &req).await.unwrap();
    let rec = resp_record(&resp);
    assert_eq!(admin_str(&rec, 0), "fn_alter");
    assert_eq!(admin_str(&rec, 1), "now");

    let mut b = Batch::new();
    b.id(2);
    b.describe_function("op", ddl::describe_function("fn_alter"));
    let req = b.try_build().expect("batch request encoding");
    // The typed id-17 receipt echoes the committed optimize mode.
    let resp = db.execute("testdb", &req).await.unwrap();
    let receipt = describe_function_receipt(&resp);
    assert_eq!(receipt.name, "fn_alter");
    assert_eq!(receipt.optimize, FunctionTierMode::Now);
}

// ═══════════════════════════════════════════════════════════════════════
// 6. create_function lang/optimize rejections with exact messages
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn create_lang_shamir_with_wasm_payload_is_rejected() {
    let db = setup_db().await;
    let wasm = accept_wasm();
    let mut b = Batch::new();
    b.id(1);
    b.create_function(
        "op",
        ddl::create_function("fn_shamir_wasm")
            .wasm(wasm_b64(&wasm))
            .lang("shamir")
            .build()
            .expect("valid create function"),
    );
    let req = b.try_build().expect("batch request encoding");
    let err = db.execute("testdb", &req).await.unwrap_err();
    assert!(
        err.to_string().contains("requires the \"source\" field"),
        "got: {err}"
    );
}

#[tokio::test]
async fn create_lang_shamir_compiles_and_succeeds() {
    let db = setup_db().await;
    let mut b = Batch::new();
    b.id(1);
    b.create_function(
        "op",
        ddl::create_function("fn_shamir")
            .source("@entry scalar five() -> i64 { return 5; }")
            .lang("shamir")
            .build()
            .expect("valid create function"),
    );
    let req = b.try_build().expect("batch request encoding");
    let resp = db.execute("testdb", &req).await.unwrap();
    let rec = resp_record(&resp);
    assert_eq!(admin_str(&rec, 0), "fn_shamir");
}

#[tokio::test]
async fn check_lang_shamir_source_reports_and_persists_nothing() {
    let db = setup_db().await;
    let before = db.list_functions().await.unwrap();

    let mut b = Batch::new();
    b.id(4);
    b.try_check_function(
        "op",
        ddl::check_function()
            .source("@entry scalar five() -> i64 { return 5; }")
            .lang("shamir"),
    )
    .expect("valid check function");
    let req = b.try_build().expect("batch request encoding");
    let resp = db.execute("testdb", &req).await.unwrap();
    let rec = resp_record(&resp);

    assert!(admin_bool(&rec, 0));
    assert!(admin_int(&rec, 1) > 0);
    // A check must not persist anything: the catalogue is unchanged.
    assert_eq!(db.list_functions().await.unwrap(), before);
}

#[tokio::test]
async fn create_lang_shamir_compile_error_is_a_positioned_code_string() {
    let db = setup_db().await;
    let before = db.list_functions().await.unwrap();

    let mut b = Batch::new();
    b.id(1);
    b.create_function(
        "op",
        ddl::create_function("fn_broken")
            .source("@entry scalar x( -> i64 { }")
            .lang("shamir")
            .build()
            .expect("valid create function"),
    );
    let req = b.try_build().expect("batch request encoding");
    let err = db.execute("testdb", &req).await.unwrap_err();
    // Diagnostics render as `CODE:line:column: message`; the broken token is
    // on line 1.
    assert!(err.to_string().contains(":1:"), "got: {err}");
    assert_eq!(db.list_functions().await.unwrap(), before);
}

#[tokio::test]
async fn create_lang_shamir_procedure_with_database_calls_succeeds() {
    let db = setup_db().await;

    let mut b = Batch::new();
    b.id(1);
    b.create_function(
        "op",
        ddl::create_function("fn_procedure")
            .source(
                "@entry procedure find(key: i64) -> i64 { let user: { id: i64 }? = db_get(\"users\", key); if (is_null(user)) { return -1; } return unwrap(user).id; }",
            )
            .lang("shamir")
            .build()
            .expect("valid create function"),
    );
    let req = b.try_build().expect("batch request encoding");
    let resp = db.execute("testdb", &req).await.unwrap();
    let rec = resp_record(&resp);
    // Derivation: procedures compile at the procedures stage the facade uses.
    assert_eq!(admin_str(&rec, 0), "fn_procedure");
}

#[tokio::test]
async fn create_lang_shamir_scalar_with_database_calls_is_rejected_with_t007() {
    let db = setup_db().await;
    let before = db.list_functions().await.unwrap();

    let mut b = Batch::new();
    b.id(1);
    b.create_function(
        "op",
        ddl::create_function("fn_scalar_db")
            .source(
                "@entry scalar probe() -> i64 { let rows: [{ id: i64 }] = db_query(\"users\", null); return 1; }",
            )
            .lang("shamir")
            .build()
            .expect("valid create function"),
    );
    let req = b.try_build().expect("batch request encoding");
    let err = db.execute("testdb", &req).await.unwrap_err();
    // Derivation: a scalar entry may not use the stage-2 intrinsics.
    assert!(err.to_string().contains("T007"), "got: {err}");
    assert_eq!(db.list_functions().await.unwrap(), before);
}

#[tokio::test]
async fn create_lang_rust_with_wasm_payload_is_rejected() {
    let db = setup_db().await;
    let wasm = accept_wasm();
    let mut b = Batch::new();
    b.id(1);
    b.create_function(
        "op",
        ddl::create_function("fn_mismatch")
            .wasm(wasm_b64(&wasm))
            .lang("rust")
            .build()
            .expect("valid create function"),
    );
    let req = b.try_build().expect("batch request encoding");
    let err = db.execute("testdb", &req).await.unwrap_err();
    assert!(
        err.to_string().contains("requires the \"source\" field"),
        "got: {err}"
    );
}

#[tokio::test]
async fn create_unknown_lang_is_rejected() {
    let db = setup_db().await;
    let wasm = accept_wasm();
    let mut b = Batch::new();
    b.id(1);
    b.create_function(
        "op",
        ddl::create_function("fn_unknown_lang")
            .wasm(wasm_b64(&wasm))
            .lang("python")
            .build()
            .expect("valid create function"),
    );
    let req = b.try_build().expect("batch request encoding");
    let err = db.execute("testdb", &req).await.unwrap_err();
    assert!(err.to_string().contains("unknown lang"), "got: {err}");
}

#[tokio::test]
async fn create_unknown_optimize_is_rejected() {
    let db = setup_db().await;
    let wasm = accept_wasm();
    let mut b = Batch::new();
    b.id(1);
    b.create_function(
        "op",
        ddl::create_function("fn_unknown_opt")
            .wasm(wasm_b64(&wasm))
            .optimize("sometimes")
            .build()
            .expect("valid create function"),
    );
    let req = b.try_build().expect("batch request encoding");
    let err = db.execute("testdb", &req).await.unwrap_err();
    assert!(err.to_string().contains("unknown optimize"), "got: {err}");
}

// ═══════════════════════════════════════════════════════════════════════
// 7. describe / export / alter permission denials for a non-privileged actor
// ═══════════════════════════════════════════════════════════════════════

#[tokio::test]
async fn describe_export_alter_denied_for_non_privileged_actor() {
    let db = setup_db().await;

    // Open the db so traversal is NOT the blocker: the denial must come
    // from the function resource's own owner-only meta (System-owned).
    db.set_resource_meta(&ResourcePath::database("testdb"), &ResourceMeta::open())
        .await
        .unwrap();

    let wasm = accept_wasm();
    let mut b = Batch::new();
    b.id(1);
    b.create_function(
        "op",
        ddl::create_function("fn_guarded")
            .wasm(wasm_b64(&wasm))
            .build()
            .expect("valid create function"),
    );
    let create_req = b.try_build().expect("batch request encoding");
    db.execute("testdb", &create_req).await.unwrap();

    let user = shamir_types::access::Actor::User(42);

    let mut b = Batch::new();
    b.id(2);
    b.describe_function("op", ddl::describe_function("fn_guarded"));
    let req = b.try_build().expect("batch request encoding");
    let err = db
        .execute_as(user.clone(), "testdb", &req)
        .await
        .unwrap_err();
    assert_eq!(
        err.code(),
        Some("access_denied"),
        "describe_function: {err}"
    );
    assert!(
        err.to_string().contains("access denied"),
        "describe_function must be denied, got: {err}"
    );

    let mut b = Batch::new();
    b.id(3);
    b.export_function("op", ddl::export_function("fn_guarded"));
    let req = b.try_build().expect("batch request encoding");
    let err = db
        .execute_as(user.clone(), "testdb", &req)
        .await
        .unwrap_err();
    assert_eq!(err.code(), Some("access_denied"), "export_function: {err}");
    assert!(
        err.to_string().contains("access denied"),
        "export_function must be denied, got: {err}"
    );

    let mut b = Batch::new();
    b.id(5);
    b.alter_function("op", ddl::alter_function("fn_guarded", "now"));
    let req = b.try_build().expect("batch request encoding");
    let err = db.execute_as(user, "testdb", &req).await.unwrap_err();
    assert_eq!(err.code(), Some("access_denied"), "alter_function: {err}");
    assert!(
        err.to_string().contains("access denied"),
        "alter_function must be denied, got: {err}"
    );
}
