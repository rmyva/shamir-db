//! CI evidence that recursion 128 frames deep stays inside the Wasm stack the
//! engine grants, on both tiers: a call of 128 frames succeeds, also with half
//! the stack, and the 129th frame is refused by the guest counter.

use std::sync::Arc;

use shamir_lang::compile;
use shamir_types::types::common::TMap;
use shamir_types::types::value::QueryValue;

use super::shapes::{locals_answer, locals_function, recursion_options, widest, Shape, SHAPES};
use crate::{
    FnBatch, FnCtx, FunctionError, Params, ShamirFunction, Tier, TierMode, WasmEngine,
    WasmFunction, WasmLimits,
};

const DEPTH: i64 = 128;
const HALF_STACK: usize = WasmEngine::MAX_WASM_STACK_BYTES / 2;
const MODES: [(TierMode, Tier); 2] = [
    (TierMode::Never, Tier::Fast),
    (TierMode::Now, Tier::Optimized),
];

fn with_stack(bytes: usize) -> Arc<WasmEngine> {
    Arc::new(WasmEngine::build_with_wasm_stack(bytes).expect("engine"))
}

fn wasm(source: &str) -> Vec<u8> {
    compile(source, &recursion_options())
        .unwrap_or_else(|error| panic!("{source}: {error:?}"))
        .wasm
}

fn load(engine: &Arc<WasmEngine>, wasm: &[u8], (mode, tier): (TierMode, Tier)) -> WasmFunction {
    let function =
        WasmFunction::from_binary_with_mode(Arc::clone(engine), wasm, WasmLimits::default(), mode)
            .expect("module loads");
    assert_eq!(function.tier(), tier, "{mode:?}");
    function
}

async fn call(
    function: &WasmFunction,
    args: Vec<(&str, QueryValue)>,
) -> Result<QueryValue, FunctionError> {
    let params: TMap<String, QueryValue> = args
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect();
    function
        .call(&FnCtx::new(), &FnBatch::new(), &Params::from_map(params))
        .await
}

fn assert_compute(result: Result<QueryValue, FunctionError>, marker: &str, label: &str) {
    assert!(
        matches!(&result, Err(FunctionError::Compute(message)) if message.contains(marker)),
        "{label}: {result:?}"
    );
}

#[tokio::test]
async fn the_widest_frames_reach_depth_128_with_half_the_stack_to_spare() {
    let engines = [
        (
            "production stack",
            Arc::new(WasmEngine::new().expect("engine")),
        ),
        ("half the stack", with_stack(HALF_STACK)),
    ];
    for shape in SHAPES {
        let live = widest(|live| shape.source(live));
        let module = wasm(&shape.source(live));
        for (stack, engine) in &engines {
            for mode in MODES {
                let label = format!("{shape:?}, {live} live, {stack}, {:?}", mode.0);
                let function = load(engine, &module, mode);
                let value = call(&function, shape.args(DEPTH))
                    .await
                    .unwrap_or_else(|error| panic!("{label}: {error}"));
                assert_eq!(value, QueryValue::Int(shape.answer(DEPTH, live)), "{label}");
                let deeper = call(&function, shape.args(DEPTH + 1)).await;
                assert_compute(deeper, "call depth exceeded", &label);
            }
        }
    }
}

/// The control of the measurement above: the same frames overflow a small
/// stack, and the trap has its own message.
#[tokio::test]
async fn a_stack_too_small_for_the_frames_is_a_stack_error() {
    let engine = with_stack(16 * 1024);
    let shape = Shape::Parameters;
    let live = widest(|live| shape.source(live));
    let module = wasm(&shape.source(live));
    for mode in MODES {
        let function = load(&engine, &module, mode);
        let shallow = call(&function, shape.args(2))
            .await
            .unwrap_or_else(|error| panic!("{:?}: {error}", mode.0));
        assert_eq!(shallow, QueryValue::Int(shape.answer(2, live)));
        let deep = call(&function, shape.args(DEPTH)).await;
        assert_compute(deep, "wasm stack exhausted", "small stack");
    }
}

