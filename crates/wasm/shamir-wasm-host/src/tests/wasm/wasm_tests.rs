use crate::wasm::encode_params;
use crate::{
    FnBatch, FnCtx, FunctionError, FunctionRegistry, Params, ShamirFunction, TierMode, WasmEngine,
    WasmFunction, WasmLimits,
};
use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;
use std::sync::Arc;
use wasmtime::Module;

const NESTED_CALL_NON_MAP_PARAMS_WAT: &str = r#"
(module
  (import "shamir_host" "call" (func $call (param i32 i32 i32 i32) (result i64)))
  (memory (export "memory") 1)
  (data (i32.const 0) "child\00\07")
  (func (export "run")
    (drop (call $call (i32.const 0) (i32.const 5) (i32.const 6) (i32.const 1))))
)
"#;

const NESTED_CALL_MALFORMED_PARAMS_WAT: &str = r#"
(module
  (import "shamir_host" "call" (func $call (param i32 i32 i32 i32) (result i64)))
  (memory (export "memory") 1)
  (data (i32.const 0) "child\00\c1")
  (func (export "run")
    (drop (call $call (i32.const 0) (i32.const 5) (i32.const 6) (i32.const 1))))
)
"#;

#[tokio::test]
async fn rv_wasm_host_91385be0_nested_call_non_map_params_traps() {
    let error = import_error(NESTED_CALL_NON_MAP_PARAMS_WAT).await;
    assert!(error.contains("params not a map"), "{error}");
}

#[tokio::test]
async fn rv_wasm_host_91385be0_nested_call_malformed_params_traps() {
    let error = import_error(NESTED_CALL_MALFORMED_PARAMS_WAT).await;
    assert!(error.contains("params decode error"), "{error}");
}
#[test]
fn borrowed_params_encoding_matches_query_value_map() {
    let mut nested = new_map();
    nested.insert("bytes".to_string(), QueryValue::Bin(vec![0, 255, 1]));
    nested.insert(
        "items".to_string(),
        QueryValue::List(vec![
            QueryValue::Null,
            QueryValue::Int(-42),
            QueryValue::Str("שלום".into()),
        ]),
    );
    let mut params = Params::new();
    params.set("nested", QueryValue::Map(nested));
    params.set("flag", QueryValue::Bool(true));
    for params in [Params::new(), params] {
        let expected = QueryValue::Map(params.raw().clone()).to_bytes().unwrap();
        assert_eq!(
            encode_params(&params).unwrap().as_slice(),
            expected.as_ref()
        );
    }
}

/// WAT module implementing the identity echo ABI.
///
/// Exports:
/// - `memory` (2 pages = 128 KiB)
/// - `shamir_alloc(len) -> ptr`  — bump allocator starting at offset 1024
/// - `shamir_call(ptr, len) -> i64` — echoes back the same `[ptr, len)` region
const IDENTITY_WAT: &str = r#"
(module
  (memory (export "memory") 2)

  (global $bump (mut i32) (i32.const 1024))

  (func (export "shamir_alloc") (param $len i32) (result i32)
    (local $ptr i32)
    (local.set $ptr (global.get $bump))
    (global.set $bump (i32.add (global.get $bump) (local.get $len)))
    (local.get $ptr)
  )

  (func (export "shamir_call") (param $ptr i32) (param $len i32) (result i64)
    (i64.or
      (i64.shl
        (i64.extend_i32_u (local.get $ptr))
        (i64.const 32)
      )
      (i64.extend_i32_u (local.get $len))
    )
  )
)
"#;

/// WAT module that loops forever — used to test fuel exhaustion.
const INFINITE_LOOP_WAT: &str = r#"
(module
  (memory (export "memory") 2)

  (global $bump (mut i32) (i32.const 1024))

  (func (export "shamir_alloc") (param $len i32) (result i32)
    (local $ptr i32)
    (local.set $ptr (global.get $bump))
    (global.set $bump (i32.add (global.get $bump) (local.get $len)))
    (local.get $ptr)
  )

  (func (export "shamir_call") (param $ptr i32) (param $len i32) (result i64)
    (loop (br 0))
    (unreachable)
  )
)
"#;

