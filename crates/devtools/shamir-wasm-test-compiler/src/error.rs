//! Own error type for the test-only fixture compiler.
//!
//! Deliberately NOT `shamir_wasm_host::FunctionError`: a dev-dependency on
//! the host from this crate (and back) would form a dev-dep cycle, and a
//! production error type must not name a compiler the server no longer
//! runs. Mapping to `FunctionError` happens at the host call sites that
//! use this crate as a dev-dependency.

/// Error produced while compiling a Rust fixture to a `.wasm` binary.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TestCompileError {
    /// `cargo`/`rustup` or the `wasm32-unknown-unknown` target is missing.
    #[error("toolchain unavailable: {0}")]
    ToolchainUnavailable(String),
    /// Compilation failed: forbidden macro, build error, timeout, I/O.
    #[error("{0}")]
    Compile(String),
}
