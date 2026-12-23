//! Executed nestings with hand-derived results. Every statement that matters
//! appends a decimal digit to `t`, so the result says which statements ran,
//! in which order and how often.

use super::harness::{call, load};
use crate::{FunctionError, WasmEngine};
use shamir_types::types::value::QueryValue;
use std::sync::Arc;

const T: bool = true;
const F: bool = false;

/// `Err` is the message of the `throw` the call must end in.
type Run = (bool, bool, i64, Result<i64, &'static str>);

struct Case {
    name: &'static str,
    helpers: &'static str,
    /// Body of `probe` after `let t: i64 = 0;`.
    body: &'static str,
    runs: &'static [Run],
}

const CASES: &[Case] = &[
    Case {
        name: "statements after an inner if, inside an outer arm",
        helpers: "",
        body: "if (a) { if (b) { t = t*10+1; } else { t = t*10+2; } t = t*10+3; }
               else { t = t*10+4; }
               t = t*10+5; return t;",
        runs: &[(T, T, 0, Ok(135)), (T, F, 0, Ok(235)), (F, F, 0, Ok(45))],
    },
    Case {
        name: "else-if chain",
        helpers: "",
        body: "if (a) { t = t*10+1; } else if (b) { t = t*10+2; } else { t = t*10+3; }
               t = t*10+4; return t;",
        runs: &[(T, F, 0, Ok(14)), (F, T, 0, Ok(24)), (F, F, 0, Ok(34))],
    },
    Case {
        name: "if without else inside an arm",
        helpers: "",
        body: "if (a) { if (b) { t = t*10+1; } } else { t = t*10+2; }
               t = t*10+3; return t;",
        runs: &[(T, T, 0, Ok(13)), (T, F, 0, Ok(3)), (F, F, 0, Ok(23))],
    },
    Case {
        name: "short circuit inside both arms",
        helpers: "",
        body: "let v: bool = false;
               if (a) { v = b && n > 0; t = t*10+1; } else { v = b || n > 0; t = t*10+2; }
               if (v) { t = t*10+3; }
               t = t*10+4; return t;",
        runs: &[
            (T, T, 1, Ok(134)),
            (T, F, 1, Ok(14)),
            (F, F, 1, Ok(234)),
            (F, F, 0, Ok(24)),
        ],
    },
    Case {
        name: "conditionals inside both arms",
        helpers: "",
        body: "if (a) { t = t*10 + (b ? 1 : 2); }
               else { t = t*10 + (n > 0 ? (b ? 3 : 4) : 5); }
               t = t*10+6; return t;",
        runs: &[
            (T, T, 0, Ok(16)),
            (T, F, 0, Ok(26)),
            (F, T, 1, Ok(36)),
            (F, F, 1, Ok(46)),
            (F, F, 0, Ok(56)),
        ],
    },
    Case {
        name: "short circuit does not evaluate its right side",
        helpers: "",
        body: "if (n != 0 && 10 / n > 1) { t = t*10+1; } else { t = t*10+2; }
               if (n == 0 || 10 / n > 1) { t = t*10+3; }
               return t;",
        runs: &[(F, F, 0, Ok(23)), (F, F, 2, Ok(13)), (F, F, 100, Ok(2))],
    },
    Case {
        name: "nested logical operators and conditionals",
        helpers: "",
        body: "if (a && (b && n > 0) || n > 5) { t = t*10+1; } else { t = t*10+2; }
               t = t*10 + (a ? (b ? n + 1 : 2) : (n > 0 ? 3 : 4));
               return t;",
        runs: &[
            (T, T, 5, Ok(16)),
            (T, F, 1, Ok(22)),
            (F, F, 9, Ok(13)),
            (F, F, 0, Ok(24)),
        ],
    },
    Case {
        name: "loop in the then arm of an if without else",
        helpers: "",
        body: "let i: i64 = 0;
               if (a) { while (i < n) { i = i+1; t = t*10+1; } }
               t = t*10+2; return t;",
        runs: &[(T, F, 3, Ok(1112)), (T, F, 0, Ok(2)), (F, F, 3, Ok(2))],
    },
    Case {
        name: "loops in both arms",
        helpers: "",
        body: "if (a) { for (i in 0..n) { t = t*10+1; } }
               else { for (x in [2, 3]) { t = t*10+x; } }
               t = t*10+4; return t;",
        runs: &[(T, F, 3, Ok(1114)), (T, F, 0, Ok(4)), (F, F, 0, Ok(234))],
    },
    Case {
        name: "loop in an else arm, then arm returns",
        helpers: "",
        body: "let i: i64 = 0;
               if (a) { return 7; } else { while (i < 2) { i = i+1; t = t*10+1; } }
               return t*10+3;",
        runs: &[(T, F, 0, Ok(7)), (F, F, 0, Ok(113))],
    },
    Case {
        name: "while with a logical condition",
        helpers: "",
        body: "let i: i64 = 0;
               while (i < n && (a || i < 2)) { i = i+1; t = t*10+1; }
               t = t*10+2; return t;",
        runs: &[(T, F, 4, Ok(11112)), (F, F, 4, Ok(112)), (T, F, 0, Ok(2))],
    },
    Case {
        name: "while with a conditional in its condition",
        helpers: "",
        body: "let i: i64 = 0;
               while (i < (a ? 3 : 1) || (b && i < 4)) { i = i+1; t = t*10+i; }
               return t;",
        runs: &[
            (T, F, 0, Ok(123)),
            (F, F, 0, Ok(1)),
            (F, T, 0, Ok(1234)),
            (T, T, 0, Ok(1234)),
        ],
    },
    Case {
        name: "for over conditional bounds and a conditional list",
        helpers: "",
        body: "for (i in (a ? 1 : 0)..(b ? 3 : 2)) { t = t*10 + i + 1; }
               for (x in (a ? [7] : [8, 9])) { t = t*10 + x; }
               return t;",
        runs: &[
            (T, T, 0, Ok(237)),
            (T, F, 0, Ok(27)),
            (F, T, 0, Ok(12389)),
            (F, F, 0, Ok(1289)),
        ],
    },
    Case {
        name: "continue before an if with else in a for",
        helpers: "",
        body: "for (i in 0..4) {
                 if (i == 1) { continue; }
                 if (b) { t = t*10+1; } else { t = t*10+2; }
                 t = t*10+3;
               }
               t = t*10+4; return t;",
        runs: &[(F, T, 0, Ok(1_313_134)), (F, F, 0, Ok(2_323_234))],
    },
    Case {
        name: "break in a nested if in a for",
        helpers: "",
        body: "for (i in 0..5) {
                 if (a) { if (i == 2) { break; } t = t*10+1; } else { t = t*10+2; }
                 t = t*10+3;
               }
               t = t*10+4; return t;",
        runs: &[(T, F, 0, Ok(13_134)), (F, F, 0, Ok(23_232_323_234))],
    },
    Case {
        name: "if with else inside a while",
        helpers: "",
        body: "let i: i64 = 0;
               while (i < 3) {
                 i = i+1;
                 if (a) { if (b) { t = t*10+1; } else { t = t*10+2; } t = t*10+3; }
                 else { t = t*10+4; }
                 t = t*10+5;
               }
               return t;",
        runs: &[
            (T, T, 0, Ok(135_135_135)),
            (T, F, 0, Ok(235_235_235)),
            (F, F, 0, Ok(454_545)),
        ],
    },
    Case {
        name: "nested loops with break and continue",
        helpers: "",
        body: "for (i in 0..3) {
                 let j: i64 = 0;
                 while (j < 3) {
                   j = j+1;
                   if (j == 2) { if (a) { continue; } else { break; } }
                   t = t*10 + j;
                 }
                 if (i == 1 && b) { continue; }
                 t = t*10+9;
               }
               return t;",
        runs: &[
            (T, T, 0, Ok(13_913_139)),
            (T, F, 0, Ok(139_139_139)),
            (F, T, 0, Ok(19_119)),
            (F, F, 0, Ok(191_919)),
        ],
    },
    Case {
        name: "loops inside ifs inside loops",
        helpers: "",
        body: "if (a) {
                 for (i in 0..2) {
                   if (b) { for (x in [5, 6]) { if (x == 5) { continue; } t = t*10 + x; } }
                   else { while (t < 100) { t = t*10+7; if (t > 10) { break; } } }
                   t = t*10 + i;
                 }
               }
               t = t*10+3; return t;",
        runs: &[
            (T, T, 0, Ok(60_613)),
            (T, F, 0, Ok(77_013)),
            (F, F, 0, Ok(3)),
        ],
    },
    Case {
        name: "both arms leave the loop body",
        helpers: "",
        body: "let i: i64 = 0;
               while (i < 3) { i = i+1; if (i < n) { continue; } else { break; } t = 99; }
               if (a) { return i; } else { return i*10; }",
        runs: &[
            (T, F, 10, Ok(3)),
            (F, F, 10, Ok(30)),
            (T, F, 2, Ok(2)),
            (F, F, 2, Ok(20)),
        ],
    },
    Case {
        name: "early return from a for",
        helpers: "",
        body: "for (i in 0..n) { if (a) { if (i == 1) { return t*10+8; } } t = t*10+1; }
               return t*10+2;",
        runs: &[(T, F, 3, Ok(18)), (F, F, 3, Ok(1112)), (T, F, 0, Ok(2))],
    },
    Case {
        name: "for body that always leaves",
        helpers: "",
        body: "for (x in [1, 2]) { if (a) { return x; } else { break; } }
               return 9;",
        runs: &[(T, F, 0, Ok(1)), (F, F, 0, Ok(9))],
    },
    Case {
        name: "statements after continue, break and return never run",
        helpers: "",
        body: "for (i in 0..2) { t = t*10+1; continue; t = t*10+9; }
               while (true) { break; t = 99; }
               return t; return 0;",
        runs: &[(F, F, 0, Ok(11))],
    },
    Case {
        name: "throw inside nested arms",
        helpers: "",
        body: "if (a) { if (b) { throw \"deep\"; } t = t*10+1; } else { t = t*10+2; }
               return t;",
        runs: &[(T, T, 0, Err("deep")), (T, F, 0, Ok(1)), (F, F, 0, Ok(2))],
    },
    Case {
        name: "calls with block-opening arguments in arms",
        helpers: "fn pick(x: bool, y: i64) -> i64 { if (x) { return y; } else { return y+1; } }",
        body: "if (a) { t = pick(b && n > 0, n > 1 ? 4 : 6); }
               else { t = pick(b || n > 0, 2) + pick(a, b ? 3 : 4); }
               return t;",
        runs: &[
            (T, T, 2, Ok(4)),
            (T, F, 2, Ok(5)),
            (F, T, 0, Ok(6)),
            (F, F, 0, Ok(8)),
        ],
    },
    // The inner join is filled before the outer `else` arm but placed after
    // it: its condition must still be the one the source wrote.
    Case {
        name: "condition of a block filled before an earlier one",
        helpers: "",
        body: "let i: i64 = 0;
               while (i < 1) {
                 i = i+1;
                 if (n > 0) {
                   if (n > 1) { t = 1; }
                   const keep: bool = a;
                   if (b) { continue; }
                 } else { t = 2; }
                 t = t + 100;
               }
               return t;",
        runs: &[
            (T, F, 1, Ok(100)),
            (F, T, 1, Ok(0)),
            (F, F, 2, Ok(101)),
            (F, F, 0, Ok(102)),
        ],
    },
];

#[tokio::test]
async fn nestings_run_the_statements_the_source_says() {
    let engine = Arc::new(WasmEngine::new().expect("engine constructed"));
    let mut failures = Vec::new();
    for case in CASES {
        let source = format!(
            "{}\n@entry scalar probe(a: bool, b: bool, n: i64) -> i64 {{\n\
             let t: i64 = 0;\n{}\n}}\n",
            case.helpers, case.body
        );
        let function = match load(&engine, &source).await {
            Ok(function) => function,
            Err(error) => {
                failures.push(format!("{}: {error}", case.name));
                continue;
            }
        };
        for &(a, b, n, expected) in case.runs {
            let got = call(&function, a, b, n).await;
            let matches = match (&got, expected) {
                (Ok(value), Ok(wanted)) => *value == QueryValue::Int(wanted),
                (Err(FunctionError::User(message)), Err(wanted)) => message == wanted,
                _ => false,
            };
            if !matches {
                failures.push(format!(
                    "{} (a={a}, b={b}, n={n}): expected {expected:?}, got {got:?}",
                    case.name
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