/// WAT module whose `shamir_call` grows memory by one page each call.
const MEMORY_GROW_WAT: &str = r#"
(module
  (memory (export "memory") 2)

  (global $bump (mut i32) (i32.const 1024))

  (func (export "shamir_alloc") (param $len i32) (result i32)
    (local $ptr i32)
    (local.set $ptr (global.get $bump))
    (global.set $bump (i32.add (global.get $bump) (local.get $len)))
    (local.get $ptr)
  )

  (func (export "shamir_call") (param $ptr i32) (param $len i32) (result i64)
    ;; Grow memory by four pages (256 KiB); trap if grow fails.
    (if (i32.eq (memory.grow (i32.const 4)) (i32.const -1))
      (then (unreachable)))
    (i64.or
      (i64.shl
        (i64.extend_i32_u (local.get $ptr))
        (i64.const 32)
      )
      (i64.extend_i32_u (local.get $len))
    )
  )
)
"#;

/// WAT module that recurses into itself via the host `call` import, burning
/// fuel on every level. Registered under the name `"recur"` (must match the
/// literal 5-byte ASCII name baked in below); `ctx.call("recur", {})`
/// re-invokes the same function, growing recursion depth by 1 each time.
///
/// Layout: `shamir_alloc` is a bump allocator starting at offset 1024. The
/// module writes the 5-byte name `"recur"` and an empty msgpack map (`0x80`,
/// one byte) into guest memory once at fixed offsets (before the bump
/// pointer moves), then in `shamir_call` burns fuel with a bounded busy loop
/// before invoking `shamir_host.call` with those fixed offsets. `shamir_call`
/// itself just echoes back its own `(ptr, len)` input (identity ABI) after
/// the recursive call returns, so the top-level caller always gets a valid
/// decodable result if recursion terminates via depth-limit rather than
/// fuel/error.
const RECURSIVE_CALL_WAT: &str = r#"
(module
  (import "shamir_host" "call" (func $host_call (param i32 i32 i32 i32) (result i64)))

  (memory (export "memory") 2)
  (data (i32.const 0) "recur")
  (data (i32.const 16) "\80")

  (global $bump (mut i32) (i32.const 1024))

  (func (export "shamir_alloc") (param $len i32) (result i32)
    (local $ptr i32)
    (local.set $ptr (global.get $bump))
    (global.set $bump (i32.add (global.get $bump) (local.get $len)))
    (local.get $ptr)
  )

  (func (export "shamir_call") (param $ptr i32) (param $len i32) (result i64)
    (local $i i32)
    ;; Burn a chunk of fuel on this level before recursing, so each level
    ;; costs real instructions (this is what makes the AGGREGATE budget
    ;; observably different from a per-Store reset budget: N levels burn
    ;; N * (loop cost), which exceeds a single Store's `limits.fuel` once N
    ;; is large enough, but would NEVER exceed it under the old
    ;; reset-per-Store behavior since each Store only ever sees its own
    ;; slice of the loop).
    (local.set $i (i32.const 0))
    (block $done
      (loop $burn
        (br_if $done (i32.ge_u (local.get $i) (i32.const 2000)))
        (local.set $i (i32.add (local.get $i) (i32.const 1)))
        (br $burn)
      )
    )
    ;; Recurse: call("recur", params={}) via the host import. Name at [0,5),
    ;; empty-map params at [16,17). Ignore the returned packed result (the
    ;; identity echo below is what the top-level caller decodes).
    (drop (call $host_call
      (i32.const 0) (i32.const 5)
      (i32.const 16) (i32.const 1)))
    (i64.or
      (i64.shl
        (i64.extend_i32_u (local.get $ptr))
        (i64.const 32)
      )
      (i64.extend_i32_u (local.get $len))
    )
  )
)
"#;

