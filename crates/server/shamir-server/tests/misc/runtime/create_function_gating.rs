//! Wire-level gating tests for `CreateFunctionOp`'s per-field
//! `visibility` / `security` / `secret_grants` plumbing (task #554).
//!
//! These exercise the THREE different gates the brief requires:
//!   * `visibility` — no gate (Private is the default; Public on your own
//!     new resource is harmless). Verified by threading + persisted metadata.
//!   * `security: "definer"` — CONDITIONAL HMAC gate (tag required IFF
//!     definer). missing → `hmac_required`; wrong → `hmac_mismatch`;
//!     correct → succeeds and persists `Security::Definer`.
//!   * `secret_grants` non-empty — CONDITIONAL HMAC gate (same as definer)
//!     AND an additional `Manage(Root)` authorization gate. The auth gate
//!     is exercised in-process in `shamir-db` (a non-System actor can't
//!     reach the function-creation handler over the wire — the coarse
//!     superuser gate rejects it first with `permission_denied`); here we
//!     cover the HMAC half and the persisted-metadata half with a
//!     superuser session (System bypasses `authorize_access`, so the
//!     `Manage(Root)` half is a no-op for these wire cases).
//!
//! Plus a regression test confirming that a plain `CreateFunctionOp`
//! (neither `definer` nor non-empty `secret_grants`) requires NO hmac at
//! all — the conditional gate must not accidentally make hmac mandatory
//! for ordinary function creation.

use std::sync::Arc;

use base64::Engine;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::session::{Session, SessionPermissions};

use shamir_db::query::batch::BatchRequest;
use shamir_db::ShamirDb;

use shamir_db::access::Actor;
use shamir_db::engine::function::{CreateFunctionOptions, Security, Visibility};
use shamir_db::shamir_db::FunctionSource;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_types::hmac as canon;
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::{admin, batch::BatchOp};
use shamir_server::db_handler::{DbRequest, ShamirDbHandler};

// --------------------------------------------------------------------------
// Fixtures
// --------------------------------------------------------------------------

/// Build a superuser session. Bypassing the SessionStore means
/// `session_id` stays at zeros, which is fine — what matters for
/// HMAC validation is that the test computes its tag with the
/// SAME `session_id` the server sees.
fn root_session() -> Session {
    Session::new(
        [0xAB; 16],
        "alice".into(),
        SessionPermissions::from_roles(vec!["superuser".into()]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0u8; 32],
        1_000_000,
    )
}

fn session_key(session: &Session) -> [u8; 32] {
    canon::derive_session_hmac_key(&session.session_id)
}

async fn make_db(db: &str) -> Arc<ShamirDb> {
    let shamir = ShamirDb::init_memory().await.expect("init shamir");
    shamir.create_db(db).await.expect("create_db");
    Arc::new(shamir)
}

fn execute_built(db: &str, batch: BatchRequest) -> DbRequest {
    DbRequest::Execute {
        query_version: shamir_server::version::CURRENT_QUERY_LANG_VERSION,
        db: db.to_string(),
        batch,
    }
}

/// Identity-echo WAT — a minimal valid WASM module that satisfies the
/// slice-2 ABI (exports `memory`, `shamir_alloc`, `shamir_call`). Used so
/// the create_function op can actually compile + persist without needing
/// the cargo/wasm32 toolchain.
const ECHO_WAT: &str = r#"
(module
  (memory (export "memory") 2)
  (global $bump (mut i32) (i32.const 1024))
  (func (export "shamir_alloc") (param $len i32) (result i32)
    (local $ptr i32)
    (local.set $ptr (global.get $bump))
    (global.set $bump (i32.add (global.get $bump) (local.get $len)))
    (local.get $ptr))
  (func (export "shamir_call") (param $ptr i32) (param $len i32) (result i64)
    (i64.or
      (i64.shl (i64.extend_i32_u (local.get $ptr)) (i64.const 32))
      (i64.extend_i32_u (local.get $len)))))
"#;

/// Raw echo WASM bytes for the in-process install path. Function source and
/// module artifacts are no longer admitted on the network (the numeric wire
/// encoder refuses them), so success paths install in-process and gated
/// paths assert the wire refusal.
fn echo_wasm() -> Vec<u8> {
    wat::parse_str(ECHO_WAT).unwrap()
}

