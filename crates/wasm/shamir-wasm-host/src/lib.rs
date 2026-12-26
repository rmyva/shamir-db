#![forbid(unsafe_code)]

//! User-defined function engine — execution model (slice 1).
//!
//! A function is an async mapping `(ctx, batch, params) -> value` evaluated
//! inside the transaction. The same contract serves every call site — batch
//! node, `where`, `set`, key generation — with the site binding `params` and
//! reinterpreting the returned value.
//!
//! This slice lands the EXECUTION MODEL: the [`ShamirFunction`] contract, a
//! lock-free [`FunctionRegistry`] (register / replace / rename / drop), and
//! the first built-in — [`Argon2idFunction`] — which runs its CPU- and
//! memory-bound KDF on `spawn_blocking` so the async runtime's worker
//! threads are never blocked.
//!
//! Subsequent slices add: Wasmtime `.cwasm` loading + the compile-on-DDL
//! pipeline, the durable function catalogue, fuel/memory limits, and the
//! real [`FnCtx`]/[`FnBatch`] bodies (DB access on the current `TxContext`
//! and the `@alias` batch namespace) — both are intentional placeholders in
//! this slice.

mod builtin;
mod compile;
mod gateway;
mod runtime;
mod wasm;

pub use builtin::{
    builtin_aggs, builtin_scalars, Argon2idFunction, CreateFunctionOptions, FunctionMeta, Security,
    Visibility,
};
pub use compile::{
    compile_rust_source, compile_rust_source_blocking, compile_rust_source_blocking_with_options,
    compile_rust_source_with_options, compile_rust_source_with_timeout, RustCompileOptions,
    WASM_COMPILE_TIMEOUT,
};
pub use gateway::{
    check_url_allowed, check_url_allowed_resolved, names_blob, DbGateway, DbGatewayError,
    EnvPolicy, HttpRequest, HttpResponse, MockDictionaryGateway, NetGateway, NetGatewayError,
    ResolvedPin, SharedMockDictionaryGateway,
};
pub use runtime::{
    BatchContext, CallLimits, FnAdapter, FnBatch, FnCtx, FnResult, FunctionError, FunctionRegistry,
    GlobalVars, GlobalsQuota, GlobalsQuotaError, Params, RegistryBinding, ResolvedStoredCall,
    ShamirFunction, StoredCallResolver,
};
pub use wasm::{
    admission_rejection_totals, admit_module, call_metrics_snapshot, check_module,
    check_shamir_source, compile_cache_metrics, create_shamir_source, verify_wasm_module,
    AdmissionError, AdmissionLimits, AdmissionPolicy, CallMetricsSnapshot, CompileCacheMetrics,
    CompileGatePermit, ModuleHash, ModuleReport, Tier, TierMode, TierOptions, TierReport,
    TierStats, UpgradeState, WasmEngine, WasmEngineOptions, WasmFunction, WasmLimits,
    ADMISSION_REJECTION_REASONS, SANCTIONED_HOST_IMPORTS,
};
// Re-export so consumers of `create_shamir_source`/`check_shamir_source` can
// name `CompileOptions` without a direct dependency on the compiler crate.
pub use shamir_lang::{CompileOptions, Stage as ShamirStage};

/// Deliberately hidden re-export of the shared owner-private directory
/// primitive. The server's online-export root validation reuses the exact
/// create/verify semantics of the wasm compile-cache directory (owner-only
/// DACL / 0700, symlink-refusing) without adding a new server →
/// `shamir-private-dir` dependency edge: the server already depends on
/// `shamir-db`, which re-exports this crate as `engine::function`.
/// All public APIs of that crate are safe; no unsafe is introduced.
#[doc(hidden)]
pub use shamir_private_dir::{create_private_dir, verify_private_dir};

#[cfg(test)]
pub(crate) use wasm::test_linker_and_store;

#[cfg(test)]
pub(crate) use wasm::FuelObserver;

#[cfg(test)]
mod tests;