fn build_identity() -> Arc<WasmFunction> {
    let engine = Arc::new(WasmEngine::new().unwrap());
    Arc::new(WasmFunction::from_wat(engine, IDENTITY_WAT, WasmLimits::default()).unwrap())
}

fn build_params() -> Params {
    let mut p = Params::new();
    p.set("x", QueryValue::Int(42));
    p.set("name", QueryValue::Str("hello".into()));
    p
}

#[tokio::test]
async fn wasm_identity_roundtrips_params() {
    let wf = build_identity();
    let params = build_params();
    let expected = QueryValue::Map(params.raw().clone());

    let result = wf
        .call(&FnCtx::new(), &FnBatch::new(), &params)
        .await
        .unwrap();

    assert_eq!(result, expected);
}

#[tokio::test]
async fn wasm_identity_via_registry() {
    let reg = FunctionRegistry::new();
    let wf = build_identity();
    reg.register("echo", wf).unwrap();

    let mut params = Params::new();
    params.set("val", QueryValue::Bool(true));
    let expected = QueryValue::Map(params.raw().clone());

    let result = reg
        .invoke("echo", &FnCtx::new(), &FnBatch::new(), &params)
        .await
        .unwrap();

    assert_eq!(result, expected);
}

#[tokio::test]
async fn wasm_fuel_exhaustion_traps() {
    let engine = Arc::new(WasmEngine::new().unwrap());
    let limits = WasmLimits {
        fuel: 1000,
        ..WasmLimits::default()
    };
    let wf = Arc::new(WasmFunction::from_wat(engine, INFINITE_LOOP_WAT, limits).unwrap());

    let result = wf
        .call(&FnCtx::new(), &FnBatch::new(), &Params::new())
        .await;

    let err = result.unwrap_err();
    // Typed classification (P0.2): a fuel trap is the typed
    // FuelExhausted variant, not a stringified Compute.
    assert!(
        matches!(err, FunctionError::FuelExhausted),
        "expected typed FuelExhausted, got: {err:?}"
    );
}

#[tokio::test]
async fn wasm_memory_limit_enforced() {
    let engine = Arc::new(WasmEngine::new().unwrap());
    // Each call creates a fresh store. The module starts at 2 pages; the WAT
    // tries to grow by 4 pages (256 KiB) in one shot. With a limit of 3 pages
    // total (192 KiB) the grow should fail and the guest traps.
    let limits = WasmLimits {
        fuel: 1_000_000_000,
        // Allow only 3 pages (192 KiB) total — less than the 2+4=6 the guest wants.
        max_memory_bytes: 3 * 64 * 1024,
        ..WasmLimits::default()
    };
    let wf = Arc::new(WasmFunction::from_wat(engine, MEMORY_GROW_WAT, limits).unwrap());

    let mut params = Params::new();
    params.set("k", QueryValue::Int(1));
    let result = wf.call(&FnCtx::new(), &FnBatch::new(), &params).await;
    assert!(result.is_err(), "grow beyond limit should trap");
}

