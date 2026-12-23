use crate::api::{CompileLimits, Diagnostic, Stage};
use crate::sem::types::TypeData;
use crate::sem::TypedModule;

use super::helper::{check_with_stage, expect_clean, first_diagnostic};

#[test]
fn query_ref_field_arity_is_checked_before_site_validation() {
    let source = "@entry scalar probe() -> i64 { return query_ref_field(); }";
    let diagnostic = first_diagnostic(source);
    assert_eq!(diagnostic.code, "T004");
    assert_eq!(
        diagnostic.message,
        "builtin query_ref_field expects 4 arguments"
    );
    let start = diagnostic.primary.start_byte as usize;
    let end = diagnostic.primary.end_byte as usize;
    assert_eq!(source.get(start..end), Some("query_ref_field()"));
}

#[test]
fn n001_renders_code_line_column_and_message() {
    let source = "@entry scalar probe() -> i64 {\n  return missing; }";
    assert_eq!(
        first_diagnostic(source).to_string(),
        "N001:2:10: unresolved name missing"
    );
}

#[test]
fn n002_renders_code_line_column_and_message() {
    let source = "@entry scalar probe() -> i64 {\n  let x = 1;\n  let x = 2; return 1; }";
    assert_eq!(
        first_diagnostic(source).to_string(),
        "N002:3:3: duplicate local x"
    );
}

#[test]
fn t001_renders_code_line_column_and_message() {
    let source = "@entry scalar probe() -> i64 {\n  let a: i32 = \"x\"; return 1; }";
    assert_eq!(
        first_diagnostic(source).to_string(),
        "T001:2:16: expected i32, found string (initializer)"
    );
}

#[test]
fn t002_renders_code_line_column_and_message() {
    let source = "@entry scalar probe(p: i64) -> i64 {\n  let a: i32 = p; return 1; }";
    assert_eq!(
        first_diagnostic(source).to_string(),
        "T002:2:16: no implicit conversion from i64 to i32 (initializer) (i32 range -2147483648..=2147483647)"
    );
}

#[test]
fn t003_renders_code_line_column_and_message() {
    let source = "@entry scalar probe() -> i64 {\n  return true + true; return 1; }";
    assert_eq!(
        first_diagnostic(source).to_string(),
        "T003:2:10: operator + requires numeric operands"
    );
}

#[test]
fn t004_renders_code_line_column_and_message() {
    let source =
        "fn add(a: i64, b: i64) -> i64 { return a; }\n@entry scalar probe() -> i64 {\n  return add; }";
    assert_eq!(
        first_diagnostic(source).to_string(),
        "T004:3:10: function and builtin names are not values"
    );
}

#[test]
fn t005_renders_code_line_column_and_message() {
    let source = "@entry scalar probe() -> i64 {\n  return; return 1; }";
    assert_eq!(
        first_diagnostic(source).to_string(),
        "T005:2:3: bare return requires a -> null function"
    );
}

#[test]
fn t006_renders_code_line_column_and_message() {
    let source = "@entry scalar probe(p: i64) -> i64 {\n  p = 1; return 1; }";
    assert_eq!(
        first_diagnostic(source).to_string(),
        "T006:2:3: cannot assign to a parameter"
    );
}

#[test]
fn t007_renders_code_line_column_and_message() {
    let source = "@entry procedure p(x: i64) -> i64 { return x; }";
    assert_eq!(
        first_diagnostic(source).to_string(),
        "T007:1:1: procedure entries are not available in the MVP stage"
    );
}

#[test]
fn t008_renders_primary_and_related_lines() {
    let source =
        "fn f(n: i64) -> i64 { return f(n); }\n@entry scalar probe() -> i64 { return f(1); }";
    assert_eq!(
        first_diagnostic(source).to_string(),
        "T008:1:30: recursive call cycle detected\n  related 1:1: first function of the recursion cycle"
    );
}

#[test]
fn t009_renders_code_line_column_and_message() {
    let source = "@entry scalar probe(p: Validation) -> i64 { return 1; }";
    assert_eq!(
        first_diagnostic(source).to_string(),
        "T009:1:24: Validation is only permitted for validator results and internal helpers"
    );
}

#[test]
fn b001_renders_code_line_column_and_message() {
    let source = "@entry scalar probe() -> i64 { return 1; }";
    let limits = CompileLimits {
        compile_fuel: 0,
        ..CompileLimits::default()
    };
    assert_eq!(
        check_with_stage(source, &limits, Stage::Mvp)
            .err()
            .and_then(|diags| diags.first().map(|diag| diag.to_string())),
        Some("B001:1:1: compile fuel exceeded (limit 0)".to_string())
    );
}

