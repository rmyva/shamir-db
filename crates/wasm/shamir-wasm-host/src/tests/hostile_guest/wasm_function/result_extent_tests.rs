//! Hostile guest return pairs against `call_exec.rs` (`call`): a packed
//! `i64` result (pointer << 32 | length) outside the linear memory must be
//! refused with a typed error — never a host panic or OOB read — and the
//! memory-extent refusal must be DISTINCT from the result-decode refusal
//! (call_exec.rs:243-249 vs call_exec.rs:250-253).
//!
//! Decoded-value budget report: NO separate decoded-value budget exists in
//! production — the only guest-result guard is the memory extent at
//! call_exec.rs:243-249; the decode at call_exec.rs:251 is uncapped
//! `rmp_serde` (see result_depth_tests red oracle). The distinct-limit test
//! below therefore proves the decode check is a DIFFERENT check, not a
//! second budget.

use crate::runtime::contract::ShamirFunction;
use crate::tests::hostile_guest::wasm_function::watchdog::{hex_prefix, run_case};
use crate::{FnBatch, FnCtx, FunctionError, Params, WasmEngine, WasmFunction, WasmLimits};
use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;

/// Per-case fuel budget handed to `FnCtx::with_fuel_budget` so the shared
/// pool observable proves a refusal released its reservation.
const FUEL_BUDGET: u64 = 1_000_000;

fn fuel_pool() -> Arc<AtomicU64> {
    Arc::new(AtomicU64::new(FUEL_BUDGET))
}

/// WAT escape of encoder-produced bytes (no hand-typed seeds).
fn escape(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("\\{byte:02x}")).collect()
}

/// Guest module whose `shamir_call` returns the encoder-produced payload
/// that was baked into its data segment at offset 8.
fn echo_wat(payload: &[u8]) -> String {
    let packed: i64 = ((8_u64 << 32) | payload.len() as u64) as i64;
    format!(
        r#"(module
  (memory (export "memory") 2)
  (data (i32.const 8) "{}")
  (global $bump (mut i32) (i32.const 1024))
  (func (export "shamir_alloc") (param $len i32) (result i32)
    (local $ptr i32)
    (local.set $ptr (global.get $bump))
    (global.set $bump (i32.add (global.get $bump) (local.get $len)))
    (local.get $ptr))
  (func (export "shamir_call") (param i32 i32) (result i64)
    (i64.const {packed})))
"#,
        escape(payload)
    )
}

/// Guest module whose `shamir_call` returns a constant packed `i64`.
fn constant_return_wat(packed: i64, data: &str) -> String {
    format!(
        r#"(module
  (memory (export "memory") 2)
  (data (i32.const 8) "{data}")
  (global $bump (mut i32) (i32.const 1024))
  (func (export "shamir_alloc") (param $len i32) (result i32)
    (local $ptr i32)
    (local.set $ptr (global.get $bump))
    (global.set $bump (i32.add (global.get $bump) (local.get $len)))
    (local.get $ptr))
  (func (export "shamir_call") (param i32 i32) (result i64)
    (i64.const {packed})))
"#
    )
}

fn build(wat: &str) -> Arc<WasmFunction> {
    let engine = Arc::new(WasmEngine::new().expect("engine"));
    Arc::new(WasmFunction::from_wat(engine, wat, WasmLimits::default()).expect("from_wat"))
}

/// Drive one synchronous call under the watchdog; a pure-CPU guest that
/// never awaits cannot be preempted by the watchdog — it bounds the verdict,
/// not the guest thread.
fn call_case(name: String, wat: String, expect: &'static str) {
    let function = build(&wat);
    let input_hex = hex_prefix(wat.as_bytes());
    let label = name.clone();
    let diag_hex = input_hex.clone();
    let case = move || {
        let batch = FnBatch::new();
        let pool = fuel_pool();
        let outcome = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime")
            .block_on(function.call(
                &FnCtx::new().with_fuel_budget(pool.clone()),
                &batch,
                &Params::new(),
            ));
        match outcome {
            Err(FunctionError::Compute(message)) => {
                assert!(
                    message.contains(expect),
                    "case '{label}': refusal '{message}' lacks expected marker '{expect}'; \
                     input = [{diag_hex}]"
                );
            }
            other => panic!(
                "case '{label}': expected typed Compute refusal containing '{expect}', got \
                 {other:?}; input = [{diag_hex}]"
            ),
        }
        // Observable state after refusal: nothing was published.
        assert!(
            batch.context().is_empty(),
            "case '{label}': batch was mutated by a refused call; input = [{diag_hex}]"
        );
        // Observable refund after refusal: the reservation was released back
        // to the shared pool (FuelLease Drop refunds on every error path).
        let pool_after = pool.load(std::sync::atomic::Ordering::Relaxed);
        assert!(
            pool_after > 0 && pool_after <= FUEL_BUDGET,
            "case '{label}': fuel pool after refusal = {pool_after} (reservation leaked or \
             over-consumed); input = [{diag_hex}]"
        );
    };
    run_case(&name, wat.len(), &input_hex, case);
}