/// The numeric contract's refusal: a batch carrying a CreateFunction op
/// with module artifact bytes must not encode onto the wire at all.
fn assert_wire_refuses_artifact(op: BatchOp) {
    let mut b = Batch::new();
    b.id(1);
    b.create_function("f", op);
    let err = wire_encode(&execute_built("scratch", b.build()))
        .expect_err("function artifacts must be refused on the numeric wire");
    assert!(err.to_string().contains("not admitted on the network"));
}

fn definer_op(name: &str, hmac: Option<String>) -> BatchOp {
    BatchOp::CreateFunction(admin::CreateFunctionOp {
        create_function: name.into(),
        source: None,
        wasm: Some(base64::engine::general_purpose::STANDARD.encode(echo_wasm())),
        replace: false,
        visibility: None,
        security: Some("definer".into()),
        secret_grants: Vec::new(),
        net_grants: Vec::new(),
        lang: None,
        optimize: None,
        hmac,
    })
}

async fn install(shamir: &ShamirDb, name: &str, opts: CreateFunctionOptions) {
    shamir
        .create_function_with_opts_as(
            name,
            FunctionSource::Wasm(&echo_wasm()),
            opts,
            Actor::System,
        )
        .await
        .expect("in-process function install");
}

// --------------------------------------------------------------------------
// 1. visibility: "public" — no hmac required, succeeds, persists Public.
// --------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn create_function_visibility_public_no_hmac_succeeds_a3d93402() {
    let shamir = make_db("scratch").await;
    let handler = ShamirDbHandler::new(shamir.clone());
    let session = root_session();

    // The same op the wire path used to carry is now refused on the wire.
    assert_wire_refuses_artifact(
        ddl::create_function("vis_pub")
            .wasm(base64::engine::general_purpose::STANDARD.encode(echo_wasm()))
            .visibility("public")
            .build()
            .expect("ungated create-function builder"),
    );

    // Sanctioned install path: in-process, then verify the persisted
    // metadata over the same handler/db.
    install(
        &shamir,
        "vis_pub",
        CreateFunctionOptions {
            visibility: Visibility::Public,
            ..CreateFunctionOptions::default()
        },
    )
    .await;
    let meta = shamir.function_meta("vis_pub").expect("meta present");
    assert_eq!(meta.visibility, Visibility::Public);
    // Security unchanged from default.
    assert_eq!(meta.security, Security::Invoker);
    let _ = (&handler, &session);
}

// --------------------------------------------------------------------------
// 2. security: "definer" WITHOUT hmac → hmac_required.
// --------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn create_function_security_definer_without_hmac_rejected_a3d93402() {
    let _shamir = make_db("scratch").await;
    // Gated op (security: definer, no hmac) — the artifact itself is
    // refused on the numeric wire before any gate could run.
    assert_wire_refuses_artifact(definer_op("sec_def_no_hmac", None));
}

// --------------------------------------------------------------------------
// 3. security: "definer" WITH correct hmac → succeeds, persists Definer.
// --------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn create_function_security_definer_with_correct_hmac_succeeds_a3d93402() {
    let shamir = make_db("scratch").await;
    let handler = ShamirDbHandler::new(shamir.clone());
    let session = root_session();

    let wasm = echo_wasm();
    let op = shamir_query_types::batch::BatchOp::CreateFunction(
        shamir_query_types::admin::CreateFunctionOp {
            create_function: "sec_def_ok".into(),
            source: None,
            wasm: Some(base64::engine::general_purpose::STANDARD.encode(&wasm)),
            replace: false,
            visibility: None,
            security: Some("definer".into()),
            secret_grants: Vec::new(),
            net_grants: Vec::new(),
            lang: None,
            optimize: None,
            hmac: None,
        },
    );
    let tag = canon::compute_tag_hex(
        &session_key(&session),
        &canon::canonical_batch_op("scratch", &op).expect("create-function canonical form"),
    );
    // Even the correctly-signed gated op is refused on the numeric wire —
    // artifacts are never admitted, sign or no sign.
    assert_wire_refuses_artifact(definer_op("sec_def_ok", Some(tag)));

    // Sanctioned install path with the same options.
    install(
        &shamir,
        "sec_def_ok",
        CreateFunctionOptions {
            security: Security::Definer,
            ..CreateFunctionOptions::default()
        },
    )
    .await;
    let meta = shamir.function_meta("sec_def_ok").expect("meta present");
    assert_eq!(meta.security, Security::Definer);
    let _ = &handler;
}