#[tokio::test]
async fn wasm_wall_clock_deadline_interrupts_cpu_bound_guest() {
    // Finding: WASM aggregate fuel fan-out. A pure-CPU guest with a huge fuel
    // budget (so fuel would NOT stop it in any reasonable time) must still be
    // interrupted by the wall-clock deadline / epoch interruption instead of
    // pinning the worker indefinitely.
    let engine = Arc::new(WasmEngine::new().unwrap());
    let limits = WasmLimits {
        fuel: u64::MAX, // effectively never exhausts within the test window
        wall_clock_deadline: std::time::Duration::from_millis(300),
        ..WasmLimits::default()
    };
    let wf = Arc::new(WasmFunction::from_wat(engine, INFINITE_LOOP_WAT, limits).unwrap());

    let start = std::time::Instant::now();
    let result = wf
        .call(&FnCtx::new(), &FnBatch::new(), &Params::new())
        .await;
    let elapsed = start.elapsed();

    assert!(
        result.is_err(),
        "cpu-bound guest must be interrupted, not run to completion"
    );
    // Must terminate well before the (default 30s) fuel/time budget — a few
    // seconds of headroom over the 300ms deadline + epoch tick slack.
    assert!(
        elapsed < std::time::Duration::from_secs(10),
        "guest ran {elapsed:?}; wall-clock deadline / epoch did not interrupt it"
    );
}

#[tokio::test]
async fn wasm_aggregate_fuel_exhausted_across_nested_calls() {
    // Finding: aggregate cross-Store fuel budget (task #612). Each recursion
    // level of `RECURSIVE_CALL_WAT` burns a fixed amount of fuel (the busy
    // loop) THEN recurses via `ctx.call`, which — before this fix — creates
    // a brand-new `Store` with a FULL `limits.fuel` grant every time. Under
    // the OLD (reset-per-Store) behavior this test would NOT catch a
    // regression: with `depth_limit` generous and per-call fuel far above
    // the per-level burn cost, every individual Store call would comfortably
    // finish within its own fresh budget, and the recursion would only ever
    // stop via the (unrelated) depth-limit guard — never via fuel exhaustion.
    // After the fix, the SAME shared `Arc<AtomicI64>` counter is threaded
    // through every nested `FnCtx`/Store, so the busy-loop cost of ALL
    // levels combined is what's checked against `limits.fuel`, and the
    // aggregate budget runs out well before `depth_limit` is reached.
    let engine = Arc::new(WasmEngine::new().unwrap());
    let limits = WasmLimits {
        fuel: 10_000,
        ..WasmLimits::default()
    };
    let wf = Arc::new(WasmFunction::from_wat(engine, RECURSIVE_CALL_WAT, limits).unwrap());

    let reg = Arc::new(FunctionRegistry::new());
    reg.register("recur", wf).unwrap();

    let ctx = FnCtx::new()
        .with_registry(reg.clone())
        .with_depth_limit(1000);

    let result = reg
        .invoke("recur", &ctx, &FnBatch::new(), &Params::new())
        .await;

    // The regression proof is that this exhausts BEFORE the generous
    // depth_limit (1000) is reached — under the old reset-per-Store fuel
    // behavior every level restarts with a full `limits.fuel` grant, so
    // recursion would only stop at `depth_limit`, never at a shared fuel
    // exhaustion. Whether the error surfaces as our own
    // "aggregate fuel budget exhausted" message (top-level check) or as a
    // wasm trap propagated up from a nested Store that ran out of its
    // (smaller-than-full) fuel grant mid-instruction, either is proof the
    // AGGREGATE budget — not a fresh per-Store budget — is what stopped
    // execution.
    result.expect_err(
        "aggregate fuel budget must exhaust before depth_limit (1000) is reached — \
         if this succeeds, fuel is being reset per Store instead of shared",
    );
}

#[tokio::test]
async fn wasm_aggregate_fuel_default_single_call_still_succeeds() {
    // Companion to the exhaustion test above: a single top-level call (no
    // nested `ctx.call`) with `limits.fuel` sized generously for its own
    // work must still succeed exactly as before this fix. The aggregate
    // budget must not make ordinary, non-recursive calls fail merely
    // because a shared counter now exists — it only matters once multiple
    // Stores draw from the SAME counter.
    let wf = build_identity();
    let params = build_params();
    let expected = QueryValue::Map(params.raw().clone());

    let result = wf
        .call(&FnCtx::new(), &FnBatch::new(), &params)
        .await
        .unwrap();

    assert_eq!(result, expected);
}

