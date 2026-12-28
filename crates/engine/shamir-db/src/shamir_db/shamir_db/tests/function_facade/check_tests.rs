use shamir_engine::function::{ModuleHash, TierMode};

use super::support::{annotated_wasm, echo_wasm, simd_wasm};
use crate::access::{Actor, ResourceMeta, ResourcePath};
use crate::shamir_db::{FunctionSource, ShamirDb};

async fn sorted_names(db: &ShamirDb) -> Vec<String> {
    db.list_functions().await.expect("list")
}

async fn assert_no_rows(db: &ShamirDb) {
    assert!(db
        .system_store()
        .load_functions()
        .await
        .expect("load rows")
        .is_empty());
}

#[tokio::test]
async fn check_reports_module_and_leaves_no_row_or_registry_entry() {
    let db = ShamirDb::init_memory().await.expect("init");
    let before = sorted_names(&db).await;
    let wasm = annotated_wasm();

    let report = db
        .check_function(FunctionSource::Wasm(&wasm), TierMode::Auto)
        .await
        .expect("check");

    assert_eq!(report.abi_version, 1);
    assert_eq!(report.origin_claim.as_deref(), Some("external"));
    assert_eq!(report.byte_size, wasm.len());
    assert_eq!(report.hash, ModuleHash::of(&wasm));
    assert_no_rows(&db).await;
    assert_eq!(sorted_names(&db).await, before);
}

#[tokio::test]
async fn check_surfaces_admission_and_contract_failures() {
    let db = ShamirDb::init_memory().await.expect("init");
    let empty = wat::parse_str("(module)").expect("empty module");

    let simd = db
        .check_function(FunctionSource::Wasm(&simd_wasm()), TierMode::Auto)
        .await;
    let contract = db
        .check_function(FunctionSource::Wasm(&empty), TierMode::Auto)
        .await;

    assert!(simd.is_err(), "simd module must be rejected");
    assert!(contract.is_err(), "module without exports must be rejected");
    assert_no_rows(&db).await;
}

#[tokio::test]
async fn check_source_refused_and_shamir_denied_without_compiler_execute_but_wasm_allowed() {
    let db = ShamirDb::init_memory().await.expect("init");
    db.set_resource_meta(
        &ResourcePath::WasmCompiler,
        &ResourceMeta {
            owner: Actor::User(1),
            group: None,
            mode: 0o700,
        },
    )
    .await
    .expect("set meta");

    // Rust source is now refused outright — the server never compiles it.
    let err = db
        .check_function_as(
            Actor::User(2),
            FunctionSource::Source("pub fn f() {}"),
            TierMode::Auto,
        )
        .await
        .expect_err("source check must be refused");
    let msg = err.to_string();
    assert!(msg.contains("Rust source is not supported"), "got: {msg}");
    assert!(!msg.contains("toolchain"), "got: {msg}");

    // The shamir path still routes through the WasmCompiler EXECUTE gate.
    let err = db
        .check_function_as(
            Actor::User(2),
            FunctionSource::Shamir("@entry scalar f() -> i64 { return 1; }"),
            TierMode::Auto,
        )
        .await
        .expect_err("shamir check must be denied without EXECUTE");
    let msg = err.to_string();
    assert!(
        msg.contains("access denied") && msg.contains("EXECUTE"),
        "got: {msg}"
    );

    let report = db
        .check_function_as(
            Actor::User(2),
            FunctionSource::Wasm(&echo_wasm()),
            TierMode::Auto,
        )
        .await
        .expect("plain Create holder may check wasm");
    assert_eq!(report.hash, ModuleHash::of(&echo_wasm()));
}

#[tokio::test]
async fn check_rejects_oversize_source_without_toolchain() {
    let db = ShamirDb::init_memory().await.expect("init");
    let limit = db.wasm_engine.admission_limits().max_source_bytes;
    let source = "a".repeat(limit + 1);

    // Rust source is refused outright, regardless of size.
    let err = db
        .check_function(FunctionSource::Source(&source), TierMode::Auto)
        .await
        .expect_err("source check must be refused");
    let msg = err.to_string();
    assert!(msg.contains("Rust source is not supported"), "got: {msg}");

    // The shamir path still enforces the size limit in-process (no cargo).
    let err = db
        .check_function(FunctionSource::Shamir(&source), TierMode::Auto)
        .await
        .expect_err("oversize shamir source must fail");
    let msg = err.to_string();
    assert!(msg.contains("limit"), "got: {msg}");
    assert!(!msg.contains("toolchain"), "got: {msg}");
}

#[tokio::test]
async fn check_accepts_every_optimize_mode() {
    let db = ShamirDb::init_memory().await.expect("init");
    let wasm = echo_wasm();
    let expected = ModuleHash::of(&wasm);

    for mode in [TierMode::Never, TierMode::Now] {
        let report = db
            .check_function(FunctionSource::Wasm(&wasm), mode)
            .await
            .expect("check");
        assert_eq!(report.hash, expected);
    }
}

#[tokio::test]
async fn saturated_compile_gate_prevents_callable_snapshot() {
    let db = ShamirDb::init_memory().await.expect("init");
    let store = db.system_store();
    let limits = db.wasm_engine.admission_limits();
    let mut held = Vec::new();
    for _ in 0..limits.max_concurrent_compiles.max(1) {
        held.push(
            db.wasm_engine
                .clone()
                .acquire_compile_permit()
                .await
                .unwrap(),
        );
    }
    // The identifier triggers the conservative call scan even with no callees.
    let check = || {
        db.check_function(
            FunctionSource::Shamir("@entry scalar caller() -> i64 { return 1; }"),
            TierMode::Auto,
        )
    };
    store.reset_function_catalogue_reads();
    tokio::time::pause();
    let start = tokio::time::Instant::now();
    assert!(check().await.is_err());
    assert!(start.elapsed() >= limits.max_compile_time);
    assert_eq!(store.function_catalogue_read_count(), 0);
    tokio::time::resume();
    drop(held.pop().expect("one free slot"));
    check().await.expect("one slot covers snapshot and compile");
    assert_eq!(store.function_catalogue_read_count(), 1);
}
