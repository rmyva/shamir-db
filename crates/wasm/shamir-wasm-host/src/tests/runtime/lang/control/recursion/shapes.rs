//! Recursive sources whose frames hold as many values across the recursive
//! call as the compiler's frame ceiling admits.

use shamir_lang::{compile, CompileError, CompileOptions};
use shamir_types::types::value::QueryValue;

/// The ways a recursive frame gets heavy.
#[derive(Clone, Copy, Debug)]
pub(super) enum Shape {
    Locals,
    Parameters,
    Mutual,
    Lambda,
}

pub(super) const SHAPES: [Shape; 4] = [
    Shape::Locals,
    Shape::Parameters,
    Shape::Mutual,
    Shape::Lambda,
];

pub(super) fn recursion_options() -> CompileOptions {
    CompileOptions {
        allow_recursion: true,
        ..CompileOptions::default()
    }
}

/// The most live values, up to 64, the compiler admits in `source`; one more
/// is refused by the frame ceiling and by nothing else.
pub(super) fn widest(source: impl Fn(usize) -> String) -> usize {
    let live = (1..=64)
        .rev()
        .find(|&live| compile(&source(live), &recursion_options()).is_ok())
        .expect("some width compiles");
    assert!(live >= 4, "a frame of {live} live values proves nothing");
    match compile(&source(live + 1), &recursion_options()) {
        Err(CompileError::LimitExceeded { code: "B001", .. }) => {}
        Err(CompileError::Diagnostics(found)) if found.iter().any(|d| d.code == "B001") => {}
        other => panic!("{live} live values are not the frame ceiling: {other:?}"),
    }
    live
}

/// `n + 1`, `2n + 1`, ... as locals.
fn declarations(live: usize) -> String {
    (0..live)
        .map(|index| match index.checked_sub(1) {
            None => "  let v0: i64 = n + 1;\n".to_string(),
            Some(previous) => format!("  let v{index}: i64 = v{previous} + n;\n"),
        })
        .collect()
}

fn joined(prefix: &str, indices: std::ops::Range<usize>, separator: &str) -> String {
    let names: Vec<String> = indices.map(|index| format!("{prefix}{index}")).collect();
    names.join(separator)
}

/// A function that keeps `live` locals across its call of `next`.
pub(super) fn locals_function(name: &str, next: &str, base: &str, live: usize) -> String {
    format!(
        "fn {name}(n: i64) -> i64 {{\n  if (n <= 0) {{ return {base}; }}\n{}  \
         let r: i64 = {next}(n - 1);\n  return r + {};\n}}\n",
        declarations(live),
        joined("v", 0..live, " + ")
    )
}

/// The sum of the locals over the frames `1..=n` of [`locals_function`].
pub(super) fn locals_answer(n: i64, live: usize) -> i64 {
    let live = live as i64;
    live * (live + 1) / 2 * (n * (n + 1) / 2) + live * n
}

impl Shape {
    /// The module holding `live` values across the recursive call.
    pub(super) fn source(self, live: usize) -> String {
        match self {
            Shape::Locals => format!(
                "{}@entry scalar probe(n: i64) -> i64 {{ return rec(n); }}\n",
                locals_function("rec", "rec", "0", live)
            ),
            Shape::Mutual => format!(
                "{}{}@entry scalar probe(n: i64) -> i64 {{ return even(n); }}\n",
                locals_function("even", "odd", "0", live),
                locals_function("odd", "even", "0", live)
            ),
            Shape::Parameters => {
                let declared: Vec<String> = (1..=live).map(|i| format!("p{i}: i64")).collect();
                let passed: Vec<String> = (1..=live).map(|i| i.to_string()).collect();
                let names = joined("p", 1..live + 1, ", ");
                format!(
                    "fn rec(n: i64, {}) -> i64 {{\n  if (n <= 0) {{ return 0; }}\n  \
                     let r: i64 = rec(n - 1, {names});\n  return r + {};\n}}\n\
                     @entry scalar probe(n: i64) -> i64 {{ return rec(n, {}); }}\n",
                    declared.join(", "),
                    joined("p", 1..live + 1, " + "),
                    passed.join(", ")
                )
            }
            Shape::Lambda => format!(
                "fn depth(n: i64) -> i64 {{\n  if (n <= 0) {{ return 0; }}\n{}  \
                 let r: i64 = fold(map([n - 1], |m| depth(m) + v{}), 0, |a, x| a + x);\n  \
                 return r + {};\n}}\n\
                 fn pad(k: i64, n: i64) -> i64 {{\n  if (k <= 0) {{ return depth(n); }}\n  \
                 return pad(k - 1, n);\n}}\n\
                 @entry scalar probe(k: i64, n: i64) -> i64 {{ return pad(k, n); }}\n",
                declarations(live),
                live - 1,
                joined("v", 0..live, " + ")
            ),
        }
    }

    /// Entry arguments that make `frames` recursive frames active at once.
    pub(super) fn args(self, frames: i64) -> Vec<(&'static str, QueryValue)> {
        match self {
            // `depth` and its lambda alternate; `pad` fills up to `frames`
            Shape::Lambda => {
                let n = (frames - 2) / 2;
                vec![
                    ("k", QueryValue::Int(frames - 2 * n - 2)),
                    ("n", QueryValue::Int(n)),
                ]
            }
            _ => vec![("n", QueryValue::Int(frames - 1))],
        }
    }

    /// What `probe` answers for [`Shape::args`].
    pub(super) fn answer(self, frames: i64, live: usize) -> i64 {
        match self {
            Shape::Locals | Shape::Mutual => locals_answer(frames - 1, live),
            Shape::Parameters => {
                let live = live as i64;
                (frames - 1) * (live * (live + 1) / 2)
            }
            Shape::Lambda => {
                let n = (frames - 2) / 2;
                // the captured `v{live - 1}` of each level is `live * n + 1`
                locals_answer(n, live) + live as i64 * (n * (n + 1) / 2) + n
            }
        }
    }
}
