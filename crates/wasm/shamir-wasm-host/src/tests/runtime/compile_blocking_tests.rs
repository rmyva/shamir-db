use super::compile_tests::DOUBLE_SOURCE;
use crate::wasm::run_compile_blocking;
use crate::FunctionError;
use shamir_wasm_test_compiler::{
    compile_rust_source, compile_rust_source_with_options, manifest_path, resolve_sdk_dir,
    RustCompileOptions, TestCompileError, WASM_COMPILE_TIMEOUT,
};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[test]
fn sdk_resolution_precedence_and_invalid_explicit() {
    let root = tempfile::tempdir().unwrap();
    let sdk = root.path().join("wasm").join("shamir-sdk");
    std::fs::create_dir_all(sdk.join("src")).unwrap();
    std::fs::write(sdk.join("Cargo.toml"), "").unwrap();
    std::fs::write(sdk.join("src/lib.rs"), "").unwrap();
    for (group, sibling) in [
        ("wasm", "shamir-sdk-macros"),
        ("query", "shamir-query-builder"),
        ("query", "shamir-query-builder-macros"),
        ("query", "shamir-query-types"),
        ("foundation", "shamir-collections"),
        ("foundation", "shamir-types"),
    ] {
        let dir = root.path().join(group).join(sibling);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Cargo.toml"), "").unwrap();
    }
    let defaults = RustCompileOptions::default();
    assert_eq!(
        resolve_sdk_dir(&defaults, Some(sdk.clone().into_os_string())).unwrap(),
        sdk.canonicalize().unwrap()
    );
    let invalid_env = root.path().join("invalid-env");
    let error = resolve_sdk_dir(&defaults, Some(invalid_env.into_os_string()))
        .unwrap_err()
        .to_string();
    assert!(error.contains("invalid-env"), "{error}");
    let options = RustCompileOptions {
        sdk_dir: Some(sdk.clone()),
    };
    assert_eq!(
        resolve_sdk_dir(&options, Some(root.path().join("invalid").into_os_string())).unwrap(),
        sdk.canonicalize().unwrap()
    );
    let invalid = RustCompileOptions {
        sdk_dir: Some(root.path().join("invalid")),
    };
    assert!(resolve_sdk_dir(&invalid, Some(sdk.clone().into_os_string())).is_err());
    std::fs::remove_file(root.path().join("foundation/shamir-types/Cargo.toml")).unwrap();
    let error = resolve_sdk_dir(&options, None).unwrap_err().to_string();
    assert!(error.contains("shamir-types"), "{error}");
}