/// `probe` calls 28 helpers, which reach `rec`, whose base case calls 28 more:
/// close to the non-recursive chain limit of 64.
fn chained(live: usize) -> String {
    const HELPERS: usize = 28;
    let mut source = String::new();
    for (prefix, end) in [("above", "rec(n)"), ("below", "n")] {
        for index in 0..HELPERS {
            let next = if index + 1 == HELPERS {
                end.to_string()
            } else {
                format!("{prefix}{}(n)", index + 1)
            };
            source.push_str(&format!(
                "fn {prefix}{index}(n: i64) -> i64 {{\n  let a: i64 = n + {index};\n  \
                 let r: i64 = {next};\n  return r + a - a;\n}}\n"
            ));
        }
    }
    source.push_str(&locals_function("rec", "rec", "below0(n)", live));
    source.push_str("@entry scalar probe(n: i64) -> i64 { return above0(n); }\n");
    source
}

#[tokio::test]
async fn long_helper_chains_around_a_full_recursion_fit_half_the_stack() {
    let engine = with_stack(HALF_STACK);
    let live = widest(chained);
    let module = wasm(&chained(live));
    for mode in MODES {
        let function = load(&engine, &module, mode);
        let value = call(&function, vec![("n", QueryValue::Int(DEPTH - 1))])
            .await
            .unwrap_or_else(|error| panic!("{:?}: {error}", mode.0));
        assert_eq!(value, QueryValue::Int(locals_answer(DEPTH - 1, live)));
    }
}

const HELPERS_AT_THE_BOTTOM: &str = r#"
fn bottom(s: string, xs: [i32]) -> i64 {
  let up: string = strings::upper(s);
  let sorted: [i32] = sort_by(xs, |a, b| a < b ? -1i32 : 1i32);
  let total: i64 = fold(map(sorted, |x| to_i64(x)), 0, |t, x| t + x);
  let row: { name: string, total: i64 } = { name: up, total: total };
  let want: { name: string, total: i64 } = { name: "DEEP", total: 6 };
  if (row == want && math::floor(2.5) == 2) { return row.total + strings::length(row.name); }
  return -1;
}
fn rec(n: i64, s: string, xs: [i32]) -> i64 {
  if (n <= 0) { return bottom(s, xs); }
  return rec(n - 1, s, xs) + 0;
}
@entry scalar probe(n: i64, s: string) -> i64 { return rec(n, s, [3i32, 1i32, 2i32]); }
"#;

const THROW_AT_THE_BOTTOM: &str = r#"
fn rec(n: i64) -> i64 {
  if (n <= 0) { throw "bottom reached"; }
  return rec(n - 1) + 0;
}
@entry scalar probe(n: i64) -> i64 { return rec(n); }
"#;

/// Guest runtime helpers, `scalar_call` and `raise_error` under 128 frames.
#[tokio::test]
async fn runtime_and_host_helpers_run_under_a_full_recursion() {
    let engine = with_stack(HALF_STACK);
    let helpers = wasm(HELPERS_AT_THE_BOTTOM);
    let thrown = wasm(THROW_AT_THE_BOTTOM);
    for mode in MODES {
        let function = load(&engine, &helpers, mode);
        let args = vec![
            ("n", QueryValue::Int(DEPTH - 1)),
            ("s", QueryValue::Str("deep".to_string())),
        ];
        let value = call(&function, args)
            .await
            .unwrap_or_else(|error| panic!("{:?}: {error}", mode.0));
        assert_eq!(value, QueryValue::Int(10), "{:?}", mode.0);

        let function = load(&engine, &thrown, mode);
        let error = call(&function, vec![("n", QueryValue::Int(DEPTH - 1))])
            .await
            .expect_err("the bottom throws");
        assert!(error.to_string().contains("bottom reached"), "{error}");
    }
}
