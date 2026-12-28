//! Rust-fixture → WASM compile pipeline, moved from
//! `shamir-wasm-host/src/compile.rs` (lane #2657). Test-only: the server
//! never starts a compiler process; modules are uploaded as `wasm`.
//!
//! The pipeline scaffolds a temporary crate that depends on `shamir-sdk`
//! by absolute path, prepends the `use shamir_sdk as shamir;` alias the
//! macro expects, and builds it with `cargo build --target
//! wasm32-unknown-unknown --release` under a scrubbed environment, a
//! forbidden-macro scan (`crate::scanner`) and a wall-clock timeout
//! enforced through `shamir-proc-tree`'s bounded process-tree teardown.

use crate::error::TestCompileError;
use crate::scanner::find_forbidden_macro;
use shamir_proc_tree::{supervise_bounded, ProcessTree, TeardownFaults};
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Duration;

/// Maximum wall-clock time a guest `cargo build` may take before it is
/// killed and reported as a compile timeout.
///
/// Compiling a small `cdylib` crate with `opt-level="z"` + LTO typically
/// lands in the low tens of seconds even on a cold cache; 120 s leaves a
/// generous margin while still bounding the worst case.
pub const WASM_COMPILE_TIMEOUT: Duration = Duration::from_secs(120);

/// Compile a Rust source string into a `.wasm` binary.
///
/// The source should contain a `#[shamir::function]`-annotated async function.
/// A `use shamir_sdk as shamir;` statement is prepended automatically.
///
/// Returns [`TestCompileError::ToolchainUnavailable`] if `cargo` or the
/// `wasm32-unknown-unknown` target is missing, or
/// [`TestCompileError::Compile`] on compilation failure (including
/// forbidden-macro rejection and compile timeout).
// NOTE: sync and blocking (up to 120 s on the caller's thread). Async test
// callers must wrap in `tokio::task::spawn_blocking` themselves — this
// crate intentionally has no runtime dependency.
#[doc(hidden)]
pub fn compile_rust_source(source: &str) -> Result<Vec<u8>, TestCompileError> {
    compile_rust_source_with_timeout(source, WASM_COMPILE_TIMEOUT)
}

/// Same as [`compile_rust_source`] but with an explicit compile timeout.
///
/// Tests can pass a tiny timeout to exercise the kill path without waiting
/// minutes for a pathological build.
pub fn compile_rust_source_with_timeout(
    source: &str,
    timeout: Duration,
) -> Result<Vec<u8>, TestCompileError> {
    compile_rust_source_with_options(source, timeout, &RustCompileOptions::default())
}

/// Host-controlled compilation configuration. The SDK directory must be trusted
/// and contain a version-matched source bundle. For the shipped SDK, copy its
/// containing Cargo workspace and sibling crates: shamir-sdk-macros,
/// shamir-query-builder, shamir-query-builder-macros, shamir-query-types,
/// shamir-collections and shamir-types. Workspace inheritance must resolve.
/// Cargo checks manifest versions and remaining transitive dependencies; registry
/// dependency resolution retains the existing Cargo cache/network behavior.
#[derive(Debug, Clone, Default)]
pub struct RustCompileOptions {
    pub sdk_dir: Option<PathBuf>,
}