#[test]
fn result_pointer_outside_memory_is_refused() {
    // pointer 0x7FFF_F000 into a 2-page (128 KiB) memory: far out of bounds
    let packed: i64 = ((0x7FFF_F000_u64 << 32) | 1) as i64;
    call_case(
        "result_extent/ptr-0x7FFFF000".to_string(),
        constant_return_wat(packed, ""),
        "result pointer outside memory bounds",
    );
}

#[test]
fn result_length_u32_max_is_refused() {
    // length field = 0xFFFF_FFFF (u32::MAX): saturating extent, still refused
    call_case(
        "result_extent/len-u32-max".to_string(),
        constant_return_wat(0x0000_0000_FFFF_FFFF_u64 as i64, ""),
        "result pointer outside memory bounds",
    );
}

#[test]
fn result_length_low_word_huge_with_valid_ptr_is_refused() {
    let packed: i64 = ((0x1000_u64 << 32) | 0xFFFF_FFFF) as i64;
    call_case(
        "result_extent/ptr-0x1000-len-u32-max".to_string(),
        constant_return_wat(packed, ""),
        "result pointer outside memory bounds",
    );
}

/// The extent check and the decode check are DISTINCT limits: these two
/// in-bounds results pass the memory-extent bound and are refused by the
/// MessagePack decoder instead.
#[test]
fn in_bounds_results_refuse_at_decode_not_extent() {
    call_case(
        "result_extent/zero-packed".to_string(),
        constant_return_wat(0, ""),
        "result decode error",
    );
    // Encoder-produced seed (`QueryValue::to_bytes`) with its final payload
    // byte corrupted into 0xc1 — a MessagePack marker the spec reserves as
    // invalid — so the decode refusal is exercised on real producer output,
    // not a hand-typed byte; `echo_wat` derives the packed pointer/length
    // from the actual byte length.
    let mut bytes = QueryValue::Str("payload".to_string())
        .to_bytes()
        .expect("QueryValue::to_bytes")
        .to_vec();
    let last = bytes.len() - 1;
    bytes[last] = 0xc1;
    call_case(
        "result_extent/in-bounds-invalid-msgpack".to_string(),
        echo_wat(&bytes),
        "result decode error",
    );
}

/// State after refusal: the same instance answers a fresh hostile call with
/// the identical typed refusal — no accumulated host state, the instance is
/// cleanly reusable (or deterministically poisoned, per its documented
/// behavior).
#[test]
fn refused_instance_repeats_identical_typed_refusal() {
    let packed: i64 = ((0x7FFF_F000_u64 << 32) | 1) as i64;
    let wat = constant_return_wat(packed, "");
    let input_hex = hex_prefix(wat.as_bytes());
    let diag_hex = input_hex.clone();
    let function = build(&wat);
    let case = move || {
        let run = || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("runtime")
                .block_on(function.call(&FnCtx::new(), &FnBatch::new(), &Params::new()))
        };
        let first = match run() {
            Err(FunctionError::Compute(message)) => message,
            other => panic!("expected typed Compute refusal, got {other:?}; input = [{diag_hex}]"),
        };
        let second = match run() {
            Err(FunctionError::Compute(message)) => message,
            other => panic!("expected typed Compute refusal, got {other:?}; input = [{diag_hex}]"),
        };
        assert_eq!(
            first, second,
            "refusal after refusal is not deterministic; input = [{diag_hex}]"
        );
    };
    run_case(
        "result_extent/repeat-determinism",
        wat.len(),
        &input_hex,
        case,
    );
}

/// ACCEPTED CONTROL: a real encoder-produced result (`QueryValue::to_bytes`
/// baked into the guest's data segment, no hand-typed bytes) round trips
/// through the in-process test guest; the decoded VALUE equals the seed and
/// the fuel reservation is settled against the shared pool.
#[test]
fn accepted_encoder_result_round_trips_value_and_fuel() {
    let mut nested = new_map();
    nested.insert(
        "bin".to_string(),
        QueryValue::Bin(vec![0x00, 0xff, 0x7f, 0x80]),
    );
    nested.insert(
        "list".to_string(),
        QueryValue::List(vec![QueryValue::Null, QueryValue::Int(-42)]),
    );
    let mut seed = Params::new();
    seed.set("flag", QueryValue::Bool(true));
    seed.set("nested", QueryValue::Map(nested));
    let payload = QueryValue::Map(seed.raw().clone())
        .to_bytes()
        .expect("canonical encode")
        .to_vec();
    let wat = echo_wat(&payload);
    let function = build(&wat);
    let hex = hex_prefix(&payload);
    run_case(
        "result_extent/accepted-control",
        payload.len(),
        &hex,
        move || {
            let pool = fuel_pool();
            let result = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("runtime")
                .block_on(function.call(
                    &FnCtx::new().with_fuel_budget(pool.clone()),
                    &FnBatch::new(),
                    &Params::new(),
                ))
                .expect("accepted control must decode");
            assert_eq!(
                result,
                QueryValue::Map(seed.raw().clone()),
                "decoded value differs from the encoder seed"
            );
            let pool_after = pool.load(std::sync::atomic::Ordering::Relaxed);
            assert!(
                pool_after > 0 && pool_after < FUEL_BUDGET,
                "fuel pool after accepted call = {pool_after} (reservation not settled)"
            );
        },
    );
}
