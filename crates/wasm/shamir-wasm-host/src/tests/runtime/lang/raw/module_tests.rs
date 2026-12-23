//! M1 host execution tests: the emitted `shamir-lang` guest runtime run
//! through the real engine (`WasmFunction`), driven by the crate's
//! test-support module and codec vectors.
//!
//! Honest coverage notes:
//! - Raw-byte rejection vectors (ext/reserved/utf8/dup/trunc/trail/u64 and
//!   friends) cannot traverse `WasmFunction::call`, which serializes
//!   `Params` through `QueryValue::to_bytes`; only classes reachable from a
//!   `QueryValue` encoding are executed here. The raw-byte vectors and the
//!   second-call guard are executed against the guest in `codec_tests.rs`
//!   through the raw wasmtime harness; here they remain asserted as inventory.
//! - Each `WasmFunction::call` runs on a FRESH Store, so the emitted
//!   second-call `call_state` guard can never fire through this API; each
//!   call here asserts the fresh-store, monotonic-allocator behaviour
//!   instead.
//! - Memory growth: the 100_000-byte string round trip forces the decoder's
//!   heap copy (memory.grow through `shamir_alloc`) and the 8 MiB output
//!   allocation; growth happens per-call on the fresh Store.
use crate::{
    admit_module, AdmissionPolicy, FnBatch, FnCtx, FunctionError, Params, ShamirFunction, TierMode,
    WasmEngine, WasmFunction, WasmLimits,
};
use shamir_lang::testsupport::{
    admission_policy_64kib, codec_vectors, enc_call_envelope, runtime_module, VectorExpectation,
};
use shamir_lang::{compile, CompileError, CompileOptions, Stage};
use shamir_types::types::common::{new_map, TMap};
use shamir_types::types::value::QueryValue;
use std::sync::Arc;

/// Compile + admit the testsupport runtime module under the same 64 KiB
/// policy the in-crate module tests use.
async fn runtime_function() -> WasmFunction {
    let engine = Arc::new(WasmEngine::new().expect("engine constructed"));
    let bytes = runtime_module();
    let (function, report) = WasmFunction::from_binary_admitted_blocking(
        engine,
        &bytes,
        WasmLimits::default(),
        TierMode::Auto,
        admission_policy_64kib(),
    )
    .await
    .expect("runtime module admitted and compiled");
    assert_eq!(report.byte_size, bytes.len(), "byte_size mismatch");
    function
}

fn params_from(entries: &[(&str, QueryValue)]) -> Params {
    let map: TMap<String, QueryValue> = entries
        .iter()
        .map(|(key, value)| ((*key).to_string(), value.clone()))
        .collect();
    Params::from_map(map)
}

async fn call_once(function: &WasmFunction, params: &Params) -> Result<QueryValue, FunctionError> {
    function.call(&FnCtx::new(), &FnBatch::new(), params).await
}

/// A chain of `depth` nested lists with a null at the bottom.
fn nested_lists(depth: usize) -> QueryValue {
    let mut value = QueryValue::Null;
    for _ in 0..depth {
        value = QueryValue::List(vec![value]);
    }
    value
}

fn contains_codec_marker(error: &FunctionError, marker: &str) -> bool {
    matches!(error, FunctionError::Compute(message) if message.contains(&format!(
        "guest codec: {marker}"
    )))
}

#[tokio::test]
async fn shamir_lang_runtime_module_admits_under_64kib_policy() {
    let bytes = runtime_module();
    let report = admit_module(&bytes, &AdmissionPolicy::Load).expect("load-policy admission");
    assert_eq!(report.byte_size, bytes.len());
    let report = admit_module(&bytes, &admission_policy_64kib()).expect("admission policy");
    assert_eq!(report.byte_size, bytes.len());
}

#[tokio::test]
async fn shamir_lang_runtime_round_trips_scalars_and_compound_values() {
    let function = runtime_function().await;
    let params = params_from(&[
        ("i", QueryValue::Int(-5)),
        ("s", QueryValue::Str("héllo".to_string())),
        ("n", QueryValue::Null),
        ("b", QueryValue::Bin(vec![0x00, 0x01, 0x02, 0xff])),
        ("f", QueryValue::F64(42.5)),
        ("flag", QueryValue::Bool(true)),
    ]);
    let mut expected = new_map();
    expected.insert("i".to_string(), QueryValue::Int(-5));
    expected.insert("s".to_string(), QueryValue::Str("héllo".to_string()));
    expected.insert("n".to_string(), QueryValue::Null);
    expected.insert(
        "b".to_string(),
        QueryValue::Bin(vec![0x00, 0x01, 0x02, 0xff]),
    );
    expected.insert("f".to_string(), QueryValue::F64(42.5));
    expected.insert("flag".to_string(), QueryValue::Bool(true));
    let result = call_once(&function, &params)
        .await
        .expect("scalar round trip succeeds");
    assert_eq!(result, QueryValue::Map(expected));
}