fn copy_source_tree(source: &Path, destination: &Path) {
    std::fs::create_dir_all(destination).unwrap();
    for entry in std::fs::read_dir(source).unwrap() {
        let entry = entry.unwrap();
        let target = destination.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_source_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn copied_sdk_bundle(root: &Path) -> std::path::PathBuf {
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .parent()
        .unwrap();
    std::fs::create_dir_all(root.join("crates")).unwrap();
    std::fs::write(root.join("Cargo.toml"), "[workspace]\nmembers = [\"crates/*/*\"]\nresolver = \"2\"\n[workspace.lints.rust]\n[workspace.lints.clippy]\n[workspace.dependencies]\nbench-scale-tool = \"0.1.0\"\n").unwrap();
    for (group, name) in [
        ("wasm", "shamir-sdk"),
        ("wasm", "shamir-sdk-macros"),
        ("query", "shamir-query-builder"),
        ("query", "shamir-query-builder-macros"),
        ("query", "shamir-query-types"),
        ("foundation", "shamir-collections"),
        ("foundation", "shamir-types"),
    ] {
        let relative = Path::new("crates").join(group).join(name);
        copy_source_tree(&checkout.join(&relative), &root.join(&relative));
    }
    root.join("crates").join("wasm").join("shamir-sdk")
}

#[test]
fn copied_sdk_bundle_compiles_without_checkout() {
    let root = tempfile::tempdir().unwrap();
    let sdk = copied_sdk_bundle(root.path());
    let options = RustCompileOptions { sdk_dir: Some(sdk) };
    let wasm = match compile_rust_source_with_options(DOUBLE_SOURCE, WASM_COMPILE_TIMEOUT, &options)
    {
        Ok(wasm) => wasm,
        Err(TestCompileError::ToolchainUnavailable(msg))
            if std::env::var_os("SHAMIR_REQUIRE_WASM_TOOLCHAIN").is_none() =>
        {
            eprintln!("SKIP copied_sdk_bundle_compiles_without_checkout: {msg}");
            return;
        }
        Err(error) => {
            panic!("copied SDK bundle must compile independently of the checkout: {error}")
        }
    };
    assert!(wasm.starts_with(b"\0asm"));
}

#[test]
fn copied_sdk_version_mismatch_is_actionable() {
    let root = tempfile::tempdir().unwrap();
    let sdk = copied_sdk_bundle(root.path());
    let manifest = sdk.join("Cargo.toml");
    let contents = std::fs::read_to_string(&manifest).unwrap();
    let expected = format!("version = \"{}\"", env!("CARGO_PKG_VERSION"));
    assert!(contents.contains(&expected));
    std::fs::write(
        manifest,
        contents.replacen(&expected, "version = \"99.0.0\"", 1),
    )
    .unwrap();
    let error = match compile_rust_source_with_options(
        DOUBLE_SOURCE,
        WASM_COMPILE_TIMEOUT,
        &RustCompileOptions { sdk_dir: Some(sdk) },
    ) {
        Err(TestCompileError::ToolchainUnavailable(msg))
            if std::env::var_os("SHAMIR_REQUIRE_WASM_TOOLCHAIN").is_none() =>
        {
            eprintln!("SKIP copied_sdk_version_mismatch_is_actionable: {msg}");
            return;
        }
        Err(error) => error.to_string(),
        Ok(_) => panic!("a version-mismatched SDK bundle must not compile"),
    };
    assert!(error.contains("expected shamir-sdk version"), "{error}");
    assert!(error.contains("failed to select a version"), "{error}");
    assert!(
        error.contains("shamir-sdk") && error.contains("99.0.0"),
        "{error}"
    );
    assert!(
        error.contains(&format!("={}", env!("CARGO_PKG_VERSION"))),
        "{error}"
    );
}

#[test]
fn sdk_manifest_path_escapes_special_characters() {
    let path = std::path::Path::new("foo\"bar\nxyz");
    assert_eq!(manifest_path(path).unwrap(), "\"foo\\\"bar\\nxyz\"");
}

#[test]
fn options_reject_missing_explicit_sdk() {
    let options = RustCompileOptions {
        sdk_dir: Some(std::path::PathBuf::from("missing-sdk-directory")),
    };
    let error = compile_rust_source_with_options(DOUBLE_SOURCE, Duration::from_secs(1), &options)
        .unwrap_err();
    assert!(error.to_string().contains("SDK directory"));
}

// ============================================================================
// RV-DB-B40771A1 — fixture compile must offload (spawn_blocking wrapper)
// ============================================================================

/// Shared ticker helper: increments `counter` every 1 ms while `run` is set.
/// Spawned on the current-thread runtime BEFORE the blocking call is awaited;
/// a frozen counter during the await proves the runtime was starved.
async fn ticker_task(run: Arc<AtomicBool>, counter: Arc<AtomicU64>) {
    while run.load(Ordering::Relaxed) {
        counter.fetch_add(1, Ordering::Relaxed);
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    }
}

/// The fixture compiler is sync-only: async host tests must wrap it in
/// `tokio::task::spawn_blocking`. This helper is the canonical wrapper;
/// the starvation regression below proves the wrapper really offloads.
async fn compile_fixture(source: &str) -> Result<Vec<u8>, TestCompileError> {
    let source = source.to_string();
    tokio::task::spawn_blocking(move || compile_rust_source(&source))
        .await
        .expect("fixture compile join")
}

/// Compiling a fixture through the `spawn_blocking` wrapper must not
/// starve the async caller's thread. On a `current_thread` runtime, an
/// inline call would freeze the ticker task at its pre-compile snapshot;
/// the wrapper lets it keep ticking.
#[tokio::test(flavor = "current_thread")]
async fn rv_db_b40771a1_blocking_compile_does_not_starve_current_thread_runtime() {
    let run = Arc::new(AtomicBool::new(true));
    let counter = Arc::new(AtomicU64::new(0));
    let ticker = tokio::spawn(ticker_task(Arc::clone(&run), Arc::clone(&counter)));

    let snapshot = counter.load(Ordering::Relaxed);
    let res = compile_fixture(DOUBLE_SOURCE).await;

    match res {
        Ok(_wasm) => {
            assert!(
                counter.load(Ordering::Relaxed) > snapshot,
                "ticker must advance during the blocking compile — the \
                 compile ran inline on the async thread (no spawn_blocking)"
            );
        }
        Err(TestCompileError::ToolchainUnavailable(msg))
            if std::env::var_os("SHAMIR_REQUIRE_WASM_TOOLCHAIN").is_none() =>
        {
            run.store(false, Ordering::Relaxed);
            ticker.await.expect("ticker task should terminate");
            eprintln!(
                "SKIP rv_db_b40771a1_blocking_compile_does_not_starve_current_thread_runtime: {msg}"
            );
            return;
        }
        Err(e) => panic!("blocking compile failed: {e}"),
    }

    run.store(false, Ordering::Relaxed);
    ticker.await.expect("ticker task should terminate");
}

/// Toolchain-independent variant: `run_compile_blocking` must execute its
/// closure on the blocking thread pool, not inline on the async caller's
/// thread. The closure returns once the ticker has moved; inlined, it would
/// freeze the current-thread runtime until its bound.
#[tokio::test(flavor = "current_thread")]
async fn rv_db_b40771a1_run_compile_blocking_does_not_starve_current_thread_runtime() {
    let run = Arc::new(AtomicBool::new(true));
    let counter = Arc::new(AtomicU64::new(0));
    let ticker = tokio::spawn(ticker_task(Arc::clone(&run), Arc::clone(&counter)));

    let snapshot = counter.load(Ordering::Relaxed);
    let seen = Arc::clone(&counter);
    let res: Result<u64, FunctionError> = run_compile_blocking(move || {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while seen.load(Ordering::Relaxed) <= snapshot && std::time::Instant::now() < deadline {
            std::thread::yield_now();
        }
        Ok(42u64)
    })
    .await;

    assert_eq!(res.expect("run_compile_blocking should succeed"), 42);
    assert!(
        counter.load(Ordering::Relaxed) > snapshot,
        "ticker must advance during the blocking closure — the closure ran \
         inline on the async thread (no spawn_blocking)"
    );

    run.store(false, Ordering::Relaxed);
    ticker.await.expect("ticker task should terminate");
}
