//! Compile gate: the semaphore bounds concurrent compiles, the time cap rejects slow admitted compiles while the permit stays held until the thread ends, and Load has no cap.

use crate::tests::wasm::admission::support::{limits_with, module};
use crate::{
    check_module, AdmissionLimits, AdmissionPolicy, CompileOptions, FnResult, FunctionError,
    ModuleReport, TierMode, WasmEngine, WasmEngineOptions, WasmFunction, WasmLimits,
};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

const SCALAR: &str = "@entry scalar double(x: i64) -> i64 { return x + x; }\n";

fn engine_with_gate(max_concurrent: usize) -> Arc<WasmEngine> {
    Arc::new(
        WasmEngine::with_options(WasmEngineOptions {
            admission: AdmissionLimits {
                max_concurrent_compiles: max_concurrent,
                ..AdmissionLimits::default()
            },
            ..Default::default()
        })
        .unwrap(),
    )
}

async fn admitted_compile(
    engine: &Arc<WasmEngine>,
    policy: AdmissionPolicy,
) -> FnResult<(WasmFunction, ModuleReport)> {
    WasmFunction::from_binary_admitted_blocking(
        Arc::clone(engine),
        &module(""),
        WasmLimits::default(),
        TierMode::Auto,
        policy,
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_permit_serializes_blocking_sections() {
    let engine = engine_with_gate(1);
    engine
        .faults()
        .compile_delay_ms
        .store(150, Ordering::SeqCst);
    let (first, second) = tokio::join!(
        admitted_compile(
            &engine,
            AdmissionPolicy::Admission(AdmissionLimits::default())
        ),
        admitted_compile(
            &engine,
            AdmissionPolicy::Admission(AdmissionLimits::default())
        ),
    );
    assert!(first.is_ok());
    assert!(second.is_ok());
    assert_eq!(engine.faults().compile_max_active.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_permits_overlap_blocking_sections() {
    let engine = engine_with_gate(2);
    engine
        .faults()
        .compile_delay_ms
        .store(300, Ordering::SeqCst);
    let (first, second) = tokio::join!(
        admitted_compile(
            &engine,
            AdmissionPolicy::Admission(AdmissionLimits::default())
        ),
        admitted_compile(
            &engine,
            AdmissionPolicy::Admission(AdmissionLimits::default())
        ),
    );
    assert!(first.is_ok());
    assert!(second.is_ok());
    assert_eq!(engine.faults().compile_max_active.load(Ordering::SeqCst), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn time_cap_rejects_and_the_permit_outlives_the_timeout() {
    let engine = engine_with_gate(1);
    engine
        .faults()
        .compile_delay_ms
        .store(600, Ordering::SeqCst);
    let policy = AdmissionPolicy::Admission(limits_with(|l| {
        l.max_compile_time = Duration::from_millis(150);
    }));
    let err = admitted_compile(&engine, policy)
        .await
        .err()
        .expect("must time out");
    assert!(
        matches!(&err, FunctionError::Compute(m) if m.contains("compile time cap") && m.contains("rejected")),
        "{err}"
    );
    engine.faults().compile_delay_ms.store(0, Ordering::SeqCst);
    let started = Instant::now();
    assert!(admitted_compile(&engine, AdmissionPolicy::Load)
        .await
        .is_ok());
    assert!(
        started.elapsed() >= Duration::from_millis(300),
        "the second compile must have waited for the first thread's permit"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn load_policy_ignores_the_time_cap() {
    let engine = Arc::new(
        WasmEngine::with_options(WasmEngineOptions {
            admission: AdmissionLimits {
                max_compile_time: Duration::from_millis(50),
                ..AdmissionLimits::default()
            },
            ..Default::default()
        })
        .unwrap(),
    );
    engine
        .faults()
        .compile_delay_ms
        .store(300, Ordering::SeqCst);
    assert!(admitted_compile(&engine, AdmissionPolicy::Load)
        .await
        .is_ok());
}

// #2622: the wait for a compile permit gets its own `max_compile_time`
// deadline (independent of the join cap). While the permit is held, an
// `Admission`-policy gated compile must be rejected by that deadline instead
// of waiting forever, and the gate must work again once it is released.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn permit_wait_deadline_rejects_while_the_gate_is_held() {
    let engine = engine_with_gate(1);
    let held = Arc::clone(&engine)
        .acquire_compile_permit()
        .await
        .expect("the first permit must be granted on an empty gate");
    let policy = AdmissionPolicy::Admission(limits_with(|l| {
        l.max_compile_time = Duration::from_millis(150);
    }));
    // The outer watchdog bounds the whole wait: on the old code this test
    // never finished because the permit wait had no deadline at all.
    let outcome = tokio::time::timeout(
        Duration::from_secs(5),
        check_module(Arc::clone(&engine), &module(""), policy, TierMode::Auto),
    )
    .await
    .expect("the permit wait must be bounded, not hang");
    assert!(
        outcome.is_err(),
        "a gated compile behind a held permit must be rejected by the wait deadline"
    );
    drop(held);
    assert!(check_module(
        Arc::clone(&engine),
        &module(""),
        AdmissionPolicy::Load,
        TierMode::Auto
    )
    .await
    .is_ok());
}

// The split form: a pre-acquired permit runs the shamir source job through
// `CompileGatePermit::check_shamir_source`, which consumes it; afterwards the
// gate is fully available again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn held_permit_runs_the_source_check_and_is_released() {
    let engine = engine_with_gate(1);
    let held = Arc::clone(&engine)
        .acquire_compile_permit()
        .await
        .expect("the permit must be granted on an empty gate");
    let checked = tokio::time::timeout(
        Duration::from_secs(30),
        held.check_shamir_source(
            SCALAR.to_string(),
            CompileOptions::default(),
            WasmLimits::default(),
            TierMode::Auto,
        ),
    )
    .await
    .expect("the held job must not be capped by a wait deadline");
    assert!(checked.is_ok(), "the source check must succeed");
    assert_eq!(
        engine.compile_permits().available_permits(),
        1,
        "the permit must be released after the job"
    );
}

#[tokio::test]
async fn source_create_and_check_hold_the_gate_during_host_compilation() {
    for create in [true, false] {
        let engine = engine_with_gate(1);
        let held = Arc::clone(&engine).acquire_compile_permit().await.unwrap();
        let options = CompileOptions::default();
        let limits = WasmLimits::default();
        // Force the optimized path independently of fast-tier availability.
        if create {
            held.create_shamir_source(SCALAR.to_string(), options, limits, TierMode::Now)
                .await
                .unwrap();
        } else {
            held.check_shamir_source(SCALAR.to_string(), options, limits, TierMode::Now)
                .await
                .unwrap();
        }
        assert_eq!(
            engine.faults().host_compile_available.get(),
            Some(&0),
            "create={create}"
        );
        assert_eq!(engine.compile_permits().available_permits(), 1);
    }
}
