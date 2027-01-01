//! Refusals: the code and its meaning, and the numbers of the server as the
//! names the caller wrote.

use std::fs::read_to_string;

use shamir_query_types::admin::types::ChangesSinceResponse;
use shamir_query_types::read::{
    FieldId, IdPath, OpSlot, OutputSlot, QueryRecord, QueryResultValue, QueryResultValueKind,
    TypedReplyDto,
};
use shamir_query_types::subscription_wire::SubscriptionResultValue;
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
            let response = shamir_query_types::wire::preflight::decode_db_response(&unhex(hex))
                .unwrap_or_else(|error| panic!("{name}: {error}"));
            match (kind, response) {
                (
                    "tx_opened",
                    shamir_query_types::wire::DbResponse::TxOpened {
                        tx_handle,
                        snapshot_version,
                        isolation,
                        idle_timeout_secs,
                        lifetime_secs,
                        ..
                    },
                ) => {
                    assert_eq!((tx_handle, snapshot_version), (5, 9), "{name}");
                    assert_eq!(isolation, "snapshot", "{name}");
                    assert_eq!(idle_timeout_secs, Some(30), "{name}");
                    assert_eq!(lifetime_secs, Some(300), "{name}");
                }
                ("changes_since", shamir_query_types::wire::DbResponse::Batch { response }) => {
                    let QueryRecord::TypedReply(reply) = &response.results[&OpSlot(0)].records[0]
                    else {
                        panic!("{name}: expected typed changes-since reply");
                    };
                    let expected = ChangesSinceResponse::new(
                        7,
                        Vec::new(),
                        None,
                        Some(8),
                        Some("00112233445566778899aabbccddeeff".to_owned()),
                        Some(9),
                    );
                    assert!(
                        matches!(reply.as_ref(), TypedReplyDto::ChangesSinceResponse(actual) if actual == &expected),
                        "{name}: {reply:?}"
                    );
                }
                ("subscribe_grant", shamir_query_types::wire::DbResponse::Batch { response }) => {
                    let QueryResultValue::Grant(SubscriptionResultValue::Subscribe(grant)) =
                        response.results[&OpSlot(0)]
                            .value
                            .clone()
                            .expect("grant value")
                            .resolve(QueryResultValueKind::Grant)
                            .expect("typed grant")
                    else {
                        panic!("{name}: expected subscribe grant");
                    };
                    assert_eq!(grant.subscription_grant, true, "{name}");
                    assert_eq!(grant.sources_count, 1, "{name}");
                    assert_eq!(grant.sub, Some(7), "{name}");
                    assert_eq!(
                        grant.lineage_id.as_deref(),
                        Some("00112233445566778899aabbccddeeff"),
                        "{name}"
                    );
                    assert_eq!(grant.history_epoch, Some(9), "{name}");
                }
                (
                    "tx_committed",
                    shamir_query_types::wire::DbResponse::TxCommitted { transaction },
                ) => {
                    assert_eq!(
                        transaction.status,
                        shamir_query_types::batch::TransactionStatus::Aborted,
                        "{name}"
                    );
                    assert_eq!(transaction.abort_code, Some(65535), "{name}");
                    assert_eq!(
                        transaction.reason.as_ref().map(WireFault::number),
                        Some(65535),
                        "{name}"
                    );
                }
                (
                    "subscribe_grant_refused",
                    shamir_query_types::wire::DbResponse::Batch { response },
                ) => {
                    let QueryResultValue::Grant(SubscriptionResultValue::Subscribe(grant)) =
                        response.results[&OpSlot(0)]
                            .value
                            .clone()
                            .expect("grant value")
                            .resolve(QueryResultValueKind::Grant)
                            .expect("typed grant")
                    else {
                        panic!("{name}: expected refused subscribe grant");
                    };
                    assert_eq!(grant.subscription_grant, true, "{name}");
                    assert_eq!(grant.sub, None, "{name}");
                    assert_eq!(
                        grant.error.as_ref().map(WireFault::number),
                        Some(65535),
                        "{name}"
                    );
                    assert!(
                        grant.lineage_id.is_none() && grant.history_epoch.is_none(),
                        "{name}"
                    );
                }
                (unexpected, response) => {
                    panic!("{name}: unexpected {unexpected} reply: {response:?}")
                }
            }
            continue;
        }
        if let Some(kind) = code.strip_prefix("push:") {
            assert_eq!(kind, "reactive_error", "{name}");
            let push = shamir_query_types::subscription_wire::decode_push(&unhex(hex))
                .unwrap_or_else(|error| panic!("{name}: {error}"));
            assert_eq!(
                push.kind,
                shamir_query_types::subscription_wire::PushKind::Event,
                "{name}"
            );
            let data = shamir_query_types::subscription_wire::decode_subscription_data(
                push.data.as_deref().expect("Event push carries data"),
            )
            .unwrap_or_else(|error| panic!("{name}: {error}"));
            let shamir_query_types::subscription_wire::SubscriptionData::ReactiveError(error) =
                data
            else {
                panic!("{name}: expected reactive error");
            };
            assert_eq!(error.error.code, WireFaultCode::Internal, "{name}");
            assert_eq!(error.error.number(), 65535, "{name}");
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
    // {14: {0: 65535, 3: "x"}}, and {14: {0: 6, 10: [{3: "x", 0: 65535}]}}
    let ping = r#"{"op": "ping"}"#;
    let named_reply = named(ping, &unhex("810e8200cdffff03a178")).unwrap();
    assert_eq!(
        named_reply["fault"],
        object(r#"{"code": "unknown_fault(65535)"}"#),
    );
    assert_eq!(
        named_reply["message"],
        "Unknown server fault; the request outcome is not stated"
    );
    let retryable = named_reply["retryable"].as_bool().unwrap();
    assert!(!retryable);
    assert_eq!(named_reply["outcome"], "not_applied");
    let leaf = named(ping, &unhex("810e8200060a918100cdffff")).unwrap();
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