#[tokio::test]
async fn shamir_lang_runtime_round_trips_nested_maps_lists_and_depth_boundary() {
    let function = runtime_function().await;
    // root map (depth 1) + 31 nested lists = depth-32 boundary, accepted.
    let params = params_from(&[
        ("deep", nested_lists(31)),
        (
            "list",
            QueryValue::List(vec![
                QueryValue::Int(1),
                QueryValue::Str("two".to_string()),
                QueryValue::Null,
            ]),
        ),
    ]);
    let mut expected = new_map();
    expected.insert("deep".to_string(), nested_lists(31));
    expected.insert(
        "list".to_string(),
        QueryValue::List(vec![
            QueryValue::Int(1),
            QueryValue::Str("two".to_string()),
            QueryValue::Null,
        ]),
    );
    let result = call_once(&function, &params)
        .await
        .expect("nested round trip succeeds");
    assert_eq!(result, QueryValue::Map(expected));
}

#[tokio::test]
async fn shamir_lang_runtime_round_trips_positional_call_envelope() {
    // Design section 3 worked example: {"0":3,"1":5,"args":[3,5]} — at M1
    // the wrapper decodes and re-encodes the raw map, so the canonical
    // (key-sorted) form round trips unchanged.
    let function = runtime_function().await;
    let envelope = QueryValue::from_bytes(enc_call_envelope(&[3, 5])).expect("envelope decodes");
    let params = Params::from_value(envelope).expect("envelope is a map");
    let expected = QueryValue::from_bytes(enc_call_envelope(&[3, 5])).expect("canonical decodes");
    let result = call_once(&function, &params)
        .await
        .expect("envelope round trip succeeds");
    assert_eq!(result, expected);
}

#[tokio::test]
async fn shamir_lang_runtime_rejects_over_cap_values_via_params_encoding() {
    let function = runtime_function().await;
    // (params value, expected kind-3 literal) for every class reachable
    // from a QueryValue encoding; nesting arithmetic: root
    // map (depth 1) + N nested lists = depth N + 1, so nested_lists(32) is
    // depth 33, one past the depth-32 cap.
    let long_map_key = {
        let mut map = new_map();
        map.insert("a".repeat(65_537), QueryValue::Null);
        QueryValue::Map(map)
    };
    let huge_list = QueryValue::List((0..100_001).map(|_| QueryValue::Null).collect());
    let cases = [
        (nested_lists(32), "depth"),
        (QueryValue::Str("a".repeat(1_048_577)), "str"),
        (long_map_key, "keys"),
        (huge_list, "ent"),
        (QueryValue::F64(f64::NAN), "nonfin"),
    ];
    for (value, marker) in cases {
        let params = params_from(&[("v", value)]);
        let error = call_once(&function, &params)
            .await
            .expect_err("over-cap value must raise");
        assert!(
            contains_codec_marker(&error, marker),
            "expected marker {marker}, got {error}"
        );
    }
}

#[test]
fn shamir_lang_rejection_vector_inventory_is_complete() {
    // Byte-level classes that `WasmFunction::call` cannot inject (see the
    // module doc) stay asserted as vector inventory here; they are executed
    // against the guest in `codec_tests.rs`.
    let vectors = codec_vectors();
    for vector in &vectors {
        match &vector.expectation {
            VectorExpectation::Rejected(marker) => assert!(!marker.is_empty()),
            VectorExpectation::Accepted(canonical) => assert!(!canonical.is_empty()),
        }
    }
    for expected in [
        "ext8",
        "timestamp_fixext4",
        "reserved_marker",
        "utf8_overlong_c0_80",
        // map-key grammar representatives for all three contexts
        "record_unsigned_int_key_rejected",
        "record_bin_key_rejected",
        "record_nil_key_rejected",
        "record_float_key_rejected",
        "protocol_signed_positive_key_rejected",
        "protocol_negative_fixint_key_rejected",
        "protocol_string_key_rejected",
        "protocol_duplicate_unsigned_keys",
        "document_zero_id_key_rejected",
        "document_nonminimal_width2_key_rejected",
        "document_invalid_width3_key_rejected",
        "document_string_key_rejected",
        "document_duplicate_bin_keys",
        "map_duplicate_keys",
        "truncated_string_body",
        "trailing_bytes_after_root",
        "depth_33_over_limit",
        "u64_above_i64_max",
        "map_key_bytes_over_cap",
        "string_length_over_cap",
        "f64_non_finite",
        "depth_32_boundary",
    ] {
        assert!(
            vectors.iter().any(|vector| vector.name == expected),
            "vector inventory misses {expected}"
        );
    }
}

