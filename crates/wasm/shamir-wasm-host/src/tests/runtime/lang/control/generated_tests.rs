//! Generated nestings against the interpreter of `program.rs`. The seed is
//! fixed unless the nightly run moves it.

use super::harness::{call, load};
use super::program::{function_text, generate, interpret, Rng, Stmt};
use crate::{FunctionError, WasmEngine};
use shamir_types::types::value::QueryValue;
use std::sync::Arc;

const SEED: u64 = 0x2451;
const MODULES: usize = 72;
/// Two generated functions stay below the compiler's IR node limit.
const FUNCTIONS: usize = 2;

/// `base`, moved by `SHAMIR_PROP_SEED` when the nightly run sets it. Printed,
/// so a failure names the inputs that made it.
fn seed(base: u64) -> u64 {
    let seed = match std::env::var("SHAMIR_PROP_SEED") {
        Ok(run) => {
            let run: u64 = run.parse().expect("SHAMIR_PROP_SEED is a number");
            (base ^ run.wrapping_mul(0x9E37_79B9_7F4A_7C15)).max(1)
        }
        Err(_) => base,
    };
    eprintln!("property seed: {seed:#x} (base {base:#x})");
    seed
}

/// The entry returns every function's accumulator, so the first one (in call
/// order) that throws decides the error.
fn expected(
    functions: &[(Vec<Stmt>, usize)],
    a: bool,
    b: bool,
    n: i64,
) -> Result<QueryValue, String> {
    let mut results = Vec::with_capacity(functions.len());
    for (index, (body, vars)) in functions.iter().enumerate() {
        let value = interpret(body, *vars, a, b, n).ok_or_else(|| format!("t{index}"))?;
        results.push(QueryValue::Int(value));
    }
    Ok(QueryValue::List(results))
}

#[tokio::test]
async fn generated_programs_agree_with_the_interpreter() {
    let engine = Arc::new(WasmEngine::new().expect("engine constructed"));
    let mut rng = Rng(seed(SEED));
    for module in 0..MODULES {
        let functions: Vec<(Vec<Stmt>, usize)> =
            (0..FUNCTIONS).map(|_| generate(&mut rng)).collect();
        let mut source = "fn nothing() -> null { return; }\n".to_string();
        let mut calls = Vec::with_capacity(FUNCTIONS);
        for (index, (body, _)) in functions.iter().enumerate() {
            source.push_str(&function_text(index, body));
            calls.push(format!("f{index}(a, b, n)"));
        }
        source.push_str(&format!(
            "@entry scalar probe(a: bool, b: bool, n: i64) -> [i64] {{\nreturn [{}];\n}}\n",
            calls.join(", ")
        ));
        let function = load(&engine, &source)
            .await
            .unwrap_or_else(|error| panic!("module {module}: {error}\n{source}"));
        for (a, b) in [(false, false), (false, true), (true, false), (true, true)] {
            for n in [0, 1, 3] {
                let got = call(&function, a, b, n).await.map_err(|error| match error {
                    FunctionError::User(message) => message,
                    other => format!("{other:?}"),
                });
                assert_eq!(
                    got,
                    expected(&functions, a, b, n),
                    "module {module}, a={a}, b={b}, n={n}\n{source}"
                );
            }
        }
    }
}
