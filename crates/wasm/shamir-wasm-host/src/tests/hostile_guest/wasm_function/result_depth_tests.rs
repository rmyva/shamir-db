//! Regression test — guest result decode nesting cap.
//!
//! The guest result decoder previously called `QueryValue::from_bytes`
//! (a recursive serde descent) with NO tree-depth cap, so a guest could
//! return an arbitrarily deep MessagePack payload and overflow the worker
//! stack. Fixed by an iterative pre-scan of the payload bytes
//! (`msgpack_max_depth` in `call_exec.rs`) that refuses nesting past
//! `MAX_RESULT_NESTING` (256) before the recursive decode runs.
//!
//! The input is a COMPLETE, valid 8192-level nested value built from real
//! encoder output (`QueryValue::to_bytes` for `List([Null])` supplies both
//! the one-element fixarray header and the scalar terminator; see
//! `mutations::nested_fixarray`), driven through the REAL guest result path
//! (`WasmFunction::call` -> `call_exec` pointer+length -> result decode)
//! via an in-process test guest whose data segment IS the payload.

use crate::runtime::ShamirFunction;
use crate::tests::hostile_guest::wasm_function::mutations::nested_fixarray;
use crate::tests::hostile_guest::wasm_function::watchdog::{hex_prefix, run_case};
use crate::{FnBatch, FnCtx, FunctionError, Params, WasmEngine, WasmFunction, WasmLimits};
use std::sync::atomic::AtomicU64;
use std::sync::Arc;

/// Per-case fuel budget for the guest call (mirrors result_extent_tests).
const FUEL_BUDGET: u64 = 1_000_000;

fn fuel_pool() -> Arc<AtomicU64> {
    Arc::new(AtomicU64::new(FUEL_BUDGET))
}

/// WAT escape of encoder-produced bytes (no hand-typed seeds).
fn escape(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("\\{byte:02x}")).collect()
}

/// Guest module whose `shamir_call` returns the complete encoder-produced
/// nested payload baked into its data segment at offset 8.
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

fn build(wat: &str) -> Arc<WasmFunction> {
    let engine = Arc::new(WasmEngine::new().expect("engine"));
    Arc::new(WasmFunction::from_wat(engine, wat, WasmLimits::default()).expect("from_wat"))
}

#[test]
fn result_decode_refuses_deep_nesting() {
    const CASE: &str = "result_depth/nesting-8192-must-refuse";
    // 8192 nested one-element fixarrays terminating in a real encoded Null:
    // a COMPLETE, valid MessagePack value. A decoder with a real depth cap
    // refuses it in O(depth). Run on a 32 MiB worker so any regression to
    // unbounded recursion stays off the main test thread — the oracle stays
    // a clean assertion, not a crash.
    let bytes = nested_fixarray(8_192);
    let payload_hex = hex_prefix(&bytes);
    let wat = echo_wat(&bytes);
    let wat_hex = hex_prefix(wat.as_bytes());
    let function = build(&wat);
    run_case(CASE, wat.len(), &wat_hex, move || {
        let pool = fuel_pool();
        let outcome = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime")
            .block_on(function.call(
                &FnCtx::new().with_fuel_budget(pool.clone()),
                &FnBatch::new(),
                &Params::new(),
            ));
        // Typed refusal only: the decode refusal must surface as
        // FunctionError::Compute containing the call_exec result-decode
        // marker — not merely any parse/EOF error.
        let diag = format!(
            "case '{CASE}': complete encoder-built 8192-level nested payload \
             = [{payload_hex}]"
        );
        match outcome {
            Ok(value) => panic!(
                "{diag} was ACCEPTED by the guest result decode with no \
                 depth refusal — unbounded recursion regression; decoded = {value:?}"
            ),
            Err(FunctionError::Compute(message)) => {
                assert!(
                    message.contains("result decode error"),
                    "{diag}: refusal '{message}' is not the typed result-decode refusal \
                     (missing marker 'result decode error')"
                );
                // A Compute refusal WITHOUT a depth-cap cause would be a
                // wrong refusal, so name it.
                assert!(
                    message.contains("recursion limit")
                        || message.contains("depth")
                        || message.contains("recursion"),
                    "{diag}: refusal '{message}' lacks a depth/recursion cause — \
                     it is an incidental parse error, not a typed depth refusal"
                );
            }
            Err(other) => panic!("{diag}: expected typed Compute refusal, got {other:?}"),
        }
    });
}
