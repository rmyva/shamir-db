//! RED ORACLE — suspected production defect.
//!
//! The guest result decoder at `call_exec.rs:250-253` is
//! `QueryValue::from_bytes` = plain `rmp_serde::from_slice`
//! (shamir-types/src/types/value.rs:55-57) with NO tree-depth cap and NO
//! decoded-value budget: the inventory (lane 5 / rows 111-113) lists the
//! guest MP -> QueryValue surface with "no local tree cap". A guest may
//! therefore return arbitrarily deep MessagePack and the host recurses
//! unboundedly on the async worker stack.
//!
//! CORRECTION of the previous oracle: the old input (`vec![0x91; 8192]`)
//! was a TRUNCATED payload — nested array headers with no final child byte
//! — so `is_err()` could pass purely on EOF even for an uncapped decoder.
//! The input below is a COMPLETE, valid 8192-level nested value built from
//! real encoder output (`QueryValue::to_bytes` for `List([Null])` supplies
//! both the one-element fixarray header and the scalar terminator; see
//! `mutations::nested_fixarray`), driven through the REAL guest result path
//! (`WasmFunction::call` -> `call_exec` pointer+length -> result decode)
//! via an in-process test guest whose data segment IS the payload.
//!
//! Documented-bound report: NO depth bound is documented anywhere on this
//! path. `value.rs` has only `SANE_PREALLOC_CAP` (a Vec pre-allocation cap,
//! not a depth cap); rmp_serde itself documents no recursion-depth limit.
//! Because production has no depth limit, decoding this complete valid
//! nested value is expected to SUCCEED today and the assertion FAILS — that
//! red CI run is the defect evidence. Do not weaken this test or "fix"
//! production here; the finding belongs to production.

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
fn result_decode_refuses_nesting_beyond_any_bound() {
    const CASE: &str = "result_depth/nesting-8192-must-refuse";
    // 8192 nested one-element fixarrays terminating in a real encoded Null:
    // a COMPLETE, valid MessagePack value. A decoder with a real depth cap
    // refuses it in O(depth); today's uncapped rmp_serde recursion instead
    // decodes it. Run on a 32 MiB worker so the recursion (if the decode
    // path ever becomes an abort rather than a clean refusal) stays off the
    // main test thread — the oracle stays a clean red assertion, not a
    // crash.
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
                "RED ORACLE: {diag} was ACCEPTED by the guest result decode \
                 (call_exec.rs:251) with no depth refusal — unbounded recursion \
                 (suspected defect); decoded = {value:?}"
            ),
            Err(FunctionError::Compute(message)) => {
                assert!(
                    message.contains("result decode error"),
                    "{diag}: refusal '{message}' is not the typed result-decode refusal \
                     (missing marker 'result decode error')"
                );
                // Still red until a depth cap exists: rmp_serde refuses deep
                // VALID nesting today only by aborting/overflowing, never via
                // a typed depth error, so reaching here with a successful
                // decode is the expected red path; a Compute refusal WITHOUT
                // a depth-cap cause would also be a wrong refusal, so name it.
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
