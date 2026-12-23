//! Operands of `==`/`!=` always run, `T` compares with `T?`, a `-> null` call
//! is a value, and literals at the integer borders compile.

use super::harness::{call, load};
use crate::{FunctionError, WasmEngine};
use shamir_lang::{compile, CompileOptions, Stage};
use shamir_types::types::value::QueryValue;
use std::sync::Arc;

const HELPERS: &str = "\
fn boom(x: bool) -> null { if (x) { throw \"ran\"; } }
fn left() -> i64? { throw \"left\"; }
fn right() -> null { throw \"right\"; }
";

/// The entry's result, or the message it threw.
async fn run(helpers: &str, body: &str, a: bool, b: bool, n: i64) -> Result<i64, String> {
    let engine = Arc::new(WasmEngine::new().expect("engine constructed"));
    let source =
        format!("{helpers}@entry scalar probe(a: bool, b: bool, n: i64) -> i64 {{\n{body}\n}}\n");
    let function = load(&engine, &source)
        .await
        .unwrap_or_else(|error| panic!("{error}\n{source}"));
    match call(&function, a, b, n).await {
        Ok(QueryValue::Int(value)) => Ok(value),
        Ok(other) => panic!("unexpected result {other:?}\n{source}"),
        Err(FunctionError::User(message)) => Err(message),
        Err(other) => panic!("unexpected error {other:?}\n{source}"),
    }
}

#[tokio::test]
async fn equality_with_a_null_side_runs_both_operands() {
    let cases = [
        "boom(true) == null",
        "null == boom(true)",
        "boom(true) != boom(false)",
        "boom(false) == boom(true)",
    ];
    for case in cases {
        let body = format!("return ({case}) ? 1 : 0;");
        let got = run(HELPERS, &body, false, false, 0).await;
        assert_eq!(got, Err("ran".to_string()), "{case}");
    }
    for case in ["boom(true) == t", "t != boom(true)"] {
        let body = format!("let t: i64? = null;\nreturn ({case}) ? 1 : 0;");
        let got = run(HELPERS, &body, false, false, 0).await;
        assert_eq!(got, Err("ran".to_string()), "{case}");
    }
    let body = "return (left() == right()) ? 1 : 0;";
    assert_eq!(
        run(HELPERS, body, false, false, 0).await,
        Err("left".to_string())
    );
    let body = "return (right() != left()) ? 1 : 0;";
    assert_eq!(
        run(HELPERS, body, false, false, 0).await,
        Err("right".to_string())
    );
}

#[tokio::test]
async fn a_null_call_is_a_value() {
    let helpers = "\
fn nothing() -> null { return; }
fn take(x: null) -> i64 { return 1; }
";
    let body = "\
let v = nothing();
let w = a ? nothing() : null;
let list = [nothing(), v];
return take(nothing()) + (is_null(w) ? 10 : 0) + to_i64(len(list)) * 100;";
    for a in [false, true] {
        assert_eq!(run(helpers, body, a, false, 0).await, Ok(211));
    }
}

#[tokio::test]
async fn a_value_compares_with_its_optional() {
    let body = "\
let x: i64? = a ? n : null;
let y: i64 = 3;
let chosen: i64 = b ? 3 : 4;
return (x == y ? 1 : 0) + (x != y ? 10 : 0) + (y == x ? 100 : 0)
    + (x == (b ? 3 : 4) ? 1000 : 0) + (chosen == x ? 10000 : 0);";
    for (a, b, n, expected) in [
        (true, true, 3, 11101),
        (true, false, 3, 101),
        (true, true, 0, 10),
        (false, true, 3, 10),
    ] {
        assert_eq!(run("", body, a, b, n).await, Ok(expected), "{a} {b} {n}");
    }
}

#[tokio::test]
async fn optionals_of_every_shape_compare_with_values() {
    let body = "\
let flag: bool? = a ? true : null;
let narrow: i32? = a ? 7 : null;
let real: f64? = a ? 1.5 : null;
let text: string? = a ? \"k\" : null;
let list: [i64]? = a ? [1, 2] : null;
let row: {v: i64}? = a ? {v: 1} : null;
let plain: {v: i64} = {v: 1};
return (flag == true ? 1 : 0) + (7i32 == narrow ? 2 : 0) + (real == 1.5 ? 4 : 0)
    + (text == \"k\" ? 8 : 0) + (list == [1, 2] ? 16 : 0) + (row == plain ? 32 : 0)
    + (flag != true ? 64 : 0);";
    assert_eq!(run("", body, true, false, 0).await, Ok(63));
    assert_eq!(run("", body, false, false, 0).await, Ok(64));
}

#[tokio::test]
async fn lists_of_nulls_compare() {
    let body = "\
let xs = [null];
let o = a ? xs : null;
return (o == o ? 1 : 0) + (xs == [null, null] ? 10 : 0) + (o == xs ? 100 : 0);";
    assert_eq!(run("", body, true, false, 0).await, Ok(101));
    assert_eq!(run("", body, false, false, 0).await, Ok(1));
}

#[tokio::test]
async fn a_record_literal_fills_an_optional_record() {
    let helpers = "fn make() -> {v: i64}? { return {v: 5}; }\n";
    let body = "\
let r: {v: i64}? = {v: 7};
return unwrap(r).v * 10 + unwrap(make()).v;";
    assert_eq!(run(helpers, body, false, false, 0).await, Ok(75));
}

#[tokio::test]
async fn the_integer_borders_are_literals() {
    let cases = [
        ("let x: i32 = -2147483648;\nreturn to_i64(x);", -2147483648),
        (
            "let x: i32? = -2147483648;\nreturn to_i64(unwrap(x));",
            -2147483648,
        ),
        ("return to_i64(-2147483648);", -2147483648),
        (
            "let x: i32 = -2147483648i32;\nreturn to_i64(x);",
            -2147483648,
        ),
        ("return -2147483648;", -2147483648),
        ("let x: i32 = 2147483647;\nreturn to_i64(x);", 2147483647),
        ("return -9223372036854775808;", i64::MIN),
        ("return 9223372036854775807;", i64::MAX),
    ];
    for (body, expected) in cases {
        assert_eq!(run("", body, false, false, 0).await, Ok(expected), "{body}");
    }
}

#[test]
fn an_opaque_value_has_no_equality() {
    let source = "@entry procedure p(a: bool) -> i64 {\n\
         let same: bool = (a ? batch() : null) == batch();\n\
         return 0;\n}\n";
    let error = compile(
        source,
        &CompileOptions {
            stage: Stage::Procedures,
            ..CompileOptions::default()
        },
    )
    .expect_err("opaque equality is refused");
    assert!(format!("{error:?}").contains("T003"), "{error:?}");
}
