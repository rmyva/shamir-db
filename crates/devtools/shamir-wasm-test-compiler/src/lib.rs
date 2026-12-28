#![forbid(unsafe_code)]

//! Test-only Rust-fixture → WASM compiler (lane #2657).
//!
//! Extracted from `shamir-wasm-host` so no production crate ever starts a
//! `cargo` process: the server only accepts uploaded `wasm` modules, while
//! tests that compile trusted project Rust fixtures use this crate as a
//! dev-dependency. It owns its own error type ([`TestCompileError`]) and
//! process-tree limiter (`shamir-proc-tree`) so it never depends on the
//! host crate — no dev-dep cycle.

mod compile;
mod error;
mod scanner;

pub use compile::{
    cargo_build_args, compile_rust_source, compile_rust_source_with_options,
    compile_rust_source_with_timeout, manifest_path, maybe_wasm_opt_with_tool, resolve_sdk_dir,
    RustCompileOptions, WASM_COMPILE_TIMEOUT,
};
pub use error::TestCompileError;
pub use scanner::find_forbidden_macro;
