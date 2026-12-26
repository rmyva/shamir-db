//! Places and memory of instances, the batch scratchpad quota and the bounds
//! on guest values.

use std::sync::Arc;
use std::time::Duration;

use shamir_types::types::value::QueryValue;
use wasmtime::{ResourceLimiter, StoreLimits};

use crate::runtime::context::{
    check_guest_payload, CallClass, CallGate, InstanceLimits, MAX_GUEST_ELEMENTS, MAX_GUEST_NESTING,
};
use crate::{
    BatchContext, CallLimits, FnBatch, FnCtx, FunctionError, GlobalsQuota, GlobalsQuotaError,
    Params, ShamirFunction, WasmEngine, WasmFunction, WasmLimits,
};

/// Two pages of memory; answers `nil`.
const NIL_WAT: &str = r#"
(module
  (memory (export "memory") 2)
  (data (i32.const 1024) "\c0")
  (func (export "shamir_alloc") (param i32) (result i32) (i32.const 2048))
  (func (export "shamir_call") (param i32 i32) (result i64)
    (i64.or (i64.shl (i64.const 1024) (i64.const 32)) (i64.const 1)))
)
"#;

fn limits(places: usize, memory_bytes: usize) -> CallLimits {
    CallLimits {
        root: places,
        nested: places,
        validators: places,
        memory_bytes,
    }
}

fn engine(call_limits: CallLimits) -> Arc<WasmEngine> {
    Arc::new(WasmEngine::new().unwrap().with_call_limits(call_limits))
}

fn nil_function(engine: &Arc<WasmEngine>, deadline: Duration) -> WasmFunction {
    let limits = WasmLimits {
        wall_clock_deadline: deadline,
        ..WasmLimits::default()
    };
    WasmFunction::from_wat(Arc::clone(engine), NIL_WAT, limits).unwrap()
}

async fn call(function: &WasmFunction, ctx: &FnCtx) -> Result<QueryValue, FunctionError> {
    function.call(ctx, &FnBatch::new(), &Params::new()).await
}