#[test]
fn duplicate_function_names_report_the_second_declaration() {
    let source = "fn twice() -> i64 { return 1; }\nfn twice() -> i64 { return 2; }\n@entry scalar probe() -> i64 { return twice(); }";
    let diagnostic = first_diagnostic(source);
    assert_eq!(diagnostic.code, "N002");
    assert_eq!(diagnostic.primary.start.line, 2);
    assert_eq!(diagnostic.primary.start.column, 1);
}

#[test]
fn field_access_expression_is_typed_in_the_table() {
    let source =
        "@entry scalar probe() -> string { let r: { name: string } = { name: \"x\" }; return r.name; }";
    let module = expect_clean(source);
    let string_typed = module
        .expr_types
        .iter()
        .flatten()
        .filter(|ty| module.type_data(**ty) == Some(TypeData::String))
        .count();
    assert!(
        string_typed >= 2,
        "the string literal and the field-access expression must both be typed"
    );
}

fn procedure_result(source: &str) -> Result<TypedModule, Vec<Diagnostic>> {
    check_with_stage(source, &CompileLimits::default(), Stage::Procedures)
}

fn procedure_codes(source: &str) -> Vec<&'static str> {
    match procedure_result(source) {
        Ok(_) => Vec::new(),
        Err(diagnostics) => diagnostics.into_iter().map(|diag| diag.code).collect(),
    }
}

fn procedure_clean(source: &str) {
    if let Err(diagnostics) = procedure_result(source) {
        panic!("expected clean procedure, got {diagnostics:?}");
    }
}

#[test]
fn t012_renders_code_and_span_for_non_literal_table() {
    let source = "@entry procedure probe(table: string, key: i64) -> i64 {\n  let u: { id: i64 }? = db_get(table, key); return 0; }";
    let diagnostic = procedure_result(source)
        .expect_err("non-literal table rejects")
        .into_iter()
        .next()
        .expect("one diagnostic");
    assert_eq!(diagnostic.code, "T012");
    assert_eq!(
        diagnostic.message,
        "builtin db_get requires a literal table"
    );
    let start = diagnostic.primary.start_byte as usize;
    let end = diagnostic.primary.end_byte as usize;
    assert_eq!(source.get(start..end), Some("table"));
}

#[test]
fn direct_db_tables_must_be_literal_strings() {
    let cases = [
        (
            "@entry procedure p(table: string, key: i64) -> i64 { let u: { id: i64 }? = db_get(table, key); return 0; }",
            "builtin db_get requires a literal table",
        ),
        (
            "@entry procedure p(table: string) -> i64 { let r: { id: i64 } = db_insert(table, { id: 1 }); return r.id; }",
            "builtin db_insert requires a literal table",
        ),
        (
            "@entry procedure p(table: string) -> i64 { let rows: [{ id: i64 }] = db_query(table, null); return 0; }",
            "builtin db_query requires a literal table",
        ),
    ];
    for (source, message) in cases {
        let diagnostics = procedure_result(source).expect_err("non-literal table rejects");
        assert_eq!(
            diagnostics.iter().map(|diag| diag.code).collect::<Vec<_>>(),
            vec!["T012"],
            "source: {source}"
        );
        assert_eq!(diagnostics[0].message, message);
    }
}

#[test]
fn direct_db_refuses_constant_bindings_and_function_results() {
    let binding = "@entry procedure p(key: i64) -> i64 { const table = \"users\"; let u: { id: i64 }? = db_get(table, key); return 0; }";
    assert_eq!(procedure_codes(binding), vec!["T012"]);
    let call = "fn table_name() -> string { return \"users\"; }\n@entry procedure p(key: i64) -> i64 { let u: { id: i64 }? = db_get(table_name(), key); return 0; }";
    assert_eq!(procedure_codes(call), vec!["T012"]);
}

#[test]
fn direct_db_accepts_literal_and_parenthesized_tables() {
    for table in ["\"users\"", "(\"users\")", "((\"users\"))"] {
        let get = format!(
            "@entry procedure p(key: i64) -> i64 {{ let u: {{ id: i64 }}? = db_get({table}, key); return 0; }}"
        );
        procedure_clean(&get);
        let insert = format!(
            "@entry procedure p(key: i64) -> i64 {{ let r: {{ id: i64 }} = db_insert({table}, {{ id: key }}); return r.id; }}"
        );
        procedure_clean(&insert);
        let query = format!(
            "@entry procedure p() -> i64 {{ let rows: [{{ id: i64 }}] = db_query({table}, null); return 0; }}"
        );
        procedure_clean(&query);
    }
}