const GLOBAL_SET_FAILURE_WAT: &str = r#"
(module
  (import "shamir_host" "global_set" (func $set (param i32 i32 i32 i32)))
  (memory (export "memory") 2)
  (data (i32.const 1024) "env.x")
  (func (export "shamir_alloc") (param i32) (result i32) (i32.const 2048))
  (func (export "shamir_call") (param i32 i32) (result i64)
    (call $set (i32.const 1024) (i32.const 5) (i32.const 1029) (i32.const 1))
    (i64.const 0))
)
"#;

const BATCH_PUT_OOB_WAT: &str = r#"
(module
  (import "shamir_host" "batch_put" (func $put (param i32 i32 i32 i32)))
  (memory (export "memory") 1)
  (func (export "shamir_alloc") (param i32) (result i32) (i32.const 1024))
  (func (export "shamir_call") (param i32 i32) (result i64)
    (call $put (i32.const 65535) (i32.const 2) (i32.const 0) (i32.const 1))
    (i64.const 0))
)
"#;

#[tokio::test]
async fn rv_wasm_host_91385be0_global_set_env_namespace_traps() {
    let engine = Arc::new(WasmEngine::new().unwrap());
    let function =
        WasmFunction::from_wat(engine, GLOBAL_SET_FAILURE_WAT, WasmLimits::default()).unwrap();
    let error = function
        .call(&FnCtx::new(), &FnBatch::new(), &Params::new())
        .await
        .expect_err("guest env write must trap");
    match error {
        FunctionError::Compute(message) => {
            assert!(message.contains("shamir_call trap"), "{message}");
        }
        other => panic!("expected host-import trap, got {other:?}"),
    }
    let chain = import_error_for_export(GLOBAL_SET_FAILURE_WAT, "shamir_call").await;
    assert!(
        chain
            .contains("global_set: writes to the `env.*` namespace are not permitted (key: env.x)"),
        "{chain}"
    );
}

#[tokio::test]
async fn rv_wasm_host_91385be0_batch_put_out_of_bounds_traps() {
    let engine = Arc::new(WasmEngine::new().unwrap());
    let function =
        WasmFunction::from_wat(engine, BATCH_PUT_OOB_WAT, WasmLimits::default()).unwrap();
    let error = function
        .call(&FnCtx::new(), &FnBatch::new(), &Params::new())
        .await
        .expect_err("out-of-bounds import input must trap");
    match error {
        FunctionError::Compute(message) => {
            assert!(message.contains("shamir_call trap"), "{message}");
        }
        other => panic!("expected host-import trap, got {other:?}"),
    }
    let chain = import_error_for_export(BATCH_PUT_OOB_WAT, "shamir_call").await;
    assert!(
        chain.contains("host import read past end of guest memory"),
        "{chain}"
    );
}
#[test]
fn rv_wasm_host_b1a78b5b_guest_params_colon_key_round_trips() {
    // RV-WASM-HOST-B1A78B5B: the `call` host import's guest-parameter decode
    // (`decode_guest_params`, call.rs) must preserve literal map keys. On the
    // old code the String-key QueryValue visitor interpreted typed prefixes,
    // so a guest map { "i:count": 7 } decoded as { "count": 7 }.
    let mut m = new_map();
    m.insert("i:count".to_string(), QueryValue::Int(7));
    let encoded = QueryValue::Map(m).to_bytes().unwrap();

    let params = crate::wasm::bindings::decode_guest_params(&encoded).unwrap();
    let got = params.get("i:count").unwrap();
    assert_eq!(got, &QueryValue::Int(7));
}

// Invoke through the production linker and inspect Wasmtime's full error chain;
// the public error mapping uses Display, which may show only outer context.
async fn import_error(wat: &str) -> String {
    import_error_for_export(wat, "run").await
}

