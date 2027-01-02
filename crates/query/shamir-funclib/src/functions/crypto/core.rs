//! `/crypto` scalar category — pure, deterministic crypto primitives.
//!
//! Functions registered locally by `register` (plain names); `register_builtins`
//! dispatches them under the production `crypto/` folder prefix:
//! `sha256 sha512 sha3_256 blake3 hmac_sha256 ct_eq argon2id`.
//!
//! Conventions (mirroring `math.rs`):
//! - Hashes take a single `Bin` argument via [`arg_bytes`] and return the raw
//!   digest as `Bin` via [`v_bytes`].
//! - `hmac_sha256(key, msg)` takes two `Bin` arguments (key, message) and
//!   returns the 32-byte MAC as `Bin`.
//! - `ct_eq(a, b)` compares two `Bin` arguments in constant time (via `subtle`)
//!   and returns a `Bool`.
//! - `argon2id(password, salt, [memory_kb, time, parallelism, length])` is the
//!   Argon2id KDF. It is **deterministic** given its inputs (same password +
//!   salt + params → same digest), so it fits the pure-scalar contract — but
//!   it is **CPU- and memory-bound** (tens of ms at OWASP defaults). A caller
//!   dispatching it on a multi-thread Tokio runtime hands off the worker while
//!   running the call on the current thread, not the blocking pool. Do not call
//!   from a LocalSet driven by Runtime::block_on or Handle::block_on on a
//!   multi-thread runtime. On a current-thread runtime the synchronous
//!   dispatcher runs inline and warns because it can stall the sole worker.
//! - Every function here is `pure + deterministic` (no randomness, no clock),
//!   so all use [`FnEntry::pure`]. Non-deterministic procedural crypto
//!   (random / uuid) and asymmetric / PQC primitives remain out of scope.
//!
//! # `argon2id` aggregate concurrency cap (audit §2b)
//!
//! `argon2id()` is reachable as a query scalar (read filters, writes,
//! aggregates) via `ScalarResolver::call_offloaded` and from catalogue-free
//! embedder calls to `Argon2idFunction`. Without an aggregate cap on the
//! *number* of concurrent invocations, a low-privileged
//! caller can exhaust server memory by issuing many parallel `argon2id()`
//! calls (each up to [`A2_MAX_MEMORY_KB`]). The process-wide
//! [`ARGON2ID_CONCURRENCY_GATE`] (a Tokio semaphore, capacity
//! [`ARGON2ID_CONCURRENCY_CAP`]) bounds the in-flight `hash_password_into`
//! calls across ALL connections/queries: async callers acquire a place before
//! offloading, while the scalar path uses `try_acquire` and refuses with
//! [`ARGON2ID_BUSY_CODE`] (`"server_busy"`) when full.

pub use crate::scalar_resolver::{ARGON2_INLINE_ON_RUNTIME, ARGON2_INLINE_WARNING_EMITTED};

use crate::registry::{
    arg_bytes, arg_i64, v_bool, v_bytes, FnEntry, ScalarError, ScalarRegistry, ScalarResult,
};
use argon2::{Algorithm, Argon2, Params as Argon2Params, Version};
use hmac::{KeyInit, Mac, SimpleHmac};
use sha2::{Digest, Sha256, Sha512};
use sha3::Sha3_256;
use shamir_types::types::value::QueryValue;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, LazyLock};
use subtle::ConstantTimeEq;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

// Argon2id parameter defaults (OWASP interactive-login profile) and upper
// bounds (resource-exhaustion guard on untrusted input). Mirrors the engine's
// async `Argon2idFunction` so both paths agree bit-for-bit.
const A2_DEFAULT_MEMORY_KB: u32 = 19_456;
const A2_DEFAULT_TIME: u32 = 2;
const A2_DEFAULT_PARALLELISM: u32 = 1;
const A2_DEFAULT_LENGTH: u32 = 32;
// Per-call memory cap. Lowered from 1 GiB (1_048_576 KiB) to 64 MiB as
// secondary hardening per audit §2b: the OWASP interactive profile is 19 MiB
// and the OWASP "high-security" profile tops out around 64 MiB; values above
// that have no legitimate KDF use case from a *query-reachable* scalar (this
// is NOT the auth-hash path). The primary OOM defence is the aggregate
// concurrency cap below; this per-call ceiling tightens the worst-case
// single-call allocation so a single malicious call cannot pin 1 GiB.
const A2_MAX_MEMORY_KB: u32 = 65_536; // 64 MiB
const A2_MAX_TIME: u32 = 16;
const A2_MAX_PARALLELISM: u32 = 16;
const A2_MAX_LENGTH: u32 = 256;