/// Compile with explicit SDK configuration and timeout.
pub fn compile_rust_source_with_options(
    source: &str,
    timeout: Duration,
    options: &RustCompileOptions,
) -> Result<Vec<u8>, TestCompileError> {
    // 1. Forbidden-macro scan — reject before we ever spawn cargo.
    if let Some(macro_name) = find_forbidden_macro(source) {
        return Err(TestCompileError::Compile(format!(
            "forbidden macro `{macro_name}!` in function source — file/env \
             access at compile time is not permitted"
        )));
    }

    let sdk_path = resolve_sdk_dir(options, std::env::var_os("SHAMIR_WASM_SDK_DIR"))?;
    let sdk_display = manifest_path(&sdk_path)?;
    check_toolchain()?;

    let tmpdir = tempfile::TempDir::new()
        .map_err(|e| TestCompileError::Compile(format!("temp dir: {e}")))?;

    let crate_name = format!(
        "shamir_fn_{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
    );

    // Write Cargo.toml — includes a size-optimised release profile so the
    // guest .wasm is as small as possible (P3 of WASM_SLIMMING.md).
    let cargo_toml = format!(
        r#"[package]
name = "{crate_name}"
version = "0.1.0"
edition = "2021"

[lib]
crate-type = ["cdylib"]

[dependencies]
shamir-sdk = {{ path = {sdk_display}, version = "={}" }}

[profile.release]
opt-level = "z"
lto = true
codegen-units = 1
panic = "abort"
strip = true
"#,
        env!("CARGO_PKG_VERSION"),
    );
    fs::write(tmpdir.path().join("Cargo.toml"), cargo_toml)
        .map_err(|e| TestCompileError::Compile(format!("write Cargo.toml: {e}")))?;

    // Write src/lib.rs — prepend the `use shamir_sdk as shamir;` alias.
    fs::create_dir_all(tmpdir.path().join("src"))
        .map_err(|e| TestCompileError::Compile(format!("create src dir: {e}")))?;
    let lib_rs = format!("use shamir_sdk as shamir;\n{source}");
    fs::write(tmpdir.path().join("src").join("lib.rs"), lib_rs)
        .map_err(|e| TestCompileError::Compile(format!("write lib.rs: {e}")))?;

    // Build. Explicit --target-dir ensures the WASM artifact lands inside
    // the temp directory even when a workspace-level CARGO_TARGET_DIR or
    // [build] target-dir is configured.
    let target_dir = tmpdir.path().join("target");
    let mut cmd = Command::new("cargo");
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cargo_build_args(&mut cmd, &tmpdir.path().join("Cargo.toml"), &target_dir);
    cmd
        // CRIT-6 part A: scrub the environment. `env_clear` drops every
        // inherited variable; we then re-add only the allowlist built by
        // `scrubbed_env` (PATH, temp dirs, cargo/rustup homes). No host
        // secret can reach the guest compiler.
        .env_clear()
        .env_remove("CARGO_TARGET_DIR");
    for (k, v) in scrubbed_env() {
        cmd.env(k, v);
    }

    let (mut child, tree) = ProcessTree::spawn(&mut cmd)
        .map_err(|e| TestCompileError::Compile(format!("cargo invocation: {e}")))?;
    let (out, err) = (child.stdout.take(), child.stderr.take());
    let output = supervise_bounded(
        child,
        tree,
        out,
        err,
        timeout,
        TeardownFaults::default(),
        64 * 1024,
    )
    .map_err(TestCompileError::Compile)?;
    let status = output.status;
    let stderr = output.stderr;

    if !status.success() {
        let stderr_text = String::from_utf8_lossy(&stderr);
        return Err(TestCompileError::Compile(format!(
            "cargo build failed using SDK bundle {} (expected shamir-sdk version {}):\n{stderr_text}\nEnsure the trusted bundle includes its containing workspace and all sibling path dependencies, with matching versions.",
            sdk_path.display(), env!("CARGO_PKG_VERSION")
        )));
    }

    // Read the produced .wasm.
    let wasm_path = tmpdir
        .path()
        .join("target")
        .join("wasm32-unknown-unknown")
        .join("release")
        .join(&crate_name)
        .with_extension("wasm");

    let wasm_bytes = fs::read(&wasm_path)
        .map_err(|e| TestCompileError::Compile(format!("read wasm output: {e}")))?;

    // P2 of WASM_SLIMMING.md — optional `wasm-opt -Oz` post-processing.
    // If binaryen is not installed the unoptimized artifact is returned as-is.
    let wasm_bytes = maybe_wasm_opt(wasm_bytes, tmpdir.path())?;

    Ok(wasm_bytes)
}

/// Resolve the trusted SDK source bundle directory: explicit option, then
/// `SHAMIR_WASM_SDK_DIR`, then the sibling `shamir-sdk` of this crate —
/// verifying the workspace layout the guest build depends on.
// Public (hidden) so the moved SDK-resolution tests can call it directly.
#[doc(hidden)]
pub fn resolve_sdk_dir(
    options: &RustCompileOptions,
    env_dir: Option<std::ffi::OsString>,
) -> Result<PathBuf, TestCompileError> {
    let path = options
        .sdk_dir
        .clone()
        .or_else(|| env_dir.map(PathBuf::from))
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join("..")
                .join("wasm")
                .join("shamir-sdk")
        });
    let resolved = path.canonicalize().map_err(|error| {
        TestCompileError::Compile(format!(
            "SDK directory {} unavailable: {error}; set RustCompileOptions::sdk_dir or SHAMIR_WASM_SDK_DIR to a trusted version-matched SDK source bundle",
            path.display()
        ))
    })?;
    for required in [
        resolved.join("Cargo.toml"),
        resolved.join("src/lib.rs"),
        resolved.join("../shamir-sdk-macros/Cargo.toml"),
        resolved.join("../../query/shamir-query-builder/Cargo.toml"),
        resolved.join("../../query/shamir-query-builder-macros/Cargo.toml"),
        resolved.join("../../query/shamir-query-types/Cargo.toml"),
        resolved.join("../../foundation/shamir-collections/Cargo.toml"),
        resolved.join("../../foundation/shamir-types/Cargo.toml"),
    ] {
        if !required.is_file() {
            return Err(TestCompileError::Compile(format!(
                "invalid SDK bundle: missing {}; install the matching SDK and sibling path dependencies or set SHAMIR_WASM_SDK_DIR",
                required.display()
            )));
        }
    }
    Ok(resolved)
}

