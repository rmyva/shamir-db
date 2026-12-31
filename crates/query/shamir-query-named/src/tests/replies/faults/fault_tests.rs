//! Refusals: the code and its meaning, and the numbers of the server as the
//! names the caller wrote.

use std::fs::read_to_string;

use shamir_query_types::read::{FieldId, IdPath, OpSlot, OutputSlot};
use shamir_query_types::wire::{DbResponse, WireFault, WireFaultCode};

use crate::tests::cases::{request_of, MAIN_NAMES, SECOND_NAMES};
use crate::tests::replies::support::{encoded, named, object, unhex};

/// Two operations; the scope table has `main` at slot 0 and `second` at 1.
const QUERIES: &str = r#"{
    "people": {"insert_into": "users", "values": [{"name": "ann"}]},
    "inner": {
        "batch": {
            "id": 2,
            "return_all": true,
            "queries": {
                "far": {"insert_into": ["second", "users"], "values": [{"age": 1}]},
                "sums": {
                    "from": "users",
                    "select": {
                        "items": [
                            {"type": "count_all"},
                            {"type": "field", "path": ["name"], "alias": "who"}
                        ]
                    }
                }
            }
        }
    }
}"#;

fn error(fault: WireFault) -> Vec<u8> {
    encoded(&DbResponse::Error {
        fault: Box::new(fault),
    })
}

fn path(ids: &[FieldId]) -> Option<IdPath> {
    Some(IdPath::new(ids.to_vec()).unwrap())
}

#[track_caller]
fn refused(reply: &[u8], expected: &str) {
    let named = named(&request_of(QUERIES), reply).unwrap();
    assert_eq!(named, object(expected), "{named:#}");
}

#[test]
fn a_field_and_its_repository() {
    refused(
        &error(WireFault {
            repo: Some(1),
            path: path(&[SECOND_NAMES.field("address"), SECOND_NAMES.field("city")]),
            row_index: Some(4),
            ..WireFault::code(WireFaultCode::MissingRequired)
        }),
        r#"{
            "kind": "error",
            "code": "missing_required",
            "message": "Required field missing",
            "outcome": "unknown",
            "retryable": false,
            "details": [
                {"code": "missing_required", "repo": "second", "path": ["address", "city"]}
            ],
            "fault": {
                "code": "missing_required",
                "repo": "second",
                "path": ["address", "city"],
                "row_index": 4
            }
        }"#,
    );
}

#[test]
fn every_refused_field_of_a_row() {
    let leaf = |code, name| WireFault {
        repo: Some(0),
        path: path(&[MAIN_NAMES.field(name)]),
        ..WireFault::code(code)
    };
    refused(
        &error(WireFault::nested(
            WireFaultCode::Validation,
            vec![
                leaf(WireFaultCode::TypeMismatch, "age"),
                leaf(WireFaultCode::TooLong, "name"),
                WireFault::code(WireFaultCode::NotInEnum),
            ],
        )),
        r#"{
            "kind": "error",
            "code": "validation",
            "message": "Validation failed",
            "outcome": "unknown",
            "retryable": false,
            "details": [
                {"code": "type_mismatch", "repo": "main", "path": ["age"]},
                {"code": "too_long", "repo": "main", "path": ["name"]},
                {"code": "not_in_enum"}
            ],
            "fault": {
                "code": "validation",
                "faults": [
                    {"code": "type_mismatch", "repo": "main", "path": ["age"]},
                    {"code": "too_long", "repo": "main", "path": ["name"]},
                    {"code": "not_in_enum"}
                ]
            }
        }"#,
    );
}

#[test]
fn an_operation_and_its_column() {
    refused(
        &error(WireFault {
            op_trace: Some(vec![OpSlot(1), OpSlot(1)]),
            column: Some(OutputSlot(1)),
            ..WireFault::code(WireFaultCode::AmbiguousOutput)
        }),
        r#"{
            "kind": "error",
            "code": "ambiguous_output",
            "message": "Ambiguous output",
            "outcome": "unknown",
            "retryable": false,
            "fault": {
                "code": "ambiguous_output",
                "op_trace": ["inner", "sums"],
                "column": "who"
            }
        }"#,
    );
}

#[test]
fn a_limit_stands_in_the_message() {
    refused(
        &error(WireFault {
            numeric_limit: Some(128),
            ..WireFault::code(WireFaultCode::NestingTooDeep)
        }),
        r#"{
            "kind": "error",
            "code": "nesting_too_deep",
            "message": "The request is nested past a server limit; simplify it (limit 128)",
            "outcome": "unknown",
            "retryable": false,
            "fault": {"code": "nesting_too_deep", "numeric_limit": 128}
        }"#,
    );
}

#[test]
fn the_rest_of_the_members() {
    refused(
        &error(WireFault {
            iteration_index: Some(3),
            grammar_member: Some(9),
            ..WireFault::code(WireFaultCode::InvalidRequest)
        }),
        r#"{
            "kind": "error",
            "code": "invalid_request",
            "message": "Invalid request",
            "outcome": "unknown",
            "retryable": false,
            "fault": {"code": "invalid_request", "iteration_index": 3, "grammar_member": 9}
        }"#,
    );
}