/// Aggregate concurrency cap for the query-reachable `argon2id()` scalar
/// (audit §2b).
///
/// Bounds the number of `argon2id()` calls executing their `hash_password_into`
/// work *concurrently* across all queries and embedder calls. Chosen
/// **lower** than the default 64 permits of the server-side password-derivation
/// gate (`shamir-connect`'s `Argon2Semaphore`, configurable as
/// `argon2_concurrent_max`, taken only for privileged SCRAM user creation; an
/// ordinary login derives no server-side key and takes no permit) because this
/// path is reachable from query scalars and embedder calls, not only from
/// privileged account creation, with a per-call memory of up to
/// [`A2_MAX_MEMORY_KB`]:
/// - At the OWASP interactive default (19 MiB/call): 16 × 19 MiB ≈ 304 MiB.
/// - At the per-call ceiling (64 MiB): 16 × 64 MiB = 1 GiB aggregate worst-case.
///
/// Exposed as a `pub const` so tests/operators can observe and assert it.
pub const ARGON2ID_CONCURRENCY_CAP: u32 = 16;

/// Test/debug observability: peak number of `argon2id()` KDF calls that were
/// simultaneously inside the gated `hash_password_into` region since process
/// start. Updated by [`argon2id_fn`] via [`A2_IN_FLIGHT`] on each entry/exit.
/// Pure observation — does not gate or alter any production behaviour. Kept
/// `pub(crate)` so the concurrency-cap regression test can assert the cap
/// holds without test-only code on the hot path (the counter is two relaxed
/// atomic ops, negligible vs. the KDF itself).
pub(crate) static A2_PEAK_IN_FLIGHT: AtomicU32 = AtomicU32::new(0);
/// Current in-flight `argon2id()` KDF count (entry-inc / exit-dec around the
/// gated region). Paired with [`A2_PEAK_IN_FLIGHT`] for observability.
/// `pub(crate)` so the regression test can reset it between runs.
pub(crate) static A2_IN_FLIGHT: AtomicU32 = AtomicU32::new(0);

/// Wire busy code returned when the process-wide `argon2id` concurrency gate
/// has no available place on the non-blocking scalar path.
pub const ARGON2ID_BUSY_CODE: &str = "server_busy";

/// Process-wide Tokio semaphore gating `argon2id()`'s expensive KDF work.
///
/// Held in a [`LazyLock`] process-global so it is shared across every
/// `ScalarRegistry` instance and every query engine. Async callers acquire a
/// place before offloading; the scalar path uses `try_acquire` and refuses
/// with [`ARGON2ID_BUSY_CODE`] when full.
static ARGON2ID_CONCURRENCY_GATE: LazyLock<Arc<Semaphore>> =
    LazyLock::new(|| Arc::new(Semaphore::new(ARGON2ID_CONCURRENCY_CAP as usize)));

/// RAII permit for one place in [`ARGON2ID_CONCURRENCY_GATE`]; released on drop.
pub struct Argon2idPermit {
    _permit: OwnedSemaphorePermit,
}

/// Non-blocking acquire of one place in [`ARGON2ID_CONCURRENCY_GATE`].
pub fn try_acquire_argon2id_permit() -> Option<Argon2idPermit> {
    Arc::clone(&ARGON2ID_CONCURRENCY_GATE)
        .try_acquire_owned()
        .ok()
        .map(|_permit| Argon2idPermit { _permit })
}

/// Async acquire of one place in [`ARGON2ID_CONCURRENCY_GATE`].
pub async fn acquire_argon2id_permit() -> Argon2idPermit {
    match Arc::clone(&ARGON2ID_CONCURRENCY_GATE).acquire_owned().await {
        Ok(_permit) => Argon2idPermit { _permit },
        Err(_) => unreachable!(),
    }
}

/// The count tracks work admitted to the gated region even during unwinding.
struct InFlight<'a>(&'a AtomicU32);

impl<'a> InFlight<'a> {
    fn enter(current: &'a AtomicU32, peak: &AtomicU32) -> Self {
        let prev = current.fetch_add(1, Ordering::Relaxed);
        peak.fetch_max(prev + 1, Ordering::Relaxed);
        Self(current)
    }
}

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
#[path = "tests/argon2_gate_tests.rs"]
mod argon2_gate_tests;

/// Read an optional `u32` argument at index `i`, falling back to `default`
/// when absent. Out-of-`u32`-range integers are `"out_of_range"`.
fn opt_u32(a: &[QueryValue], i: usize, default: u32) -> Result<u32, ScalarError> {
    if i >= a.len() {
        return Ok(default);
    }
    let n = arg_i64(a, i)?;
    u32::try_from(n).map_err(|_| ScalarError::builtin("out_of_range"))
}

struct Argon2idSpec {
    params: Argon2Params,
    length: usize,
}

