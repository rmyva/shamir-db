//! A refusal, the request it answers and what the caller is told.

use shamir_query_types::wire::WireFaultCode as Code;

use crate::tests::replies::support::{named, plan_of};
use crate::{render, Ids, Outcome};

pub(super) const INSERT: &str = r#"{"insert_into": "users", "values": [{"name": "ann"}]}"#;
pub(super) const READ: &str = r#"{"from": "users"}"#;
pub(super) const CREATE: &str = r#"{"create_table": "notes", "repo": "main"}"#;
pub(super) const CANCEL: &str = r#"{"cancel_request": 7}"#;
pub(super) const SUBSCRIBE: &str = r#"{"subscribe": [{"table": "users", "events": "delete"}]}"#;

pub(super) fn body(entries: &[&str], options: &str) -> String {
    let entries: Vec<String> = entries
        .iter()
        .enumerate()
        .map(|(index, entry)| format!("\"q{index}\": {entry}"))
        .collect();
    format!(
        "{{\"id\": 1, {options} \"queries\": {{{}}}}}",
        entries.join(", ")
    )
}

/// Each operation commits on its own.
pub(super) fn batch(entries: &[&str]) -> String {
    let batch = body(entries, "");
    format!(r#"{{"op": "execute", "query_version": 5, "db": "app", "batch": {batch}}}"#)
}

pub(super) fn transactional(entries: &[&str]) -> String {
    let batch = body(entries, r#""transactional": true,"#);
    format!(r#"{{"op": "execute", "query_version": 5, "db": "app", "batch": {batch}}}"#)
}

/// In a transaction that is open: its commit is a request of its own.
pub(super) fn in_transaction(entries: &[&str]) -> String {
    let batch = body(entries, "");
    format!(
        r#"{{"op": "tx_execute", "query_version": 5, "db": "app", "tx_handle": 9, "batch": {batch}}}"#
    )
}

pub(super) fn nested(body: &str) -> String {
    format!("{{\"batch\": {body}}}")
}

/// The refusal `{14: {0: code}}`, or one that names the operation 0 as well.
pub(super) fn refusal(code: Code, names_operation: bool) -> Vec<u8> {
    if names_operation {
        vec![0x81, 14, 0x82, 0, code as u8, 4, 0x91, 0]
    } else {
        vec![0x81, 14, 0x81, 0, code as u8]
    }
}

#[track_caller]
pub(super) fn check(request: &str, code: Code, outcome: Outcome, retryable: bool) {
    let reply = refusal(code, false);
    let error = named(request, &reply).unwrap();
    let told = (error["outcome"].as_str(), error["retryable"].as_bool());
    let expected = (Some(outcome.as_str()), Some(retryable));
    assert_eq!(told, expected, "{code:?}\n{request}");
    // The caller has it without reading the text.
    let rendered = render(&plan_of(request), &reply, &Ids::new(), 0);
    assert_eq!(rendered.outcome, outcome);
}
