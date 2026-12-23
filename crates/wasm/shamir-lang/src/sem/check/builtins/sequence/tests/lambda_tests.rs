//! Where a lambda may stand, what it may read and call, and the limits.

use crate::{compile, CompileError, CompileOptions, Stage};

fn options() -> CompileOptions {
    CompileOptions {
        stage: Stage::Procedures,
        ..CompileOptions::default()
    }
}

fn first_code(source: &str) -> &'static str {
    match compile(source, &options()) {
        Err(CompileError::Diagnostics(diagnostics)) => diagnostics[0].code,
        other => panic!("expected diagnostics for {source}, got {other:?}"),
    }
}

/// A scalar entry over `xs: [i64]` returning `[i64]` from `body`.
fn entry(body: &str) -> String {
    format!("@entry scalar probe(xs: [i64]) -> [i64] {{ {body} }}")
}

#[test]
fn a_lambda_elsewhere_than_a_combinator_argument_is_t001() {
    for body in [
        "let f = |x| x; return xs;",
        "return |x| x;",
        "return [|x| x];",
        "return push(xs, |x| x);",
        "return map(|x| x, xs);",
        "return map(xs, (|x| x));",
        "return fold(xs, |a| a, |a, x| a);",
        "return !|x| x;",
        "return filter(xs, |x| true || |y| y);",
    ] {
        assert_eq!(first_code(&entry(body)), "T001", "{body}");
    }
    let user =
        "fn f(n: i64) -> i64 { return n; }\n@entry scalar probe() -> i64 { return f(|x| x); }";
    assert_eq!(first_code(user), "T001");
}

#[test]
fn a_combinator_checks_its_arguments() {
    for (body, code) in [
        ("return map(xs);", "T004"),
        ("return map(xs, |a, b| a);", "T004"),
        ("return map(xs, || 1);", "T004"),
        ("return map(xs, | | 1);", "T004"),
        ("return fold(xs, 0, |x| x);", "T004"),
        ("return sort_by(xs, |a| 0);", "T004"),
        ("return map(xs, xs);", "T001"),
        ("return map(1, |x| x);", "T001"),
        ("return filter(xs, |x| x);", "T001"),
        ("return sort_by(xs, |a, b| a - b);", "T002"),
        ("return fold(xs, null, |a, x| a);", "T001"),
        ("let ys = map(xs, |x| null); return xs;", "T001"),
        ("return map(xs, |x, x| x);", "T004"),
        ("return fold(xs, xs, |a, a| a);", "N002"),
        ("return map(xs, |len| len);", "N002"),
        ("let map = 1; return xs;", "N002"),
    ] {
        assert_eq!(first_code(&entry(body)), code, "{body}");
    }
}

#[test]
fn a_lambda_is_pure() {
    for body in [
        "let r = map(xs, |x| len(db_query(\"users\", null)));",
        "let r = filter(xs, |x| is_null(rows(x)));",
        "let r = map(xs, |x| reject(\"a\", \"b\"));",
        "let r = map(xs, |x| call(\"remote\", {}));",
    ] {
        let source = format!(
            "fn rows(n: i64) -> i64? {{ let all: [{{ id: i64 }}] = db_query(\"users\", null); return n; }}
             @entry procedure p(xs: [i64]) -> [i64] {{ {body} return xs; }}"
        );
        assert_eq!(first_code(&source), "T007", "{body}");
    }
    // a pure helper is fine
    let source = "fn double(n: i64) -> i64 { return n * 2; }
                  @entry scalar probe(xs: [i64]) -> [i64] { return map(xs, |x| double(x)); }";
    compile(source, &options()).expect("pure call inside a lambda");
}

#[test]
fn a_captured_local_is_never_assigned_again() {
    for body in [
        "let n = 1; n = 2; return map(xs, |x| x + n);",
        "let n = 1; let r = map(xs, |x| x + n); n = 2; return r;",
        "let n = 1; while (n < 3) { n = n + 1; } return filter(xs, |x| x > n);",
        "let n = 1; let r = map(xs, |x| fold(xs, n, |a, y| a + y)); n = 3; return r;",
    ] {
        assert_eq!(first_code(&entry(body)), "T001", "{body}");
    }
    for body in [
        "let n = 1; return map(xs, |x| x + n);",
        "const n = 1; return map(xs, |x| x + n);",
        "let n = 1; n = 2; const m = n; return map(xs, |x| x + m);",
        "let n = 1; n = 2; return map(xs, |n| n + 1);",
    ] {
        compile(&entry(body), &options()).unwrap_or_else(|error| panic!("{body}: {error:?}"));
    }
}

#[test]
fn logical_or_keeps_its_meaning() {
    for body in [
        "return filter(xs, |x| x > 0 || x < -1);",
        "let a = true || false; return filter(xs, |x| a || x == 0);",
    ] {
        compile(&entry(body), &options()).unwrap_or_else(|error| panic!("{body}: {error:?}"));
    }
}

#[test]
fn lambda_nesting_and_function_count_are_bounded() {
    let mut nested = "x".to_string();
    for _ in 0..9 {
        nested = format!("fold(xs, 0, |a, x| {nested})");
    }
    assert_eq!(
        first_code(&entry(&format!("let x = 0; let r = {nested}; return xs;"))),
        "B001"
    );

    // every lambda is a function, and so is the helper that calls it
    let many: String = (0..200)
        .map(|index| format!("let r{index} = map(xs, |x| x);"))
        .collect();
    match compile(&entry(&format!("{many} return xs;")), &options()) {
        Err(CompileError::LimitExceeded { code, .. }) => assert_eq!(code, "B001"),
        other => panic!("expected a limit, got {other:?}"),
    }
}

#[test]
fn combinators_need_no_host_import_and_compile_deterministically() {
    let source = entry(
        "let n = len(xs);
         let a = map(xs, |x| [x, to_i64(n)]);
         let b = filter(a, |p| len(p) > 0);
         let c = fold(b, 0, |acc, p| acc + p[0]);
         let d = sort_by(xs, |l, r| l < r ? -1 : 1);
         return push(d, c);",
    );
    let first = compile(&source, &options()).expect("compiles");
    let second = compile(&source, &options()).expect("compiles");
    assert_eq!(first.wasm, second.wasm);
}
