use crate::api::{CompileLimits, Diagnostic, Stage};
use crate::sem::tests::helper::check_with_stage;
use crate::sem::TypedModule;

fn check(source: &str) -> Result<TypedModule, Vec<Diagnostic>> {
    check_with_stage(source, &CompileLimits::default(), Stage::Procedures)
}

fn clean(source: &str) {
    if let Err(diagnostics) = check(source) {
        panic!("expected clean semantic check: {diagnostics:?}");
    }
}

fn codes(source: &str) -> Vec<&'static str> {
    check(source)
        .expect_err("invalid source")
        .into_iter()
        .map(|diag| diag.code)
        .collect()
}

#[test]
fn nonliteral_batch_identifiers_report_t012() {
    let cases = [
        (
            "@entry procedure p(alias: string) -> i64 { let b = batch_id(batch(), alias); return 0; }",
            "builtin batch_id requires a literal alias",
        ),
        (
            "@entry procedure p(alias: string) -> i64 { let b = batch_read(batch(), alias, \"users\", null); return 0; }",
            "builtin batch_read requires a literal alias",
        ),
        (
            "@entry procedure p(table: string) -> i64 { let b = batch_read(batch(), \"r\", table, null); return 0; }",
            "builtin batch_read requires a literal table",
        ),
        (
            "@entry procedure p(table: string) -> i64 { let b = batch_read(batch(), \"r\", (table), null); return 0; }",
            "builtin batch_read requires a literal table",
        ),
        (
            "@entry procedure p(alias: string) -> i64 { let b = batch_insert(batch(), alias, \"users\", { id: 1 }); return 0; }",
            "builtin batch_insert requires a literal alias",
        ),
        (
            "@entry procedure p(table: string) -> i64 { let b = batch_insert(batch(), \"i\", table, { id: 1 }); return 0; }",
            "builtin batch_insert requires a literal table",
        ),
        (
            "@entry procedure p(alias: string) -> i64 { let b = batch_update(batch(), alias, \"users\", { id: 1 }, { name: \"x\" }); return 0; }",
            "builtin batch_update requires a literal alias",
        ),
        (
            "@entry procedure p(table: string) -> i64 { let b = batch_update(batch(), \"u\", table, { id: 1 }, { name: \"x\" }); return 0; }",
            "builtin batch_update requires a literal table",
        ),
        (
            "@entry procedure p(alias: string) -> i64 { let b = batch_delete(batch(), alias, \"users\", { id: 1 }); return 0; }",
            "builtin batch_delete requires a literal alias",
        ),
        (
            "@entry procedure p(table: string) -> i64 { let b = batch_delete(batch(), \"d\", table, { id: 1 }); return 0; }",
            "builtin batch_delete requires a literal table",
        ),
        (
            "@entry procedure p(alias: string) -> i64 { let response = db_execute(request(batch())); let rows: [{ id: i64 }]? = response_rows(response, alias); return 0; }",
            "builtin response_rows requires a literal alias",
        ),
        (
            "@entry procedure p(alias: string) -> i64 { let response = db_execute(request(batch())); let rows: [{ id: i64 }]? = response_inserted(response, alias); return 0; }",
            "builtin response_inserted requires a literal alias",
        ),
        (
            "@entry procedure p(alias: string) -> i64 { let response = db_execute(request(batch_update(batch(), \"u\", \"users\", { id: 1 }, { name: \"x\" }))); let count: i64? = response_affected(response, alias); return 0; }",
            "builtin response_affected requires a literal alias",
        ),
    ];
    for (source, message) in cases {
        let diagnostics = check(source).expect_err("non-literal identifier rejects");
        assert_eq!(
            diagnostics.iter().map(|diag| diag.code).collect::<Vec<_>>(),
            vec!["T012"],
            "source: {source}"
        );
        assert_eq!(diagnostics[0].message, message, "source: {source}");
    }
}

#[test]
fn batch_identifiers_reject_constant_bindings_and_function_results() {
    for source in [
        "@entry procedure p() -> i64 { const table = \"users\"; let b = batch_read(batch(), \"r\", table, null); return 0; }",
        "fn table_name() -> string { return \"users\"; }\n@entry procedure p() -> i64 { let b = batch_read(batch(), \"r\", table_name(), null); return 0; }",
        "@entry procedure p() -> i64 { const name = \"r\"; let b = batch_id(batch(), name); return 0; }",
    ] {
        assert_eq!(codes(source), vec!["T012"], "source: {source}");
    }
}

#[test]
fn batch_accepts_literal_and_parenthesized_identifiers() {
    let literal = r#"
@entry procedure p(key: i64) -> i64 {
  const b0 = batch_id(batch(), "r");
  const b1 = batch_read(b0, "a", "users", null);
  const b2 = batch_insert(b1, "i", "users", { id: key });
  const b3 = batch_update(b2, "u", "users", { id: key }, { name: "x" });
  const b4 = batch_delete(b3, "d", "users", { id: key });
  const response = db_execute(request(b4));
  const inserted: [{ id: i64 }]? = response_inserted(response, "i");
  const affected: i64? = response_affected(response, "u");
  return 0;
}
"#;
    clean(literal);
    let parenthesized = r#"
@entry procedure p(key: i64) -> i64 {
  const b0 = batch_id(batch(), ("r"));
  const b1 = batch_read(b0, ("a"), ("users"), null);
  const b2 = batch_insert(b1, ("i"), ("users"), { id: key });
  const b3 = batch_update(b2, ("u"), ("users"), { id: key }, { name: "x" });
  const b4 = batch_delete(b3, ("d"), ("users"), { id: key });
  const response = db_execute(request(b4));
  const inserted: [{ id: i64 }]? = response_inserted(response, ("i"));
  const affected: i64? = response_affected(response, ("u"));
  return 0;
}
"#;
    clean(parenthesized);
}

#[test]
fn reference_operations_accept_parenthesized_identifiers() {
    let source = r#"
@entry procedure p() -> i64 {
  const b0 = batch_read(batch(), ("src"), ("users"), { id: 1 });
  const value: { id: i64 } = { id: query_ref_field(b0, ("src"), 0, ("id")) };
  const b1 = batch_insert(b0, ("created"), ("users"), value);
  return 0;
}
"#;
    clean(source);

    let grouped_alias = "@entry procedure p(alias: string) -> i64 { const b0 = batch_read(batch(), \"src\", \"users\", { id: 1 }); const value: { id: i64 } = { id: query_ref_field(b0, ((alias)), 0, \"id\") }; return 0; }";
    assert_eq!(codes(grouped_alias), vec!["T012"]);
}
