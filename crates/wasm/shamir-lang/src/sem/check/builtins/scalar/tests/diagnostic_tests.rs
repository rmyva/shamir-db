//! Stable diagnostics of the qualified `folder::name` call form.

use crate::api::Diagnostic;
use crate::{compile, CompileError, CompileOptions, Stage};

fn first_diagnostic(source: &str) -> Diagnostic {
    let options = CompileOptions {
        stage: Stage::Procedures,
        ..CompileOptions::default()
    };
    match compile(source, &options) {
        Err(CompileError::Diagnostics(diagnostics)) => diagnostics
            .into_iter()
            .next()
            .unwrap_or_else(|| panic!("no diagnostic for: {source}")),
        other => panic!("expected diagnostics for {source}, got {other:?}"),
    }
}

/// The first diagnostic of `return <expression>;` in a `bool` scalar entry.
fn expression_diagnostic(expression: &str) -> (Diagnostic, String) {
    let source = format!("@entry scalar probe() -> bool {{ return {expression}; }}");
    (first_diagnostic(&source), source)
}

fn assert_diagnostic(expression: &str, code: &str, message: &str, at: &str) {
    let (diagnostic, source) = expression_diagnostic(expression);
    assert_eq!(diagnostic.code, code, "{expression}: {diagnostic}");
    assert!(
        diagnostic.message.contains(message),
        "{expression}: {diagnostic}"
    );
    let start = diagnostic.primary.start_byte as usize;
    let end = diagnostic.primary.end_byte as usize;
    assert_eq!(source.get(start..end), Some(at), "{expression}");
}

#[test]
fn unknown_folder_and_name_are_n001() {
    assert_diagnostic(
        "strinx::lower(\"a\") == \"a\"",
        "N001",
        "unknown builtin folder strinx",
        "strinx::lower",
    );
    assert_diagnostic(
        "strings::lowr(\"a\") == \"a\"",
        "N001",
        "unknown builtin strings::lowr",
        "strings::lowr",
    );
}

#[test]
fn a_known_name_that_is_not_enabled_is_n003() {
    assert_diagnostic(
        "math::pow(2.0, 2.0) == 4.0",
        "N003",
        "builtin math::pow is not enabled: its result depends on the platform math library",
        "math::pow",
    );
    assert_diagnostic(
        "strings::is_reg_match(\"a\", \"a\")",
        "N003",
        "regular expressions are not available",
        "strings::is_reg_match",
    );
    // `null` is a keyword and still names a folder
    assert_diagnostic(
        "null::is_null(1)",
        "N003",
        "builtin null::is_null is not enabled",
        "null::is_null",
    );
}

#[test]
fn a_wrong_argument_count_is_t004() {
    assert_diagnostic(
        "strings::lower() == \"a\"",
        "T004",
        "builtin strings::lower expects 1 arguments",
        "strings::lower()",
    );
    assert_diagnostic(
        "strings::contains(\"a\")",
        "T004",
        "builtin strings::contains expects 2 arguments",
        "strings::contains(\"a\")",
    );
}

#[test]
fn a_wrong_argument_type_is_reported_at_the_argument() {
    assert_diagnostic(
        "strings::contains(\"a\", 7)",
        "T001",
        "expected string, found i64",
        "7",
    );
    assert_diagnostic(
        "strings::contains(\"a\", null)",
        "T001",
        "expected string, found null",
        "null",
    );
}

#[test]
fn a_variadic_builtin_needs_its_fixed_arguments_and_one_type() {
    assert_diagnostic(
        "strings::concat() == \"a\"",
        "T004",
        "builtin strings::concat expects at least 1 arguments",
        "strings::concat()",
    );
    assert_diagnostic(
        "strings::concat(\"a\", \"b\", 7) == \"a\"",
        "T001",
        "expected string, found i64",
        "7",
    );
    assert_diagnostic(
        "strings::concat(\"a\", null) == \"a\"",
        "T001",
        "expected string, found null",
        "null",
    );
}

#[test]
fn a_numeric_builtin_takes_one_numeric_type_per_call() {
    assert_diagnostic(
        "math::min(\"a\", \"b\") == \"a\"",
        "T003",
        "builtin math::min takes i64 or f64 values",
        "\"a\"",
    );
    assert_diagnostic(
        "math::between(1i32, 0i32, 2i32)",
        "T003",
        "builtin math::between takes i64 or f64 values",
        "1i32",
    );
    for (source, code) in [
        (
            "@entry scalar probe(x: f64) -> f64 { return math::max(x, 1); }",
            "T001",
        ),
        (
            "@entry scalar probe(x: i64) -> i64 { return math::clamp(x, 0, 2.5); }",
            "T002",
        ),
        (
            "@entry scalar probe(x: f64) -> i64 { return math::abs(x); }",
            "T002",
        ),
        (
            "@entry scalar probe(x: i64) -> i64 { return math::floor(x); }",
            "T002",
        ),
    ] {
        let diagnostic = first_diagnostic(source);
        assert_eq!(diagnostic.code, code, "{source}: {diagnostic}");
    }
    let diagnostic =
        first_diagnostic("@entry scalar probe(x: f64) -> i64 { return math::round(x, 2); }");
    assert_eq!(diagnostic.code, "T004", "{diagnostic}");
}

#[test]
fn a_concatenation_is_not_a_literal_table_name() {
    let diagnostic = first_diagnostic(
        "@entry procedure probe() -> null {
           let row: { id: i64 }? = db_get(\"us\" + \"ers\", 1);
           return null;
         }",
    );
    assert_eq!(diagnostic.code, "T012", "{diagnostic}");
}

#[test]
fn an_argument_is_never_converted_implicitly() {
    let diagnostic = first_diagnostic(
        "@entry scalar probe(n: i32) -> string { return strings::repeat(\"a\", n); }",
    );
    assert_eq!(diagnostic.code, "T002", "{diagnostic}");
    assert!(
        diagnostic
            .message
            .contains("no implicit conversion from i32 to i64"),
        "{diagnostic}"
    );
}

#[test]
fn an_optional_argument_is_not_accepted() {
    let diagnostic =
        first_diagnostic("@entry scalar probe(s: string?) -> string { return strings::lower(s); }");
    assert_eq!(diagnostic.code, "T001", "{diagnostic}");
    assert!(diagnostic.message.contains("string?"), "{diagnostic}");
}

#[test]
fn a_qualified_name_is_not_a_value() {
    let diagnostic =
        first_diagnostic("@entry scalar probe() -> i64 { let f = strings::lower; return 1; }");
    assert_eq!(diagnostic.code, "T004", "{diagnostic}");
    assert_eq!(diagnostic.message, "builtin strings::lower must be called");
}

#[test]
fn funclib_functions_have_no_bare_alias() {
    let diagnostic = first_diagnostic("@entry scalar probe() -> string { return lower(\"A\"); }");
    assert_eq!(diagnostic.code, "N001", "{diagnostic}");
    assert_eq!(diagnostic.message, "unresolved name lower");
}

#[test]
fn a_builtin_result_is_not_a_literal_table_name() {
    let diagnostic = first_diagnostic(
        "@entry procedure probe() -> null {
           let row: { id: i64 }? = db_get(strings::lower(\"USERS\"), 1);
           return null;
         }",
    );
    assert_eq!(diagnostic.code, "T012", "{diagnostic}");
}