/// Render an escaped Cargo manifest path string for the given SDK path.
// Public (hidden) so the moved path-encoding tests can call it directly.
#[doc(hidden)]
pub fn manifest_path(path: &std::path::Path) -> Result<String, TestCompileError> {
    let path = path.to_str().ok_or_else(|| {
        TestCompileError::Compile(
            "SDK path is not UTF-8 and cannot be represented in Cargo.toml; choose a UTF-8 SDK path"
                .into(),
        )
    })?;
    #[cfg(windows)]
    let normalized = if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else {
        path.strip_prefix(r"\\?\").unwrap_or(path).to_owned()
    };
    #[cfg(windows)]
    let path = normalized.as_str();
    let mut escaped = String::from("\"");
    for ch in path.chars() {
        match ch {
            '\\' => escaped.push_str("\\\\"),
            '"' => escaped.push_str("\\\""),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            c if c.is_control() => escaped.push_str(&format!("\\u{:04X}", c as u32)),
            c => escaped.push(c),
        }
    }
    escaped.push('"');
    Ok(escaped)
}

/// Fixed `cargo build` invocation for the guest fixture crate.
// Public (hidden) so the moved non-UTF-8-path test can call it directly.
#[doc(hidden)]
pub fn cargo_build_args(cmd: &mut Command, manifest: &std::path::Path, target: &std::path::Path) {
    cmd.args(["build", "--target", "wasm32-unknown-unknown", "--release"])
        .arg("--manifest-path")
        .arg(manifest)
        .arg("--target-dir")
        .arg(target);
}

/// Run `wasm-opt -Oz` on the compiled WASM if binaryen is available.
///
/// Returns the optimised bytes when `wasm-opt` is found and succeeds, or the
/// original `wasm_bytes` unchanged when the tool is absent or fails.  Never
/// returns an error from wasm-opt itself — graceful degradation only.
fn maybe_wasm_opt(
    wasm_bytes: Vec<u8>,
    work_dir: &std::path::Path,
) -> Result<Vec<u8>, TestCompileError> {
    maybe_wasm_opt_with_tool(wasm_bytes, work_dir, std::ffi::OsStr::new("wasm-opt"))
}

/// [`maybe_wasm_opt`] with an explicit tool name (test seam).
// Public (hidden) so the moved optimizer-fallback test can call it directly.
#[doc(hidden)]
pub fn maybe_wasm_opt_with_tool(
    wasm_bytes: Vec<u8>,
    work_dir: &std::path::Path,
    tool: &std::ffi::OsStr,
) -> Result<Vec<u8>, TestCompileError> {
    // Quick PATH check — same style as `check_toolchain`.
    let probe = Command::new(tool).arg("--version").output();
    if probe.is_err() || !probe.as_ref().unwrap().status.success() {
        log::debug!(
            "wasm-opt not found on PATH — skipping post-optimisation (WASM returned as-is)"
        );
        return Ok(wasm_bytes);
    }

    let input = work_dir.join("raw.wasm");
    let output = work_dir.join("opt.wasm");

    fs::write(&input, &wasm_bytes)
        .map_err(|e| TestCompileError::Compile(format!("write raw.wasm for wasm-opt: {e}")))?;

    let result = Command::new(tool)
        .args(["-Oz"])
        .arg(&input)
        .arg("-o")
        .arg(&output)
        .output();

    match result {
        Ok(o) if o.status.success() => {
            let opt_bytes = fs::read(&output)
                .map_err(|e| TestCompileError::Compile(format!("read wasm-opt output: {e}")))?;
            log::debug!(
                "wasm-opt reduced WASM from {} to {} bytes",
                wasm_bytes.len(),
                opt_bytes.len(),
            );
            Ok(opt_bytes)
        }
        Ok(o) => {
            let stderr = String::from_utf8_lossy(&o.stderr);
            log::warn!(
                "wasm-opt exited with {}: {stderr} — using unoptimised WASM",
                o.status
            );
            Ok(wasm_bytes)
        }
        Err(e) => {
            log::warn!("wasm-opt invocation failed: {e} — using unoptimised WASM");
            Ok(wasm_bytes)
        }
    }
}

/// Build the allowlisted environment for the guest `cargo build`.
///
/// The child receives ONLY the variables cargo/rustc genuinely need to
/// locate the toolchain, write temp artifacts, and (when the host already
/// has them populated) read the cargo/rustup caches so every compile does
/// not re-download the registry. **No host secret is forwarded** —
/// anything matching `*_KEY`/`*_SECRET`/`*_TOKEN`/`*_PASSWORD`/
/// `DATABASE_URL` is dropped by construction (it is simply not in the
/// allowlist).
fn scrubbed_env() -> Vec<(&'static str, std::ffi::OsString)> {
    let mut env: Vec<(&'static str, std::ffi::OsString)> = Vec::new();
    // Helper: forward a var only if the host has it set.
    fn fwd(env: &mut Vec<(&'static str, std::ffi::OsString)>, name: &'static str) {
        if let Some(v) = std::env::var_os(name) {
            env.push((name, v));
        }
    }
    // Toolchain discovery — `check_toolchain` relies on PATH to find
    // `cargo`/`rustc`/`rustup`, so PATH is mandatory.
    fwd(&mut env, "PATH");
    // Windows process/DLL loading requires these to be present for almost
    // any child process to start at all (rustc/link.exe included) — a
    // fully-cleared env without them fails the child near-instantly, not
    // as a "denied" security outcome but as a broken launch. They carry
    // no secret material.
    fwd(&mut env, "SystemRoot");
    fwd(&mut env, "SystemDrive");
    fwd(&mut env, "windir");
    fwd(&mut env, "ProgramData");
    fwd(&mut env, "ProgramFiles");
    fwd(&mut env, "ProgramFiles(x86)");
    fwd(&mut env, "LOCALAPPDATA");
    fwd(&mut env, "APPDATA");
    fwd(&mut env, "ComSpec");
    fwd(&mut env, "PATHEXT");
    fwd(&mut env, "NUMBER_OF_PROCESSORS");
    fwd(&mut env, "PROCESSOR_ARCHITECTURE");
    fwd(&mut env, "OS");
    // Compiler-cache wrapper (e.g. sccache, when configured as
    // `build.rustc-wrapper` on the host) reads its own env for cache
    // location/backend config — forwarding these does not leak any
    // secret, only cache placement.
    fwd(&mut env, "RUSTC_WRAPPER");
    fwd(&mut env, "SCCACHE_DIR");
    fwd(&mut env, "SCCACHE_CACHE_SIZE");
    // Temp dirs — linker/cargo write scratch files here on both Windows
    // and Unix.
    fwd(&mut env, "TEMP");
    fwd(&mut env, "TMP");
    fwd(&mut env, "TMPDIR");
    // Home — cargo locates its registry cache (`$CARGO_HOME/registry`)
    // and rustup locates the active toolchain (`$RUSTUP_HOME`) from
    // these. `shamir-sdk` pulls `serde`/`rmp-serde` from crates.io, so a
    // cold host without these would re-download on every compile.
    fwd(&mut env, "HOME");
    fwd(&mut env, "USERPROFILE");
    fwd(&mut env, "CARGO_HOME");
    fwd(&mut env, "RUSTUP_HOME");
    fwd(&mut env, "RUSTUP_TOOLCHAIN");
    env
}

/// Verify that `cargo` exists and the `wasm32-unknown-unknown` target is
/// installed.
fn check_toolchain() -> Result<(), TestCompileError> {
    let cargo_output = Command::new("cargo")
        .arg("--version")
        .output()
        .map_err(|_| TestCompileError::ToolchainUnavailable("cargo not found on PATH".into()))?;

    if !cargo_output.status.success() {
        return Err(TestCompileError::ToolchainUnavailable(
            "cargo --version failed".into(),
        ));
    }

    let target_output = Command::new("rustup")
        .args(["target", "list", "--installed"])
        .output()
        .map_err(|_| {
            TestCompileError::ToolchainUnavailable(
                "rustup not found — cannot verify wasm32-unknown-unknown target".into(),
            )
        })?;

    let stdout = String::from_utf8_lossy(&target_output.stdout);
    if !stdout.contains("wasm32-unknown-unknown") {
        return Err(TestCompileError::ToolchainUnavailable(
            "wasm32-unknown-unknown target not installed".into(),
        ));
    }

    Ok(())
}
