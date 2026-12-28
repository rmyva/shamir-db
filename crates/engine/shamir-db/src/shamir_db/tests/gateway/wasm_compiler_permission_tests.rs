//! Task #607 — `ResourcePath::WasmCompiler` permission gate.
//!
//! Compiling Rust source into WASM runs a host compiler process; per the
//! user's explicit direction this is gated as a separate POSIX-style
//! permission (Execute bit on the `WasmCompiler` singleton, System-owned
//! `0o700` by default) rather than folded into `FunctionNamespace`'s bare
//! Create right, and NOT via OS-level sandboxing.

use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;

use crate::access::Action;
use crate::shamir_db::{FunctionSource, ShamirDb};
use shamir_engine::function::{CreateFunctionOptions, TierMode};
use shamir_types::access::{Actor, ResourceMeta, ResourcePath};
use shamir_wasm_test_compiler::{compile_rust_source, TestCompileError};

const SHAMIR_SOURCE: &str = "@entry scalar five() -> i64 { return 5; }";

/// `chmod compiler://` through the ordinary access operation.
async fn chmod_compiler(db: &ShamirDb, actor: Actor, mode: u16) -> Result<(), String> {
    let mut batch = Batch::new();
    batch.id(1);
    let op = ddl::chmod(ddl::res::compiler(), mode)
        .hmac("unchecked in embedded use")
        .build()
        .expect("chmod builder");
    batch.chmod("cm", op);
    let request = batch.try_build().expect("chmod request");
    db.execute_as(actor, "testdb", &request)
        .await
        .map(|_| ())
        .map_err(|error| error.code().unwrap_or("uncoded").to_string())
}

async fn compiles(db: &ShamirDb, actor: Actor) -> Result<(), String> {
    db.check_function_as(actor, FunctionSource::Shamir(SHAMIR_SOURCE), TierMode::Auto)
        .await
        .map(|_| ())
        .map_err(|error| error.to_string())
}

const DOUBLE_SOURCE: &str = r#"
use shamir::prelude::*;

#[shamir::function]
pub async fn double(_ctx: Ctx, _batch: Batch, params: Params) -> Result<Value> {
    let n: i64 = params.i64("n")?;
    Ok(Value::Int(n * 2))
}
"#;

// ============================================================================
// 1. Default meta: absent settings key -> System-owned, 0o700.
// ============================================================================

#[tokio::test]
async fn wasm_compiler_meta_defaults_to_system_0o700() {
    let shamir = ShamirDb::init_memory().await.unwrap();

    let meta = shamir
        .resource_meta(&ResourcePath::WasmCompiler)
        .await
        .unwrap();
    assert_eq!(meta.owner, Actor::System);
    assert_eq!(meta.group, None);
    assert_eq!(meta.mode, 0o700);
}

// ============================================================================
// 2. Under the default only a superuser may compile; an administrator opens it
//    with `chmod compiler://`, and nobody else can.
// ============================================================================

#[tokio::test]
async fn compiler_is_closed_by_default_and_opened_by_chmod() {
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.create_db("testdb").await.unwrap();
    let user = Actor::User(123);

    let denied = compiles(&shamir, user.clone()).await.unwrap_err();
    assert!(
        denied.contains("access denied") && denied.contains("EXECUTE"),
        "got: {denied}"
    );
    compiles(&shamir, Actor::Admin(1))
        .await
        .expect("a superuser compiles under the default");

    assert_eq!(
        chmod_compiler(&shamir, user.clone(), 0o777).await,
        Err("access_denied".to_string())
    );
    chmod_compiler(&shamir, Actor::Admin(1), 0o711)
        .await
        .expect("a superuser opens the compiler");
    compiles(&shamir, user)
        .await
        .expect("an opened compiler admits the user");
}

/// A database that stored the old `0o755` keeps it until someone changes it.
#[tokio::test]
async fn stored_compiler_meta_is_honoured_as_written() {
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir
        .set_resource_meta(
            &ResourcePath::WasmCompiler,
            &ResourceMeta {
                owner: Actor::System,
                group: None,
                mode: 0o755,
            },
        )
        .await
        .unwrap();

    shamir
        .authorize_access(
            &Actor::User(123),
            &ResourcePath::WasmCompiler,
            Action::Execute,
        )
        .await
        .expect("a stored 0o755 still grants Execute");
}

// ============================================================================
// 3. After tightening to 0o700 (owner-only), the same non-owner actor is
//    denied `Execute`.
// ============================================================================

#[tokio::test]
async fn non_owner_actor_denied_execute_after_owner_only_mode() {
    let shamir = ShamirDb::init_memory().await.unwrap();
    let owner = Actor::User(1);
    let actor = Actor::User(123);

    shamir
        .set_resource_meta(
            &ResourcePath::WasmCompiler,
            &ResourceMeta {
                owner,
                group: None,
                mode: 0o700,
            },
        )
        .await
        .unwrap();

    let result = shamir
        .authorize_access(&actor, &ResourcePath::WasmCompiler, Action::Execute)
        .await;
    assert!(
        result.is_err(),
        "0o700 restricts Execute to the owner; non-owner must be denied"
    );
}

// ============================================================================
// 4. End-to-end: FunctionSource::Shamir compilation is denied BEFORE the
//    in-process compile under a 0o700-hardened WasmCompiler for a non-owner
//    actor, and succeeds once the compiler is opened to others.
// ============================================================================

