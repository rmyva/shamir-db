//! The compile-time stack bound over call chains, lambdas and recursion.

use crate::api::CompileLimits;
use crate::{compile, CompileError, CompileOptions, Stage};

fn options(max_stack_bytes: usize) -> CompileOptions {
    CompileOptions {
        stage: Stage::Procedures,
        allow_recursion: true,
        limits: CompileLimits {
            max_stack_bytes,
            ..CompileLimits::default()
        },
        ..CompileOptions::default()
    }
}

/// The smallest stack budget that admits `source`.
pub(super) fn need(source: &str) -> usize {
    let admits = |limit: usize| compile(source, &options(limit)).is_ok();
    let mut admitted = CompileLimits::default().max_stack_bytes;
    assert!(admits(admitted), "{source}");
    let mut refused = 0;
    while admitted - refused > 1 {
        let middle = refused + (admitted - refused) / 2;
        if admits(middle) {
            admitted = middle;
        } else {
            refused = middle;
        }
    }
    admitted
}

/// The message of the `B001` refusal of `source` under `limit`.
fn refusal(source: &str, limit: usize) -> String {
    match compile(source, &options(limit)) {
        Err(CompileError::Diagnostics(diagnostics)) => {
            let first = diagnostics.first().expect("a diagnostic");
            assert_eq!(first.code, "B001", "{first}");
            first.message.clone()
        }
        other => panic!("{source}: expected a stack refusal, got {:?}", other.err()),
    }
}

/// `probe` calls `length` functions in a chain.
fn chain(length: usize) -> String {
    let mut source: String = (0..length)
        .map(|index| {
            let next = if index + 1 == length {
                "n".to_string()
            } else {
                format!("f{}(n)", index + 1)
            };
            format!("fn f{index}(n: i64) -> i64 {{ return {next}; }}\n")
        })
        .collect();
    source.push_str("@entry scalar probe(n: i64) -> i64 { return f0(n); }\n");
    source
}

#[test]
fn a_chain_needs_the_sum_of_its_frames() {
    let [three, four, five] = [3, 4, 5].map(|length| need(&chain(length)));
    assert!(four > three, "{three} {four}");
    assert_eq!(five - four, four - three, "{three} {four} {five}");
}

#[test]
fn a_chain_over_the_budget_is_refused_by_name() {
    let source = chain(4);
    let message = refusal(&source, need(&source) - 1);
    assert!(message.contains("function `probe`"), "{message}");
}

/// A function called only through a lambda is on the chain, with the frames of
/// the lambda and of the helper that calls it.
#[test]
fn a_lambda_and_its_helper_are_on_the_chain() {
    let heavy: String = (0..200).map(|_| "x = x + 1; ").collect();
    let heavy = format!("fn heavy(n: i64) -> i64 {{ let x: i64 = n; {heavy}return x; }}\n");
    let direct = format!("{heavy}@entry scalar probe(n: i64) -> i64 {{ return heavy(n); }}\n");
    let through = format!(
        "{heavy}@entry scalar probe(n: i64) -> i64 {{\n\
           return fold(map([n], |x| heavy(x)), 0, |a, x| a + x);\n\
         }}\n"
    );
    let (direct, through) = (need(&direct), need(&through));
    assert!(through >= direct + 512, "{direct} {through}");
}

#[test]
fn recursion_is_charged_for_128_frames() {
    let source = "fn down(n: i64) -> i64 { if (n <= 0) { return 0; } return down(n - 1); }\n\
                  @entry scalar probe(n: i64) -> i64 { return down(n); }\n";
    let needed = need(source);
    assert!(needed > 128 * 800, "{needed}");
    let message = refusal(source, needed - 1);
    assert!(message.contains("bytes of stack"), "{message}");
}

#[test]
fn the_budget_leaves_a_reserve_of_the_engine_stack() {
    assert_eq!(CompileLimits::default().max_stack_bytes, 458_752);
}
