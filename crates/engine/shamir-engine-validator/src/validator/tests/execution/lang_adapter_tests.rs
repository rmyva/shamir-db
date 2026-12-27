//! M5 integration tests: the real `WasmRecordValidator` adapter driven by
//! `shamir-lang`-compiled validator sources through the real host engine.
//!
//! Chain under test: `shamir_lang::compile` → `WasmEngine::new` →
//! `WasmFunction::from_binary_admitted_blocking` → `WasmRecordValidator`
//! → `decode_validation_result` → [`Validation`].
//!
//! One-line derivations per assertion cite the compiler/adapter/decoder
//! behavior that produces the expected value.
use shamir_lang::{compile, CompileOptions};
use shamir_query_types::read::{FieldId, IdPath};
use shamir_query_types::validator::ValidationError;
use shamir_query_types::wire::{WireFault, WireFaultCode};
use shamir_types::access::Actor;
use shamir_types::core::interner::Interner;
use shamir_types::types::common::{new_map, TMap};
use shamir_types::types::value::QueryValue;
use std::sync::Arc;

use crate::validator::{
    OwnedFields, RecordValidator, Validation, ValidatorCtx, WasmRecordValidator,
};

/// Repo scope slot for these fixtures; every field fault carries it.
const REPO: u64 = 0;

/// Field fault at `["name"]` under the fixture's repo scope, fixed
/// Validation code (guest code strings carry no numeric mapping). The id is
/// the one the fixture's interner published for "name".
fn name_fault(interner: &Interner) -> ValidationError {
    let id = FieldId::new(interner.get_ind("name").unwrap().id()).unwrap();
    ValidationError(WireFault {
        repo: Some(REPO),
        path: Some(IdPath::new(vec![id]).unwrap()),
        ..WireFault::code(WireFaultCode::Validation)
    })
}
use shamir_wasm_host::{
    AdmissionPolicy, CallLimits, ShamirFunction, TierMode, WasmEngine, WasmFunction, WasmLimits,
};

/// The design's worked example: null record → record-level error, empty
/// name → field-bound error, otherwise accept.
const REQUIRE_NAME: &str = r#"@entry validator require_name(
  record: { name: string }?,
  old_record: { name: string }?
) -> Validation {
  if (is_null(record)) {
    return record_error("record_required");
  }
  let current: { name: string } = unwrap(record);
  if (current.name == "") {
    return reject("name", "name_empty");
  }
  return accept();
}"#;

/// Stop source: `stop(with_error(...))` appends a field-bound error and
/// sets the stop flag on the guest's `Validation`.
const STOPPER: &str = r#"@entry validator stopper(
  record: { name: string }?,
  old_record: { name: string }?
) -> Validation {
  return stop(with_error(accept(), "name", "stopped"));
}"#;

/// Compiles a validator source and loads it through the real host engine,
/// wrapped as the adapter's function object.
///
/// Loading pattern mirrors
/// `crates/wasm/shamir-wasm-host/src/tests/runtime/lang/scalar_tests.rs`
/// (`compile()` already self-admits, so the load policy is `Load`).
async fn compiled_validator(source: &str) -> Arc<dyn ShamirFunction> {
    validator_on(WasmEngine::new().expect("engine constructed"), source).await
}

async fn validator_on(engine: WasmEngine, source: &str) -> Arc<dyn ShamirFunction> {
    let module = compile(source, &CompileOptions::default()).expect("validator source compiles");
    let engine = Arc::new(engine);
    let (function, _report) = WasmFunction::from_binary_admitted_blocking(
        engine,
        &module.wasm,
        WasmLimits::default(),
        TierMode::Auto,
        AdmissionPolicy::Load,
    )
    .await
    .expect("compiled module loads");
    let function: Arc<dyn ShamirFunction> = Arc::new(function);
    function
}

/// Build a `Validation`-shaped record map (`QueryValue::Map`) from
/// `("field", QueryValue)` pairs, mirroring the `new_map()` fixture pattern.
fn record_map(entries: &[(&str, QueryValue)]) -> QueryValue {
    let mut map: TMap<String, QueryValue> = new_map();
    for (key, value) in entries {
        map.insert((*key).to_string(), value.clone());
    }
    QueryValue::Map(map)
}

#[tokio::test]
async fn adapter_insert_accepts_a_named_record() {
    let validator = WasmRecordValidator::new(compiled_validator(REQUIRE_NAME).await);
    let interner = Interner::new();
    let _ = interner
        .touch_ind_unmetered("name")
        .expect("fixture name interns");
    let actor = Actor::System;
    let ctx = ValidatorCtx::new(&actor, REPO, &interner);

    // Extra undeclared `id` field proves the adapter projects the whole map
    // and the guest ignores undeclared keys (schema-typed record projection).
    let qv = record_map(&[
        ("name", QueryValue::Str("ada".to_string())),
        ("id", QueryValue::Int(7)),
    ]);
    let fields = OwnedFields::new(&qv, &interner);

    // Derivation: INSERT has old_record absent → adapter passes
    // `QueryValue::Null` for `old_record` → `accept()` → empty errors,
    // stop=false (`Validation` derives PartialEq, codecs/encode.rs:22).
    let got = validator.validate(Some(&fields), None, &ctx).await;
    assert_eq!(got, Validation::default());
}