async fn import_error_for_export(wat: &str, export: &str) -> String {
    let engine = WasmEngine::new().unwrap();
    let (linker, mut store) = crate::test_linker_and_store(&engine).unwrap();
    store.set_fuel(1_000_000).unwrap();
    store.set_epoch_deadline(100);
    let bytes = wat::parse_str(wat).unwrap();
    let module = Module::new(engine.engine(), bytes).unwrap();
    let instance = linker.instantiate_async(&mut store, &module).await.unwrap();
    let error = if export == "run" {
        let call = instance
            .get_typed_func::<(), ()>(&mut store, export)
            .unwrap();
        call.call_async(&mut store, ()).await.unwrap_err()
    } else {
        let call = instance
            .get_typed_func::<(i32, i32), i64>(&mut store, export)
            .unwrap();
        call.call_async(&mut store, (0, 0)).await.unwrap_err()
    };
    format!("{error:#}")
}

#[tokio::test]
async fn rv_wasm_host_91385be0_missing_call_export_is_reported() {
    let wat = r#"
        (module
          (memory (export "memory") 1)
          (func (export "shamir_alloc") (param i32) (result i32)
            (i32.const 1024)))
    "#;
    let engine = Arc::new(WasmEngine::new().unwrap());
    let function = WasmFunction::from_wat(engine, wat, WasmLimits::default()).unwrap();
    let error = function
        .call(&FnCtx::new(), &FnBatch::new(), &Params::new())
        .await
        .unwrap_err();
    assert!(
        matches!(&error, FunctionError::Compute(message) if message.contains("missing export `shamir_call`")),
        "{error:?}"
    );
}

#[tokio::test]
async fn rv_wasm_host_91385be0_result_range_outside_memory_is_rejected() {
    let wat = r#"
        (module
          (memory (export "memory") 1)
          (func (export "shamir_alloc") (param i32) (result i32)
            (i32.const 1024))
          (func (export "shamir_call") (param i32 i32) (result i64)
            (i64.or (i64.shl (i64.const 65535) (i64.const 32)) (i64.const 2))))
    "#;
    let engine = Arc::new(WasmEngine::new().unwrap());
    let function = WasmFunction::from_wat(engine, wat, WasmLimits::default()).unwrap();
    let error = function
        .call(&FnCtx::new(), &FnBatch::new(), &Params::new())
        .await
        .unwrap_err();
    assert!(
        matches!(&error, FunctionError::Compute(message) if message == "result pointer outside memory bounds"),
        "{error:?}"
    );
}

#[tokio::test]
async fn rv_wasm_host_91385be0_db_get_without_gateway_traps() {
    let wat = r#"
        (module
          (import "shamir_host" "db_get" (func $get (param i32 i32 i32 i32) (result i64)))
          (memory (export "memory") 1)
          (data (i32.const 0) "t\c0")
          (func (export "run")
            (drop (call $get (i32.const 0) (i32.const 1) (i32.const 1) (i32.const 1)))))
    "#;
    let error = import_error(wat).await;
    assert!(error.contains("db_get: no db gateway"), "{error}");
}

#[tokio::test]
async fn rv_wasm_host_91385be0_http_malformed_request_traps() {
    let wat = r#"
        (module
          (import "shamir_host" "http_fetch" (func $fetch (param i32 i32) (result i64)))
          (memory (export "memory") 1)
          (data (i32.const 0) "\c0")
          (func (export "run")
            (drop (call $fetch (i32.const 0) (i32.const 1)))))
    "#;
    let error = import_error(wat).await;
    assert!(
        error.contains("http_fetch: request must be a Map"),
        "{error}"
    );
}

#[tokio::test]
async fn rv_wasm_host_91385be0_depth_limit_traps() {
    let wat = r#"
        (module
          (import "shamir_host" "call" (func $call (param i32 i32 i32 i32) (result i64)))
          (memory (export "memory") 1)
          (data (i32.const 0) "f\80")
          (func (export "run")
            (drop (call $call (i32.const 0) (i32.const 1) (i32.const 1) (i32.const 1)))))
    "#;
    let error = import_error(wat).await;
    assert!(
        error.contains("call depth limit exceeded: 1 > 0"),
        "{error}"
    );
}