/// A refusal is told even if nothing in it can be named. The names of a path
/// that are known stand in their places.
#[test]
fn numbers_without_a_name_keep_theirs() {
    // {14: {0: 13, 2: 7, 3: [2], 4: [1, 9], 6: 5}}
    refused(
        &unhex("810e85000d0207039102049201090605"),
        r#"{
            "kind": "error",
            "code": "ambiguous_output",
            "message": "Ambiguous output",
            "outcome": "unknown",
            "retryable": false,
            "details": [{"code": "ambiguous_output", "repo_slot": 7, "path_ids": [2]}],
            "fault": {
                "code": "ambiguous_output",
                "repo_slot": 7,
                "path_ids": [2],
                "op_slots": [1, 9],
                "column_slot": 5
            }
        }"#,
    );
    // {14: {0: 1, 2: 0, 3: [2, 77]}}: 77 is in no dictionary.
    refused(
        &unhex("810e83000102000392024d"),
        r#"{
            "kind": "error",
            "code": "unknown_field_id",
            "message": "Unknown field id",
            "outcome": "unknown",
            "retryable": false,
            "details": [{"code": "unknown_field_id", "repo": "main", "path": ["name", null], "path_ids": [2, 77]}],
            "fault": {"code": "unknown_field_id", "repo": "main", "path": ["name", null], "path_ids": [2, 77]}
        }"#,
    );
}

/// A code of a newer server: only its number is known, and a leaf like that
/// says nothing among the others.
#[test]
fn codes_and_members_of_a_newer_server() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../../docs/guide-docs/client-server-protocol-spec/future-replies.txt"
    );
    let rows = read_to_string(path).unwrap();
    let rows = rows
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#'));
    let mut checked = 0;
    for row in rows {
        let [name, hex, code] = row.split('\t').collect::<Vec<_>>()[..] else {
            panic!("another shape: {row}");
        };
        if let Some(kind) = code.strip_prefix("success:") {
            let request = match kind {
                "tx_opened" => r#"{"op":"tx_begin","query_version":5,"db":"app","repo":"main"}"#,
                "changes_since" => {
                    r#"{"op":"execute","query_version":5,"db":"app","batch":{"id":1,"return_all":true,"queries":{"a":{"changes_since":7,"repo":"main"}}}}"#
                }
                unexpected => panic!("{name}: unexpected success kind {unexpected}"),
            };
            let decoded =
                named(request, &unhex(hex)).unwrap_or_else(|error| panic!("{name}: {error}"));
            match kind {
                "tx_opened" => {
                    assert_eq!(decoded["kind"], "tx_opened", "{name}");
                    assert_eq!(decoded["tx_handle"], 5, "{name}");
                    assert_eq!(decoded["snapshot_version"], 9, "{name}");
                    assert_eq!(decoded["isolation"], "snapshot", "{name}");
                    assert_eq!(decoded["idle_timeout_secs"], 30, "{name}");
                    assert_eq!(decoded["lifetime_secs"], 300, "{name}");
                    assert!(decoded.get("future").is_none(), "{name}: {decoded:#}");
                }
                "changes_since" => {
                    let changes = &decoded["response"]["results"]["a"]["records"][0];
                    assert_eq!(changes["typedReply"], 4, "{name}");
                    assert_eq!(changes["changes_since"], 7, "{name}");
                    assert_eq!(changes["events"], object("[]"), "{name}");
                    assert_eq!(changes["gap_at"], serde_json::Value::Null, "{name}");
                    assert_eq!(changes["visible_through"], 8, "{name}");
                    assert_eq!(
                        changes["lineage_id"], "00112233445566778899aabbccddeeff",
                        "{name}"
                    );
                    assert_eq!(changes["history_epoch"], 9, "{name}");
                    assert!(changes.get("future").is_none(), "{name}: {changes:#}");
                }
                _ => unreachable!(),
            }
            continue;
        }
        let named = named(r#"{"op": "ping"}"#, &unhex(hex)).unwrap();
        assert_eq!(named["kind"], "error", "{name}: {named:#}");
        assert_eq!(named["code"], code, "{name}: {named:#}");
        assert_eq!(named["fault"]["code"], code, "{name}: {named:#}");
        checked += 1;
    }
    assert!(checked >= 3, "{checked} rows");
}

/// Of an unknown code no member is read: it may have another type.
#[test]
fn members_of_an_unknown_code() {
    // {14: {0: 114, 3: "x"}}, and {14: {0: 6, 10: [{3: "x", 0: 114}]}}
    let ping = r#"{"op": "ping"}"#;
    let error = named(ping, &unhex("810e82007203a178")).unwrap();
    assert_eq!(error["fault"], object(r#"{"code": "unknown_fault(114)"}"#));
    assert_eq!(
        error["message"],
        "Unknown server fault; request outcome is unknown"
    );
    assert_eq!(error["retryable"], false);
    assert_eq!(error["outcome"], "unknown");
    let leaf = named(ping, &unhex("810e8200060a918203a1780072")).unwrap();
    assert_eq!(leaf["fault"], object(r#"{"code": "validation"}"#));
}

#[test]
fn every_code_has_the_words_of_the_typescript_client() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../client/shamir-client-ts/src/core/support/errors.ts"
    );
    let table = read_to_string(path).unwrap();
    let start = table.find("FAULT_CODE_TEXT").unwrap();
    let end = start + table[start..].find("\n}").unwrap();
    let table = &table[start..end];
    let mut checked = 0;
    for code in WireFaultCode::all() {
        // {14: {0: code}}, by hand: the codec writes some only with a trace.
        let reply = [0x81, 14, 0x81, 0, code as u8];
        let named = named(r#"{"op": "ping"}"#, &reply).unwrap();
        assert_eq!(named["code"], code.label());
        let words = named["message"].as_str().unwrap();
        assert!(
            !words.starts_with("Unknown server fault"),
            "{}",
            code.label()
        );
        let line = format!("{}: '{words}'", code.label());
        assert!(table.contains(&line), "{line:?} is not in errors.ts");
        checked += 1;
    }
    assert_eq!(checked, WireFaultCode::all().count());
}
