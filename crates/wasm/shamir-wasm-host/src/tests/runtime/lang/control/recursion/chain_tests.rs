//! Chains of non-recursive functions against the compiler's stack bound: a
//! chain that could exhaust the Wasm stack is refused, and the longest one
//! admitted runs on both tiers.

use std::sync::Arc;

use shamir_lang::api::CompileLimits;
use shamir_lang::{compile, CompileError, CompileOptions};
use shamir_types::types::common::TMap;
use shamir_types::types::value::QueryValue;

use crate::{
    FnBatch, FnCtx, Params, ShamirFunction, Tier, TierMode, WasmEngine, WasmFunction, WasmLimits,
};

/// Locals each function of the chain keeps across its call.
const LIVE: usize = 250;

/// `probe` calls `length` functions in a chain, each with `LIVE` locals.
fn chain(length: usize) -> String {
    let mut source = String::new();
    for index in 0..length {
        source.push_str(&format!("fn f{index}(n: i64) -> i64 {{\n"));
        source.push_str("  let v0: i64 = n + 1;\n");
        for local in 1..LIVE {
            source.push_str(&format!("  let v{local}: i64 = v{} + n;\n", local - 1));
        }
        let next = if index + 1 == length {
            "0".to_string()
        } else {
            format!("f{}(n)", index + 1)
        };
        source.push_str(&format!("  let s: i64 = {next};\n"));
        for local in 0..LIVE {
            source.push_str(&format!("  s = s + v{local};\n"));
        }
        source.push_str("  return s;\n}\n");
    }
    source.push_str("@entry scalar probe(n: i64) -> i64 { return f0(n); }\n");
    source
}

/// Locals of a [`plain_chain`] function: copies of `n`, little code for much
/// stack, because the code of a module is capped at 64 KiB.
const PLAIN: usize = 150;

/// `probe` calls `length` functions in a chain, each with `PLAIN` locals; every
/// function adds its first and its last one to what it calls.
fn plain_chain(length: usize) -> String {
    let mut source = String::new();
    for index in 0..length {
        source.push_str(&format!("fn f{index}(n: i64) -> i64 {{\n"));
        for local in 0..PLAIN {
            source.push_str(&format!("  let v{local}: i64 = n;\n"));
        }
        let next = if index + 1 == length {
            "0".to_string()
        } else {
            format!("f{}(n)", index + 1)
        };
        source.push_str(&format!(
            "  let s: i64 = {next};\n  return s + v0 + v{};\n}}\n",
            PLAIN - 1
        ));
    }
    source.push_str("@entry scalar probe(n: i64) -> i64 { return f0(n); }\n");
    source
}

fn admits(length: usize) -> bool {
    compile(&plain_chain(length), &CompileOptions::default()).is_ok()
}

/// 40 such frames are more than the Wasm stack holds on the baseline tier.
#[test]
fn a_chain_the_stack_cannot_hold_does_not_compile() {
    let error = compile(&chain(40), &CompileOptions::default()).expect_err("40 frames");
    let CompileError::Diagnostics(diagnostics) = error else {
        panic!("expected a diagnostic, got {error:?}");
    };
    let first = diagnostics.first().expect("a diagnostic");
    assert_eq!(first.code, "B001", "{first}");
    assert!(first.message.contains("function `f"), "{first}");
}

#[tokio::test]
async fn the_longest_admitted_chain_runs_on_both_tiers() {
    let length = (1..40)
        .rev()
        .find(|&length| admits(length))
        .unwrap_or_else(|| {
            let single = compile(&plain_chain(1), &CompileOptions::default());
            panic!(
                "no chain compiles, not even one function: {:?}",
                single.err()
            )
        });
    assert!(length >= 8, "{length} functions of {PLAIN} locals");
    let module = compile(&plain_chain(length), &CompileOptions::default()).expect("admitted chain");
    let engine = Arc::new(WasmEngine::new().expect("engine"));
    for (mode, tier) in [
        (TierMode::Never, Tier::Fast),
        (TierMode::Now, Tier::Optimized),
    ] {
        let function = WasmFunction::from_binary_with_mode(
            Arc::clone(&engine),
            &module.wasm,
            WasmLimits::default(),
            mode,
        )
        .expect("module loads");
        assert_eq!(function.tier(), tier, "{mode:?}");
        let params: TMap<String, QueryValue> = [("n".to_string(), QueryValue::Int(1))]
            .into_iter()
            .collect();
        let value = function
            .call(&FnCtx::new(), &FnBatch::new(), &Params::from_map(params))
            .await
            .unwrap_or_else(|error| panic!("{mode:?}, {length} functions: {error}"));
        assert_eq!(value, QueryValue::Int(2 * length as i64), "{mode:?}");
    }
}

/// The compiler's budget and its reserve fit the stack the engine grants.
#[test]
fn the_compile_budget_fits_the_engine_stack() {
    let budget = CompileLimits::default().max_stack_bytes;
    assert!(budget + 64 * 1024 <= WasmEngine::MAX_WASM_STACK_BYTES);
}