fn parse_argon2id_args(a: &[QueryValue]) -> Result<Argon2idSpec, ScalarError> {
    let _password = arg_bytes(a, 0)?;
    let _salt = arg_bytes(a, 1)?;
    let memory_kb = opt_u32(a, 2, A2_DEFAULT_MEMORY_KB)?;
    let time = opt_u32(a, 3, A2_DEFAULT_TIME)?;
    let parallelism = opt_u32(a, 4, A2_DEFAULT_PARALLELISM)?;
    let length = opt_u32(a, 5, A2_DEFAULT_LENGTH)? as usize;

    if memory_kb > A2_MAX_MEMORY_KB
        || time > A2_MAX_TIME
        || parallelism > A2_MAX_PARALLELISM
        || length > A2_MAX_LENGTH as usize
    {
        return Err(ScalarError::builtin("out_of_range"));
    }

    let params = Argon2Params::new(memory_kb, time, parallelism, Some(length))
        .map_err(|_| ScalarError::builtin("bad_params"))?;
    Ok(Argon2idSpec { params, length })
}

fn run_argon2id(a: &[QueryValue], spec: Argon2idSpec) -> ScalarResult {
    let password = arg_bytes(a, 0)?;
    let salt = arg_bytes(a, 1)?;
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, spec.params);
    let mut out = vec![0u8; spec.length];
    let _in_flight = InFlight::enter(&A2_IN_FLIGHT, &A2_PEAK_IN_FLIGHT);
    argon
        .hash_password_into(password, salt, &mut out)
        .map_err(|_| ScalarError::builtin("compute"))?;
    Ok(v_bytes(out))
}

fn run_argon2id_with_spec(
    a: &[QueryValue],
    spec: Argon2idSpec,
    _permit: Argon2idPermit,
) -> ScalarResult {
    run_argon2id(a, spec)
}

/// Run `argon2id` while holding an already-acquired [`Argon2idPermit`] until
/// computation finishes.
pub fn argon2id_with_permit(a: &[QueryValue], _permit: Argon2idPermit) -> ScalarResult {
    let spec = parse_argon2id_args(a)?;
    run_argon2id_with_spec(a, spec, _permit)
}

/// `argon2id(password, salt, [memory_kb, time, parallelism, length]) -> Bin`.
fn argon2id_fn(a: &[QueryValue]) -> ScalarResult {
    let spec = parse_argon2id_args(a)?;
    let Some(permit) = try_acquire_argon2id_permit() else {
        return Err(ScalarError::builtin(ARGON2ID_BUSY_CODE));
    };
    run_argon2id_with_spec(a, spec, permit)
}

/// Register the `/crypto` functions.
pub fn register(reg: &mut ScalarRegistry) {
    reg.register(
        "sha256",
        FnEntry::pure(
            |a| {
                let bytes = arg_bytes(a, 0)?;
                Ok(v_bytes(Sha256::digest(bytes).to_vec()))
            },
            1,
            Some(1),
        ),
    );
    reg.register(
        "sha512",
        FnEntry::pure(
            |a| {
                let bytes = arg_bytes(a, 0)?;
                Ok(v_bytes(Sha512::digest(bytes).to_vec()))
            },
            1,
            Some(1),
        ),
    );
    reg.register(
        "sha3_256",
        FnEntry::pure(
            |a| {
                let bytes = arg_bytes(a, 0)?;
                Ok(v_bytes(Sha3_256::digest(bytes).to_vec()))
            },
            1,
            Some(1),
        ),
    );
    reg.register(
        "blake3",
        FnEntry::pure(
            |a| {
                let bytes = arg_bytes(a, 0)?;
                Ok(v_bytes(blake3::hash(bytes).as_bytes().to_vec()))
            },
            1,
            Some(1),
        ),
    );
    reg.register(
        "hmac_sha256",
        FnEntry::pure(
            |a| {
                let key = arg_bytes(a, 0)?;
                let msg = arg_bytes(a, 1)?;
                // SimpleHmac accepts keys of any length; new_from_slice is infallible here.
                let mut mac = SimpleHmac::<Sha256>::new_from_slice(key)
                    .map_err(|_| ScalarError::builtin("bad_key"))?;
                mac.update(msg);
                Ok(v_bytes(mac.finalize().into_bytes().to_vec()))
            },
            2,
            Some(2),
        ),
    );
    reg.register(
        "ct_eq",
        FnEntry::pure(
            |a| {
                let lhs = arg_bytes(a, 0)?;
                let rhs = arg_bytes(a, 1)?;
                // subtle's ct_eq is constant-time only for equal-length inputs;
                // a length mismatch is a definite inequality.
                let eq = lhs.len() == rhs.len() && bool::from(lhs.ct_eq(rhs));
                Ok(v_bool(eq))
            },
            2,
            Some(2),
        ),
    );
    // argon2id(password, salt, [memory_kb, time, parallelism, length]).
    reg.register("argon2id", FnEntry::pure(argon2id_fn, 2, Some(6)));
}