/// #2619 — validators have places of their own: with none for ordinary or nested
/// calls, the validator of a write still runs. Unmarked, the call would wait for
/// an ordinary place and answer `server_busy`.
#[tokio::test]
async fn adapter_runs_when_no_ordinary_place_is_free() {
    let engine = WasmEngine::new()
        .expect("engine constructed")
        .with_call_limits(CallLimits {
            root: 0,
            nested: 0,
            validators: 1,
            memory_bytes: usize::MAX,
        });
    let validator = WasmRecordValidator::new(validator_on(engine, REQUIRE_NAME).await);
    let interner = Interner::new();
    let _ = interner
        .touch_ind_unmetered("name")
        .expect("fixture name interns");
    let actor = Actor::System;
    let ctx = ValidatorCtx::new(&actor, REPO, &interner);

    let qv = record_map(&[("name", QueryValue::Str("ada".to_string()))]);
    let fields = OwnedFields::new(&qv, &interner);

    let got = validator.validate(Some(&fields), None, &ctx).await;
    assert_eq!(got, Validation::default());
}

#[tokio::test]
async fn adapter_update_rejects_an_empty_name() {
    let validator = WasmRecordValidator::new(compiled_validator(REQUIRE_NAME).await);
    let interner = Interner::new();
    let _ = interner
        .touch_ind_unmetered("name")
        .expect("fixture name interns");
    let actor = Actor::System;
    let ctx = ValidatorCtx::new(&actor, REPO, &interner);

    let qv_new = record_map(&[("name", QueryValue::Str("".to_string()))]);
    let qv_old = record_map(&[("name", QueryValue::Str("bob".to_string()))]);
    let fields_new = OwnedFields::new(&qv_new, &interner);
    let fields_old = OwnedFields::new(&qv_old, &interner);

    // Derivation: the worked example returns reject("name", "name_empty")
    // for the empty name; the compiler emits error maps key-ordered
    // code-then-field; the decoder resolves the guest's one-segment path
    // `["name"]` to the published FieldId and stamps the repo scope. Guest
    // code strings carry no numeric mapping, so the fault is the fixed
    // Validation code.
    let got = validator
        .validate(Some(&fields_new), Some(&fields_old), &ctx)
        .await;
    assert_eq!(
        got,
        Validation {
            errors: vec![name_fault(&interner)],
            stop: false,
        }
    );
}

#[tokio::test]
async fn adapter_delete_reports_a_record_level_error() {
    let validator = WasmRecordValidator::new(compiled_validator(REQUIRE_NAME).await);
    let interner = Interner::new();
    let _ = interner
        .touch_ind_unmetered("name")
        .expect("fixture name interns");
    let actor = Actor::System;
    let ctx = ValidatorCtx::new(&actor, REPO, &interner);

    let qv = record_map(&[("name", QueryValue::Str("ada".to_string()))]);
    let fields = OwnedFields::new(&qv, &interner);

    // Derivation: DELETE passes record=null → `record_error` branch emits a
    // code-only error, so the decoded fault has no path (record-level
    // faults carry no field path, §15).
    let got = validator.validate(None, Some(&fields), &ctx).await;
    assert_eq!(
        got,
        Validation {
            errors: vec![ValidationError(WireFault::code(WireFaultCode::Validation))],
            stop: false,
        }
    );
}

#[tokio::test]
async fn adapter_stop_propagates_through_the_decoder() {
    let validator = WasmRecordValidator::new(compiled_validator(STOPPER).await);
    let interner = Interner::new();
    let _ = interner
        .touch_ind_unmetered("name")
        .expect("fixture name interns");
    let actor = Actor::System;
    let ctx = ValidatorCtx::new(&actor, REPO, &interner);

    let qv = record_map(&[("name", QueryValue::Str("ada".to_string()))]);
    let fields = OwnedFields::new(&qv, &interner);

    // Derivation: stop(with_error(accept(), "name", "stopped")) preserves the
    // appended field-bound error and sets stop=true; the decoder resolves
    // the path to the published FieldId and maps the guest's "stop" bool to
    // ValidationOutcome.stop (adapter wasm_record_validator.rs:86-89).
    let got = validator.validate(Some(&fields), None, &ctx).await;
    assert_eq!(
        got,
        Validation {
            errors: vec![name_fault(&interner)],
            stop: true,
        }
    );
}

/// #2619 — a validator with no free place answers the write with the typed
/// server-busy code, not a validation refusal.
#[tokio::test]
async fn adapter_refuses_busy_with_the_server_busy_code() {
    let engine = WasmEngine::new()
        .expect("engine constructed")
        .with_call_limits(CallLimits {
            root: 0,
            nested: 0,
            validators: 0,
            memory_bytes: usize::MAX,
        });
    let validator = WasmRecordValidator::new(validator_on(engine, REQUIRE_NAME).await);
    let interner = Interner::new();
    let _ = interner
        .touch_ind_unmetered("name")
        .expect("fixture name interns");
    let actor = Actor::System;
    let ctx = ValidatorCtx::new(&actor, REPO, &interner);
    let qv = record_map(&[("name", QueryValue::Str("ada".to_string()))]);
    let fields = OwnedFields::new(&qv, &interner);
    let got = validator.validate(Some(&fields), None, &ctx).await;
    assert!(got.stop, "busy must stop the write");
    let [ValidationError(fault)] = got.errors.as_slice() else {
        panic!("one invocation fault, got {:?}", got.errors);
    };
    assert!(matches!(fault.code, WireFaultCode::ServerBusy), "{fault:?}");
}