#[tokio::test]
async fn full_pool_answers_busy_and_keeps_the_validator_reserve() {
    let engine = engine(limits(1, usize::MAX));
    let function = nil_function(&engine, Duration::from_secs(2));
    let gate = engine.call_gate();
    let held_root = gate.admit(CallClass::Root, Duration::ZERO).await.unwrap();

    let error = call(&function, &FnCtx::new()).await.unwrap_err();
    assert_eq!(error.code(), Some("server_busy"), "got {error}");
    call(&function, &FnCtx::new().as_validator())
        .await
        .expect("validators have their own places");

    drop(held_root);
    call(&function, &FnCtx::new()).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn nested_call_never_waits_for_a_place() {
    let engine = engine(limits(1, usize::MAX));
    let gate = engine.call_gate();
    let _root = gate.admit(CallClass::Root, Duration::ZERO).await.unwrap();
    let _nested = gate.admit(CallClass::Nested, Duration::ZERO).await.unwrap();

    // Paused time: a waiting implementation would advance the clock.
    let before = tokio::time::Instant::now();
    let refused = gate.admit(CallClass::Nested, Duration::from_secs(30)).await;
    assert!(matches!(refused, Err(FunctionError::Busy(_))));
    assert_eq!(before.elapsed(), Duration::ZERO);
}

#[tokio::test]
async fn memory_of_all_instances_is_bounded_and_returned() {
    const TWO_PAGES: usize = 2 * 64 * 1024;

    let small = engine(limits(4, TWO_PAGES - 1));
    let function = nil_function(&small, Duration::from_secs(5));
    let error = call(&function, &FnCtx::new()).await.unwrap_err();
    assert_eq!(error.code(), Some("server_busy"), "got {error}");
    assert_eq!(small.call_gate().memory_used(), 0);

    let exact = engine(limits(4, TWO_PAGES));
    let function = nil_function(&exact, Duration::from_secs(5));
    call(&function, &FnCtx::new()).await.unwrap();
    call(&function, &FnCtx::new()).await.unwrap();
    assert_eq!(exact.call_gate().memory_used(), 0);
}

#[tokio::test]
async fn a_guest_draws_on_the_budget_that_other_instances_hold() {
    const TWO_PAGES: usize = 2 * 64 * 1024;

    let engine = engine(limits(4, 2 * TWO_PAGES - 1));
    let function = nil_function(&engine, Duration::from_secs(5));
    call(&function, &FnCtx::new())
        .await
        .expect("alone, the guest fits");

    // Another live instance of the same engine holds two pages.
    let gate = Arc::clone(engine.call_gate());
    let mut other = InstanceLimits::new(StoreLimits::default(), Some(gate));
    assert!(other.memory_growing(0, TWO_PAGES, None).unwrap());
    let error = call(&function, &FnCtx::new()).await.unwrap_err();
    assert_eq!(error.code(), Some("server_busy"), "got {error}");

    drop(other);
    call(&function, &FnCtx::new()).await.unwrap();
    assert_eq!(engine.call_gate().memory_used(), 0);
}

#[test]
fn charges_of_live_instances_add_up_and_drop_recovers_the_budget() {
    const PAGE: usize = 64 * 1024;

    let gate = Arc::new(CallGate::new(limits(4, 3 * PAGE)));
    let grow = |bytes: usize| {
        let mut limiter = InstanceLimits::new(StoreLimits::default(), Some(Arc::clone(&gate)));
        assert!(limiter.memory_growing(0, bytes, None).unwrap());
        limiter
    };

    let a = grow(PAGE);
    let b = grow(PAGE);
    let c = grow(PAGE);
    assert_eq!(gate.memory_used(), 3 * PAGE, "charges add up");

    let mut over = InstanceLimits::new(StoreLimits::default(), Some(Arc::clone(&gate)));
    assert!(!over.memory_growing(0, 1, None).unwrap());
    assert!(over.budget_refused);
    assert_eq!(gate.memory_used(), 3 * PAGE, "a refusal charges nothing");

    drop(a);
    assert_eq!(gate.memory_used(), 2 * PAGE);
    let d = grow(PAGE);
    assert_eq!(gate.memory_used(), 3 * PAGE);

    drop(b);
    drop(c);
    drop(d);
    assert_eq!(gate.memory_used(), 0);
}

#[test]
fn batch_put_quota_bounds_entries_bytes_and_one_value() {
    let batch = BatchContext::with_quota(GlobalsQuota {
        max_entries: 2,
        max_bytes: 22,
        max_value_bytes: 10,
    });
    let put = |key: &str, len| batch.try_put(key.to_string(), QueryValue::Null, len);

    assert_eq!(
        put("a", 11),
        Err(GlobalsQuotaError::ValueTooLarge { len: 11, max: 10 })
    );
    put("a", 10).unwrap();
    put("b", 10).unwrap();
    assert_eq!(put("c", 0), Err(GlobalsQuotaError::Entries { max: 2 }));
    // A replacement is charged for the difference only.
    put("a", 10).unwrap();
    put("a", 1).unwrap();
    put("b", 10).unwrap();
    assert!(batch.get("c").is_none());
}

#[test]
fn aggregate_byte_quota_is_exact_refused_one_over_and_reused_after_replacement() {
    let batch = BatchContext::with_quota(GlobalsQuota {
        max_entries: 100,
        max_bytes: 21,
        max_value_bytes: 100,
    });
    let put = |key: &str, len| batch.try_put(key.to_string(), QueryValue::Null, len);

    put("a", 12).unwrap();
    put("b", 7).unwrap();
    assert_eq!(put("c", 0), Err(GlobalsQuotaError::Bytes { max: 21 }));
    assert_eq!(put("c", 0), Err(GlobalsQuotaError::Bytes { max: 21 }));
    assert!(batch.get("a").is_some() && batch.get("b").is_some());
    assert!(batch.get("c").is_none());

    put("a", 11).unwrap();
    put("c", 0).unwrap();
    assert!(batch.get("c").is_some());
}

#[test]
fn guest_value_bounds_count_elements_and_depth() {
    let array_of_nils = |n: u64| {
        let mut bytes = vec![0xdd];
        bytes.extend_from_slice(&u32::try_from(n).unwrap().to_be_bytes());
        bytes.resize(bytes.len() + n as usize, 0xc0);
        bytes
    };
    // The array itself is one element.
    check_guest_payload(&array_of_nils(MAX_GUEST_ELEMENTS - 1)).unwrap();
    assert!(check_guest_payload(&array_of_nils(MAX_GUEST_ELEMENTS)).is_err());

    let nested = |depth: usize| {
        let mut bytes = vec![0x91; depth];
        bytes.push(0xc0);
        bytes
    };
    check_guest_payload(&nested(MAX_GUEST_NESTING)).unwrap();
    assert!(check_guest_payload(&nested(MAX_GUEST_NESTING + 1)).is_err());
    check_guest_payload(&[]).unwrap();
}

#[tokio::test]
async fn guest_batch_put_over_the_quota_is_refused() {
    const WAT: &str = r#"
(module
  (import "shamir_host" "batch_put" (func $put (param i32 i32 i32 i32)))
  (memory (export "memory") 2)
  (data (i32.const 1024) "ab\c0")
  (func (export "shamir_alloc") (param i32) (result i32) (i32.const 2048))
  (func (export "shamir_call") (param i32 i32) (result i64)
    (call $put (i32.const 1024) (i32.const 1) (i32.const 1026) (i32.const 1))
    (call $put (i32.const 1025) (i32.const 1) (i32.const 1026) (i32.const 1))
    (i64.or (i64.shl (i64.const 1026) (i64.const 32)) (i64.const 1)))
)
"#;
    let engine = Arc::new(WasmEngine::new().unwrap());
    let function = WasmFunction::from_wat(engine, WAT, WasmLimits::default()).unwrap();
    let context = Arc::new(BatchContext::with_quota(GlobalsQuota {
        max_entries: 1,
        ..GlobalsQuota::default()
    }));

    let error = function
        .call(
            &FnCtx::new(),
            &FnBatch::with_context(Arc::clone(&context)),
            &Params::new(),
        )
        .await
        .unwrap_err();

    assert!(error.to_string().contains("quota"), "got {error}");
    assert!(context.get("a").is_some());
    assert!(context.get("b").is_none());
}

#[tokio::test]
async fn guest_batch_put_value_over_the_element_cap_is_refused_and_keeps_the_batch() {
    const OVER_WAT: &str = r#"
(module
  (import "shamir_host" "batch_put" (func $put (param i32 i32 i32 i32)))
  (memory (export "memory") 16)
  (data (i32.const 1024) "first")
  (data (i32.const 1032) "big")
  (data (i32.const 1040) "\dd\00\0f\42\40")
  (data (i32.const 1036) "\c0")
  (func (export "shamir_alloc") (param i32) (result i32) (i32.const 2048))
  (func (export "shamir_call") (param i32 i32) (result i64)
    (call $put (i32.const 1024) (i32.const 5) (i32.const 1036) (i32.const 1))
    (memory.fill (i32.const 1045) (i32.const 192) (i32.const 1000000))
    (call $put (i32.const 1032) (i32.const 3) (i32.const 1040) (i32.const 1000005))
    (i64.or (i64.shl (i64.const 1036) (i64.const 32)) (i64.const 1)))
)
"#;
    let exact_wat = OVER_WAT
        .replace(r"\42\40", r"\42\3f")
        .replace("1000000", "999999")
        .replace("1000005", "1000004");

    let context = Arc::new(BatchContext::new());
    let batch = FnBatch::with_context(Arc::clone(&context));

    let engine = Arc::new(WasmEngine::new().unwrap());
    let exact =
        WasmFunction::from_wat(Arc::clone(&engine), &exact_wat, WasmLimits::default()).unwrap();
    exact
        .call(&FnCtx::new(), &batch, &Params::new())
        .await
        .expect("the exact payload is inside the cap");
    assert!(context.get("first").is_some());
    assert!(context.get("big").is_some(), "exact payload bytes count");

    let context = Arc::new(BatchContext::new());
    let batch = FnBatch::with_context(Arc::clone(&context));
    let over = WasmFunction::from_wat(engine, OVER_WAT, WasmLimits::default()).unwrap();
    let error = over
        .call(&FnCtx::new(), &batch, &Params::new())
        .await
        .unwrap_err();
    assert!(
        matches!(&error, FunctionError::Compute(msg)
            if msg.contains("batch_put") && msg.contains("elements")),
        "the host import refused the value, not a trap before it: {error}"
    );
    assert!(context.get("first").is_some(), "the first put survived");
    assert!(context.get("big").is_none());
}

#[tokio::test]
async fn guest_answer_over_the_element_limit_is_refused_before_decoding() {
    const OVER_WAT: &str = r#"
(module
  (memory (export "memory") 16)
  (data (i32.const 1024) "\dd\00\0f\42\40")
  (func (export "shamir_alloc") (param i32) (result i32) (i32.const 2048))
  (func (export "shamir_call") (param i32 i32) (result i64)
    (memory.fill (i32.const 1029) (i32.const 192) (i32.const 1000000))
    (i64.or (i64.shl (i64.const 1024) (i64.const 32)) (i64.const 1000005)))
)
"#;
    let exact_wat = OVER_WAT
        .replace(r"\42\40", r"\42\3f")
        .replace("1000000", "999999")
        .replace("1000005", "1000004");
    let exact = WasmFunction::from_wat(
        Arc::new(WasmEngine::new().unwrap()),
        &exact_wat,
        WasmLimits::default(),
    )
    .unwrap();
    let value = call(&exact, &FnCtx::new()).await.unwrap();
    let QueryValue::List(items) = value else {
        panic!("expected the decoded array, got {value:?}");
    };
    assert_eq!(items.len(), 999_999);

    let function = WasmFunction::from_wat(
        Arc::new(WasmEngine::new().unwrap()),
        OVER_WAT,
        WasmLimits::default(),
    )
    .unwrap();

    let error = call(&function, &FnCtx::new()).await.unwrap_err();
    assert!(
        matches!(&error, FunctionError::Compute(msg) if msg.starts_with("result decode error:") && msg.contains("elements")),
        "a decode refusal, not a trap or busy: {error}"
    );
}