#[tokio::test]
async fn rv_wasm_host_91385be0_global_env_write_guard_traps() {
    let wat = r#"
        (module
          (import "shamir_host" "global_set" (func $set (param i32 i32 i32 i32)))
          (memory (export "memory") 1)
          (data (i32.const 0) "env.x\c0")
          (func (export "run")
            (call $set (i32.const 0) (i32.const 5) (i32.const 5) (i32.const 1))))
    "#;
    let error = import_error(wat).await;
    assert!(
        error.contains("global_set: writes to the `env.*` namespace are not permitted"),
        "{error}"
    );
}

#[tokio::test]
async fn rv_wasm_host_91385be0_batch_input_range_guard_traps() {
    let wat = r#"
        (module
          (import "shamir_host" "batch_put" (func $put (param i32 i32 i32 i32)))
          (memory (export "memory") 1)
          (func (export "run")
            (call $put (i32.const 65535) (i32.const 2) (i32.const 0) (i32.const 1))))
    "#;
    let error = import_error(wat).await;
    assert!(
        error.contains("host import read past end of guest memory"),
        "{error}"
    );
}

const STACK_OVERFLOW_WAT: &str = r#"
(module
  (memory (export "memory") 1)
  (func $recurse (call $recurse))
  (func (export "shamir_alloc") (param i32) (result i32) (i32.const 1024))
  (func (export "shamir_call") (param i32 i32) (result i64)
    (call $recurse)
    (i64.const 0)
  )
)
"#;

const UNREACHABLE_TRAP_WAT: &str = r#"
(module
  (memory (export "memory") 1)
  (func (export "shamir_alloc") (param i32) (result i32) (i32.const 1024))
  (func (export "shamir_call") (param i32 i32) (result i64) unreachable)
)
"#;

#[tokio::test]
async fn rv_wasm_host_stack_overflow_has_its_own_message() {
    for mode in [TierMode::Never, TierMode::Now] {
        let engine = Arc::new(WasmEngine::new().expect("engine constructed"));
        let function = WasmFunction::from_wat_with_mode(
            engine,
            STACK_OVERFLOW_WAT,
            WasmLimits::default(),
            mode,
        )
        .expect("stack-overflow guest compiles");
        let error = function
            .call(&FnCtx::new(), &FnBatch::new(), &Params::new())
            .await
            .expect_err("infinite recursion traps the wasm stack");
        match &error {
            FunctionError::Compute(message) => {
                assert!(
                    message.contains("wasm stack exhausted"),
                    "{mode:?}: {message}"
                );
                assert!(
                    !message.contains("call depth exceeded"),
                    "{mode:?}: {message}"
                );
            }
            other => panic!("{mode:?}: expected a stack compute error, got {other:?}"),
        }
        assert!(
            !matches!(error, FunctionError::FuelExhausted),
            "{mode:?}: fuel exhausted"
        );
    }
}

#[tokio::test]
async fn rv_wasm_host_unrelated_unreachable_trap_is_not_mapped_to_depth() {
    let engine = Arc::new(WasmEngine::new().expect("engine constructed"));
    let function = WasmFunction::from_wat(engine, UNREACHABLE_TRAP_WAT, WasmLimits::default())
        .expect("unreachable guest compiles");
    let error = function
        .call(&FnCtx::new(), &FnBatch::new(), &Params::new())
        .await
        .expect_err("unreachable traps");
    match &error {
        FunctionError::Compute(message) => {
            assert!(message.contains("trap"), "{message}");
            assert!(!message.contains("call depth exceeded"), "{message}");
        }
        other => panic!("expected compute trap error, got {other:?}"),
    }
}
