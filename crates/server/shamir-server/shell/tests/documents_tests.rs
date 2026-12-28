//! The command documents: strict keys, a mandatory delete filter, and a
//! destructive command that says what is lost before it asks. No server.

use std::ffi::OsString;
use std::io::Cursor;
use std::path::Path;

use super::BatchDoc;
use crate::shell::output::ShellError;
use crate::shell::terminal::secret::{HiddenLineSession, Terminal};

/// Terminal stub: any hidden read is the typed `SecretTerminal` refusal.
struct RefusingTerminal;

impl Terminal for RefusingTerminal {
    fn begin_hidden_read(&self) -> Result<Box<dyn HiddenLineSession + '_>, ShellError> {
        Err(ShellError::SecretTerminal)
    }
}

/// One scripted interactive session without any profile: nothing can dial.
fn scripted(lines: &str, root: &Path) -> (u8, String) {
    let mut input = Cursor::new(lines.as_bytes().to_vec());
    let mut stderr: Vec<u8> = Vec::new();
    let code = crate::shell::parser::run::run_scripted(
        [OsString::from("-q")],
        &mut input,
        &mut stderr,
        &RefusingTerminal,
        Some(root),
    );
    let stderr = String::from_utf8(stderr).expect("scripted stderr is UTF-8");
    (code, stderr)
}

fn refused(text: &str) -> String {
    serde_json::from_str::<BatchDoc>(text)
        .expect_err("the document must be refused")
        .to_string()
}

#[test]
fn a_count_accepts_a_segment_list_like_the_other_aggregates() {
    // The string `price.net` is two segments; the one-element list keeps the
    // dot inside the name. Both, and the explicit two-segment list, parse.
    for spec in [r#""price.net""#, r#"["price", "net"]"#, r#"["price.net"]"#] {
        let document: BatchDoc = serde_json::from_str(&format!(
            r#"{{
                "ops": [
                    {{"query": {{"table": "orders", "select": [{{"count": {spec}}}]}}}}
                ]
            }}"#
        ))
        .expect("a segmented count must be accepted");
        assert!(!document.writes(), "{spec}");
    }
    // The string `*` is count-all; the list form keeps the star as a field
    // name (the raw string is checked before the path is normalized).
    for spec in [r#""*""#, r#"["*"]"#] {
        serde_json::from_str::<BatchDoc>(&format!(
            r#"{{
                "ops": [
                    {{"query": {{"table": "orders", "select": [{{"count": {spec}}}]}}}}
                ]
            }}"#
        ))
        .unwrap_or_else(|error| panic!("{spec}: {error}"));
    }
}

#[test]
fn an_explicit_null_aggregate_argument_is_refused_not_dropped() {
    // A second aggregate key holding null must not turn the document into a
    // plain sum: the aggregate form is refused outright.
    refused(
        r#"{
            "ops": [
                {
                    "query": {
                        "table": "orders",
                        "select": [{"sum": "price", "max": null}]
                    }
                }
            ]
        }"#,
    );
    refused(
        r#"{
            "ops": [
                {
                    "query": {
                        "table": "orders",
                        "select": [{"sum": null}]
                    }
                }
            ]
        }"#,
    );
}

#[test]
fn a_misspelt_key_is_refused_and_named() {
    let error = refused(
        r#"{
            "ops": [
                {
                    "update": {
                        "table": "orders",
                        "wher": {"eq": ["id", 1]},
                        "set": {"state": "gone"}
                    }
                }
            ]
        }"#,
    );
    assert!(error.contains("wher"), "{error}");
}

#[test]
fn a_delete_needs_a_filter_and_a_filter_has_one_operator() {
    let missing = refused(
        r#"{
            "ops": [
                {"delete": {"table": "orders"}}
            ]
        }"#,
    );
    assert!(missing.contains("where"), "{missing}");
    refused(
        r#"{
            "ops": [
                {
                    "delete": {
                        "table": "orders",
                        "where": {"eq": ["id", 1], "ne": ["id", 2]}
                    }
                }
            ]
        }"#,
    );
    refused(
        r#"{
            "ops": [
                {
                    "query": {
                        "table": "orders",
                        "where": {"eq": ["id", {"nested": true}]}
                    }
                }
            ]
        }"#,
    );
}

#[test]
fn the_loss_names_the_table_and_the_filter() {
    let document: BatchDoc = serde_json::from_str(
        r#"{
            "ops": [
                {"query": {"table": "orders"}},
                {
                    "delete": {
                        "table": "orders",
                        "where": {"eq": ["state", "void"]}
                    }
                }
            ]
        }"#,
    )
    .expect("document");
    let loss = document.loss("shop").expect("a delete loses records");
    assert!(loss.contains("shop/main/orders"), "{loss}");
    assert!(loss.contains("void"), "{loss}");
    assert!(document.writes());
}

#[test]
fn a_delete_says_what_is_lost_before_it_asks() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("delete.json");
    std::fs::write(
        &file,
        r#"{
            "table": "orders",
            "where": {"eq": ["state", "void"]}
        }"#,
    )
    .expect("write document");
    let line = format!("data delete shop --file {}\nno\nexit\n", file.display());

    let (code, stderr) = scripted(&line, dir.path());

    let loss = stderr
        .find("this destroys every record of shop/main/orders where")
        .unwrap_or_else(|| panic!("no loss statement: {stderr}"));
    let asked = stderr.find("type yes to confirm").expect("a confirmation");
    assert!(loss < asked, "{stderr}");
    assert_eq!(code, ShellError::ConfirmationRequired.exit(), "{stderr}");
}

#[test]
fn a_bad_document_is_reported_before_any_session() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("query.json");
    std::fs::write(
        &file,
        r#"{
            "table": "orders",
            "limt": 1
        }"#,
    )
    .expect("write document");
    let line = format!(
        "data query shop --file {}\ndata query shop\ntx commit --yes\nexit\n",
        file.display()
    );

    let (_, stderr) = scripted(&line, dir.path());

    assert!(stderr.contains("invalid_document"), "{stderr}");
    assert!(stderr.contains("limt"), "{stderr}");
    assert!(stderr.contains("document_required"), "{stderr}");
}

#[test]
fn an_integer_beyond_64_bits_is_refused_not_rounded() {
    let text = |literal: &str| format!(r#"{{"n": [{literal}], "s": "\" 99999999999999999999"}}"#);
    for literal in ["18446744073709551616", "-9223372036854775809"] {
        let refusal = super::super::parse::<serde_json::Value>(text(literal).as_bytes())
            .expect_err("the literal must be refused");
        assert!(refusal
            .detail
            .is_some_and(|detail| detail.contains(literal)));
    }
    for literal in [
        "18446744073709551615",
        "-9223372036854775808",
        "1e30",
        "1.5",
    ] {
        assert!(super::super::parse::<serde_json::Value>(text(literal).as_bytes()).is_ok());
    }
}