#[tokio::test]
async fn shamir_lang_runtime_each_call_runs_on_a_fresh_store_and_succeeds() {
    // Honest framing: `WasmFunction::call` builds a fresh Store per call, so
    // the emitted second-call `call_state` guard can never fire through this
    // API — the guard itself is executed in `codec_tests.rs`. Here each
    // call on the same instance is a fresh instance store with the monotonic
    // allocator, so both succeed.
    let function = runtime_function().await;
    let params = params_from(&[("a", QueryValue::Int(1)), ("b", QueryValue::Int(2))]);
    let mut expected = new_map();
    expected.insert("a".to_string(), QueryValue::Int(1));
    expected.insert("b".to_string(), QueryValue::Int(2));
    let first = call_once(&function, &params)
        .await
        .expect("first call succeeds");
    assert_eq!(first, QueryValue::Map(expected.clone()));
    let second = call_once(&function, &params)
        .await
        .expect("second call succeeds (fresh Store per call)");
    assert_eq!(second, QueryValue::Map(expected));
}

#[tokio::test]
async fn shamir_lang_runtime_grows_memory_for_a_100k_byte_string_round_trip() {
    // Real heap-growth coverage: the 100_000-byte string forces the decoder
    // to heap-copy its payload through `shamir_alloc` (a visible
    // memory.grow delta above the minimum pages) and the identity round
    // trip writes into the 8 MiB output allocation, so the call is EXPECTED
    // to succeed with exact equality.
    let function = runtime_function().await;
    let text = "a".repeat(100_000);
    let params = params_from(&[("s", QueryValue::Str(text.clone()))]);
    let mut expected = new_map();
    expected.insert("s".to_string(), QueryValue::Str(text));
    let result = call_once(&function, &params)
        .await
        .expect("100k string round trip succeeds with heap growth");
    assert_eq!(result, QueryValue::Map(expected));
}

fn recursion_options() -> CompileOptions {
    CompileOptions {
        allow_recursion: true,
        ..CompileOptions::default()
    }
}

async fn call_compiled_on_both_tiers(
    source: &str,
    limits: WasmLimits,
    params: &Params,
) -> Vec<(TierMode, Result<QueryValue, FunctionError>)> {
    let module = compile(source, &recursion_options()).expect("recursive fixture compiles");
    let mut results = Vec::new();
    for mode in [TierMode::Never, TierMode::Now] {
        let engine = Arc::new(WasmEngine::new().expect("engine constructed"));
        let (function, _report) = WasmFunction::from_binary_admitted_blocking(
            engine,
            &module.wasm,
            limits.clone(),
            mode,
            AdmissionPolicy::Load,
        )
        .await
        .expect("recursive module admitted and loaded");
        results.push((mode, call_once(&function, params).await));
    }
    results
}

fn reference_sum(n: i64) -> i64 {
    if n <= 0 {
        0
    } else {
        n + reference_sum(n - 1)
    }
}

fn reference_even_step(n: i64) -> i64 {
    if n <= 0 {
        1
    } else {
        reference_odd_step(n - 1)
    }
}

fn reference_odd_step(n: i64) -> i64 {
    if n <= 0 {
        0
    } else {
        reference_even_step(n - 1)
    }
}

fn reference_count(n: i64) -> i64 {
    if n <= 0 {
        0
    } else {
        1 + reference_count(n - 1)
    }
}

const DIRECT_SUM_SOURCE: &str = r#"
fn sum(n: i64) -> i64 {
  if (n <= 0) { return 0; }
  return n + sum(n - 1);
}
@entry scalar probe(n: i64) -> i64 { return sum(n); }
"#;