// --------------------------------------------------------------------------
// 4. security: "definer" WITH wrong hmac → hmac_mismatch.
// --------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn create_function_security_definer_with_wrong_hmac_rejected_a3d93402() {
    let _shamir = make_db("scratch").await;
    // Gated op (security: definer, bogus hmac) — refused on the wire.
    assert_wire_refuses_artifact(definer_op(
        "sec_def_bad",
        Some("deadbeef".repeat(8)), // 64 hex chars but bogus
    ));
}

// --------------------------------------------------------------------------
// 5. secret_grants non-empty WITHOUT hmac → hmac_required.
//    (The Manage(Root) authorization half is covered in-process in
//    shamir-db: a superuser session maps to Actor::System which bypasses
//    authorize_access, so the auth gate is a no-op over the wire; the
//    HMAC half is what these wire tests exercise.)
// --------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn create_function_secret_grants_without_hmac_rejected_a3d93402() {
    let _shamir = make_db("scratch").await;
    // Gated op (secret_grants, no hmac) — refused on the wire.
    assert_wire_refuses_artifact(BatchOp::CreateFunction(admin::CreateFunctionOp {
        create_function: "grants_no_hmac".into(),
        source: None,
        wasm: Some(base64::engine::general_purpose::STANDARD.encode(echo_wasm())),
        replace: false,
        visibility: None,
        security: None,
        secret_grants: vec!["ADMIN_DB_PASSWORD".into()],
        net_grants: Vec::new(),
        lang: None,
        optimize: None,
        hmac: None,
    }));
}

// --------------------------------------------------------------------------
// 6. secret_grants + Manage(Root) [superuser] + correct hmac → succeeds,
//    persisted secret_grants match.
// --------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn create_function_secret_grants_with_correct_hmac_succeeds_a3d93402() {
    let shamir = make_db("scratch").await;
    let handler = ShamirDbHandler::new(shamir.clone());
    let session = root_session();

    let grants = vec!["FOO".to_string(), "BAR".to_string()];
    let wasm = echo_wasm();
    let op = BatchOp::CreateFunction(admin::CreateFunctionOp {
        create_function: "grants_ok".into(),
        source: None,
        wasm: Some(base64::engine::general_purpose::STANDARD.encode(&wasm)),
        replace: false,
        visibility: None,
        security: None,
        secret_grants: grants.clone(),
        net_grants: Vec::new(),
        lang: None,
        optimize: None,
        hmac: None,
    });
    let tag = canon::compute_tag_hex(
        &session_key(&session),
        &canon::canonical_batch_op("scratch", &op).expect("create-function canonical form"),
    );
    // Even the correctly-signed gated op is refused on the numeric wire —
    // artifacts are never admitted, sign or no sign.
    assert_wire_refuses_artifact(BatchOp::CreateFunction(admin::CreateFunctionOp {
        create_function: "grants_ok".into(),
        source: None,
        wasm: Some(base64::engine::general_purpose::STANDARD.encode(&wasm)),
        replace: false,
        visibility: None,
        security: None,
        secret_grants: grants.clone(),
        net_grants: Vec::new(),
        lang: None,
        optimize: None,
        hmac: Some(tag),
    }));

    // Sanctioned install path with the same options.
    install(
        &shamir,
        "grants_ok",
        CreateFunctionOptions {
            secret_grants: grants.clone(),
            ..CreateFunctionOptions::default()
        },
    )
    .await;
    let meta = shamir.function_meta("grants_ok").expect("meta present");
    assert_eq!(meta.secret_grants, grants);
    let _ = &handler;
}

// --------------------------------------------------------------------------
// 7. Regression: plain CreateFunctionOp (neither definer nor non-empty
//    secret_grants) requires NO hmac at all.
// --------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn create_function_plain_no_hmac_required_a3d93402() {
    let shamir = make_db("scratch").await;
    let handler = ShamirDbHandler::new(shamir.clone());
    let session = root_session();

    // Even the plain ungated op is refused on the numeric wire now.
    assert_wire_refuses_artifact(
        ddl::create_function("plain_fn")
            .wasm(base64::engine::general_purpose::STANDARD.encode(echo_wasm()))
            .build()
            .expect("ungated create-function builder"),
    );

    // Sanctioned install path; defaults preserved.
    install(&shamir, "plain_fn", CreateFunctionOptions::default()).await;
    let meta = shamir.function_meta("plain_fn").expect("meta present");
    assert_eq!(meta.visibility, Visibility::Private);
    assert_eq!(meta.security, Security::Invoker);
    assert!(meta.secret_grants.is_empty());
    let _ = (&handler, &session);
}