#[tokio::test]
async fn create_function_from_shamir_source_denied_under_hardened_wasm_compiler() {
    let shamir = ShamirDb::init_memory().await.unwrap();
    let owner = Actor::User(1);
    let actor = Actor::User(999);

    shamir
        .set_resource_meta(
            &ResourcePath::WasmCompiler,
            &ResourceMeta {
                owner,
                group: None,
                mode: 0o700,
            },
        )
        .await
        .unwrap();

    let err = shamir
        .create_function_with_opts_as(
            "double_denied",
            FunctionSource::Shamir(SHAMIR_SOURCE),
            CreateFunctionOptions::default(),
            actor,
        )
        .await
        .unwrap_err();

    let msg = err.to_string();
    assert!(
        msg.contains("access denied") && msg.contains("EXECUTE"),
        "expected a permission-denial error (access denied / EXECUTE) BEFORE \
         compilation was attempted, got: {msg}"
    );
    assert!(
        !msg.contains("toolchain"),
        "expected the permission gate to fire before any toolchain check, got: {msg}"
    );
}

#[tokio::test]
async fn create_function_from_shamir_source_succeeds_under_an_opened_wasm_compiler() {
    let shamir = ShamirDb::init_memory().await.unwrap();
    let actor = Actor::User(999);
    shamir
        .set_resource_meta(&ResourcePath::WasmCompiler, &ResourceMeta::open())
        .await
        .unwrap();

    // The shamir source compiles in-process — no external toolchain needed.
    shamir
        .create_function_with_opts_as(
            "double_allowed",
            FunctionSource::Shamir(SHAMIR_SOURCE),
            CreateFunctionOptions::default(),
            actor,
        )
        .await
        .expect("an opened compiler admits the shamir source");
}

// ============================================================================
// 5. FunctionSource::Wasm path does NOT require WasmCompiler permission at
//    all — even under a 0o700-hardened WasmCompiler owned by someone else,
//    uploading a pre-compiled WASM binary must still succeed.
// ============================================================================

#[tokio::test]
async fn create_function_from_wasm_does_not_require_wasm_compiler_permission() {
    let shamir = ShamirDb::init_memory().await.unwrap();
    let owner = Actor::User(1);
    let actor = Actor::User(999);

    shamir
        .set_resource_meta(
            &ResourcePath::WasmCompiler,
            &ResourceMeta {
                owner,
                group: None,
                mode: 0o700,
            },
        )
        .await
        .unwrap();

    // A minimal (invalid-as-a-module, but that's fine — we only care that
    // the permission gate itself is not consulted for the Wasm path) byte
    // sequence would fail at `WasmFunction::from_binary` validation, not at
    // the permission gate. Use a real precompiled wasm instead so the call
    // can succeed end-to-end without a toolchain dependency.
    let wasm = match compile_rust_source(DOUBLE_SOURCE) {
        Ok(w) => w,
        Err(TestCompileError::ToolchainUnavailable(msg))
            if std::env::var_os("SHAMIR_REQUIRE_WASM_TOOLCHAIN").is_none() =>
        {
            eprintln!(
                "SKIP create_function_from_wasm_does_not_require_wasm_compiler_permission: {msg}"
            );
            return;
        }
        Err(e) => panic!("compile failed: {e}"),
    };

    let result = shamir
        .create_function_from_wasm_as("double_wasm_upload", &wasm, false, actor)
        .await;
    assert!(
        result.is_ok(),
        "FunctionSource::Wasm must not require WasmCompiler Execute permission; got {result:?}"
    );
}

// ============================================================================
// 6. Card RV-WASM-HOST-9D8C5F97 — the validator Source path must be gated by
//    the same WasmCompiler permission as the function Source path.
// ============================================================================

#[tokio::test]
async fn create_validator_9d8c5f97_source_denied_under_hardened_wasm_compiler() {
    let shamir = ShamirDb::init_memory().await.unwrap();
    let owner = Actor::User(1);
    let actor = Actor::User(999);

    shamir
        .set_resource_meta(
            &ResourcePath::WasmCompiler,
            &ResourceMeta {
                owner,
                group: None,
                mode: 0o700,
            },
        )
        .await
        .unwrap();

    // Legacy Rust source is refused outright — no permission gate, no cargo.
    let err = shamir
        .create_validator_from_source_as("val_denied", DOUBLE_SOURCE, false, actor.clone())
        .await
        .unwrap_err();
    let msg = err.to_string();
    assert!(msg.contains("Rust source is not supported"), "got: {msg}");
    assert!(!msg.contains("toolchain"), "got: {msg}");

    // The shamir validator path still routes through the WasmCompiler
    // EXECUTE gate before its in-process compile.
    let err = shamir
        .create_validator_from_shamir_source_as("val_shamir", SHAMIR_SOURCE, false, actor)
        .await
        .unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("access denied") && msg.contains("EXECUTE"),
        "expected a permission-denial error (access denied / EXECUTE) BEFORE \
         compilation was attempted, got: {msg}"
    );
}

#[tokio::test]
async fn create_validator_9d8c5f97_wasm_does_not_require_wasm_compiler_permission() {
    let shamir = ShamirDb::init_memory().await.unwrap();
    let owner = Actor::User(1);
    let actor = Actor::User(999);

    shamir
        .set_resource_meta(
            &ResourcePath::WasmCompiler,
            &ResourceMeta {
                owner,
                group: None,
                mode: 0o700,
            },
        )
        .await
        .unwrap();

    let wasm = wat::parse_str(
        r#"(module
            (memory (export "memory") 2)
            (func (export "shamir_alloc") (param i32) (result i32) i32.const 1024)
            (func (export "shamir_call") (param i32 i32) (result i64) i64.const 0)
        )"#,
    )
    .unwrap();

    let result = shamir
        .create_validator_from_wasm_as("val_wasm_upload", &wasm, false, actor)
        .await;
    assert!(
        result.is_ok(),
        "validator FunctionSource::Wasm must not require WasmCompiler Execute \
         permission; got {result:?}"
    );
}