#[tokio::test]
async fn recursive_direct_and_deep_match_rust_reference_on_both_tiers() {
    let params = params_from(&[("n", QueryValue::Int(20))]);
    let results =
        call_compiled_on_both_tiers(DIRECT_SUM_SOURCE, WasmLimits::default(), &params).await;
    for (mode, result) in results {
        let value = result.unwrap_or_else(|e| panic!("{mode:?}: {e:?}"));
        assert_eq!(value, QueryValue::Int(reference_sum(20)), "{mode:?}");
    }
    let params = params_from(&[("n", QueryValue::Int(100))]);
    let results =
        call_compiled_on_both_tiers(DIRECT_SUM_SOURCE, WasmLimits::default(), &params).await;
    for (mode, result) in results {
        let value = result.unwrap_or_else(|e| panic!("{mode:?}: {e:?}"));
        assert_eq!(value, QueryValue::Int(reference_sum(100)), "{mode:?}");
    }
}

const MUTUAL_SOURCE: &str = r#"
fn even_step(n: i64) -> i64 {
  if (n <= 0) { return 1; }
  return odd_step(n - 1);
}
fn odd_step(n: i64) -> i64 {
  if (n <= 0) { return 0; }
  return even_step(n - 1);
}
@entry scalar probe(n: i64) -> i64 { return even_step(n); }
"#;

#[tokio::test]
async fn recursive_mutual_matches_rust_reference_on_both_tiers() {
    for n in [10i64, 11, 100] {
        let params = params_from(&[("n", QueryValue::Int(n))]);
        let results =
            call_compiled_on_both_tiers(MUTUAL_SOURCE, WasmLimits::default(), &params).await;
        let expected = reference_even_step(n);
        for (mode, result) in results {
            let value = result.unwrap_or_else(|e| panic!("{mode:?}: {e:?}"));
            assert_eq!(value, QueryValue::Int(expected), "{mode:?}");
        }
    }
}

const DEPTH_SOURCE: &str = r#"
fn rec(n: i64) -> i64 {
  if (n <= 0) { return 0; }
  return 1 + rec(n - 1);
}
@entry scalar probe(n: i64) -> i64 { return rec(n); }
"#;

#[tokio::test]
async fn recursive_depth_128_allowed_and_129_rejected_on_both_tiers() {
    let params = params_from(&[("n", QueryValue::Int(127))]);
    let results = call_compiled_on_both_tiers(DEPTH_SOURCE, WasmLimits::default(), &params).await;
    for (mode, result) in results {
        let value = result.unwrap_or_else(|e| panic!("{mode:?}: {e:?}"));
        assert_eq!(value, QueryValue::Int(reference_count(127)), "{mode:?}");
    }
    let params = params_from(&[("n", QueryValue::Int(128))]);
    let results = call_compiled_on_both_tiers(DEPTH_SOURCE, WasmLimits::default(), &params).await;
    for (mode, result) in results {
        match result {
            Err(FunctionError::Compute(message)) => {
                assert!(
                    message.contains("call depth exceeded"),
                    "{mode:?}: {message}"
                );
            }
            other => panic!("{mode:?}: expected depth compute error, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn recursive_depth_128_mutual_boundary_on_both_tiers() {
    let params = params_from(&[("n", QueryValue::Int(127))]);
    let results = call_compiled_on_both_tiers(MUTUAL_SOURCE, WasmLimits::default(), &params).await;
    for (mode, result) in results {
        let value = result.unwrap_or_else(|e| panic!("{mode:?}: {e:?}"));
        assert_eq!(value, QueryValue::Int(0), "{mode:?}");
    }
    let params = params_from(&[("n", QueryValue::Int(128))]);
    let results = call_compiled_on_both_tiers(MUTUAL_SOURCE, WasmLimits::default(), &params).await;
    for (mode, result) in results {
        match result {
            Err(FunctionError::Compute(message)) => {
                assert!(
                    message.contains("call depth exceeded"),
                    "{mode:?}: {message}"
                );
            }
            other => panic!("{mode:?}: expected depth compute error, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn recursive_function_reached_through_long_helper_chain_on_both_tiers() {
    let mut source = String::new();
    for i in (0..20).rev() {
        let callee = if i == 19 {
            "rec".to_string()
        } else {
            format!("h{}", i + 1)
        };
        source.push_str(&format!(
            "fn h{i}(n: i64) -> i64 {{\n  return {callee}(n);\n}}\n"
        ));
    }
    source.push_str(
        "fn rec(n: i64) -> i64 {\n  if (n <= 0) { return 1; }\n  return 1 + rec(n - 1);\n}\n",
    );
    source.push_str("@entry scalar probe(n: i64) -> i64 { return h0(n); }\n");
    let params = params_from(&[("n", QueryValue::Int(5))]);
    let results = call_compiled_on_both_tiers(&source, WasmLimits::default(), &params).await;
    for (mode, result) in results {
        let value = result.unwrap_or_else(|e| panic!("{mode:?}: {e:?}"));
        assert_eq!(value, QueryValue::Int(6), "{mode:?}");
    }
}

const RUNTIME_HELPER_SOURCE: &str = r#"
fn deep(n: i64, s: string) -> i64 {
  if (n <= 0) {
    if (s == "needle") { return 1; }
    return 0;
  }
  return deep(n - 1, s);
}
@entry scalar probe(n: i64, s: string) -> i64 { return deep(n, s); }
"#;

#[tokio::test]
async fn recursive_runtime_helper_at_max_depth_on_both_tiers() {
    let params = params_from(&[
        ("n", QueryValue::Int(127)),
        ("s", QueryValue::Str("needle".to_string())),
    ]);
    let results =
        call_compiled_on_both_tiers(RUNTIME_HELPER_SOURCE, WasmLimits::default(), &params).await;
    for (mode, result) in results {
        let value = result.unwrap_or_else(|e| panic!("{mode:?}: {e:?}"));
        assert_eq!(value, QueryValue::Int(1), "{mode:?}");
    }
    let params = params_from(&[
        ("n", QueryValue::Int(127)),
        ("s", QueryValue::Str("other".to_string())),
    ]);
    let results =
        call_compiled_on_both_tiers(RUNTIME_HELPER_SOURCE, WasmLimits::default(), &params).await;
    for (mode, result) in results {
        let value = result.unwrap_or_else(|e| panic!("{mode:?}: {e:?}"));
        assert_eq!(value, QueryValue::Int(0), "{mode:?}");
    }
}

#[tokio::test]
async fn worst_admitted_recursive_frame_at_depth_128_on_both_tiers() {
    let mut source = String::from("fn worst(n: i64, a: i64, b: i64) -> i64 {\n");
    for i in 1..=19 {
        source.push_str(&format!("  let l{i}: i64 = {i};\n"));
    }
    let sum: Vec<String> = (1..=19).map(|i| format!("l{i}")).collect();
    source.push_str(&format!(
        "  if (n <= 0) {{ return {}; }}\n",
        sum.join(" + ")
    ));
    source.push_str("  return worst(n - 1, a + l1, b + l2);\n}\n");
    source.push_str("@entry scalar probe(n: i64) -> i64 { return worst(n, 0, 0); }\n");
    let params = params_from(&[("n", QueryValue::Int(127))]);
    let results = call_compiled_on_both_tiers(&source, WasmLimits::default(), &params).await;
    for (mode, result) in results {
        let value = result.unwrap_or_else(|e| panic!("{mode:?}: {e:?}"));
        assert_eq!(value, QueryValue::Int(190), "{mode:?}");
    }
}

const FUEL_BURN_SOURCE: &str = r#"
fn burn(n: i64) -> i64 {
  let i: i64 = 0;
  while (i < 100000) {
    i = i + 1;
  }
  if (n <= 0) { return i; }
  return burn(n - 1);
}
@entry scalar probe(n: i64) -> i64 { return burn(n); }
"#;

#[tokio::test]
async fn recursive_fuel_exhaustion_is_independent_of_depth_on_both_tiers() {
    let limits = WasmLimits {
        fuel: 100_000,
        ..WasmLimits::default()
    };
    let params = params_from(&[("n", QueryValue::Int(3))]);
    let results = call_compiled_on_both_tiers(FUEL_BURN_SOURCE, limits, &params).await;
    for (mode, result) in results {
        match result {
            Err(FunctionError::FuelExhausted) => {}
            other => panic!("{mode:?}: expected fuel exhaustion, got {other:?}"),
        }
    }
}

#[test]
fn compiled_recursive_db_effect_is_rejected() {
    let source = r#"
fn db_rows(n: i64) -> i64 {
  if (n <= 0) {
    let rows: [{ id: i64 }] = db_query("users", null);
    return to_i64(len(rows));
  }
  return db_rows(n - 1);
}
@entry scalar probe(n: i64) -> i64 { return db_rows(n); }
"#;
    let options = CompileOptions {
        stage: Stage::Procedures,
        allow_recursion: true,
        ..CompileOptions::default()
    };
    let error = compile(source, &options).expect_err("recursive db effect rejected");
    match error {
        CompileError::Diagnostics(diags) => {
            assert!(
                diags.iter().any(|d| d.code == "T007"),
                "expected T007, got {diags:?}"
            );
        }
        other => panic!("expected diagnostics, got {other:?}"),
    }
}
