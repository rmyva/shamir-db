//! Producer-role and raw-array hostile-peer tests for the reply codec.

use shamir_collections::new_map;
use shamir_query_builder::batch::Batch;
use shamir_query_types::admin::types::ChangesSinceResponse;
use shamir_query_types::batch::{BatchRequest, BatchResponse};
use shamir_query_types::read::{
    FieldTarget, OpSlot, QueryRecord, QueryResult, ReadQuery, Select, TypedReplyDto,
};
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::wire::preflight::encode_future_fault;
use shamir_query_types::wire::DbResponse;
use shamir_query_types::write::DVal;

use super::super::codec::validate_records_for_ops;
use crate::client::api::decode_db_response;
use crate::error::ClientError;

fn select_all_batch() -> BatchRequest {
    let mut batch = Batch::new();
    batch.query("q", ReadQuery::new("items"));
    batch.try_build().expect("test batch builds")
}

fn projection_batch() -> BatchRequest {
    let mut batch = Batch::new();
    batch.query(
        "q",
        ReadQuery::new("items").select(Select::fields([FieldTarget::RecordIdentity])),
    );
    batch.try_build().expect("test batch builds")
}

fn reply_body(records: Vec<QueryRecord>) -> Vec<u8> {
    let mut results = new_map();
    results.insert(OpSlot(0), QueryResult::default().with_records(records));
    wire_encode(&DbResponse::Batch {
        response: BatchResponse::default()
            .with_id(1)
            .with_results(results)
            .with_execution_plan(Vec::new())
            .with_edge_provenance(new_map())
            .with_execution_time_us(0)
            .with_transaction(None)
            .with_interner_delta(new_map()),
    })
    .expect("test reply encodes")
}

#[test]
fn read_ops_accept_scalar_tag_24_rows() {
    let body = reply_body(vec![QueryRecord::Result(DVal::Int(7), None)]);
    validate_records_for_ops(&body, &select_all_batch())
        .expect("SELECT * accepts a scalar tag-24 row");

    let body = reply_body(vec![QueryRecord::Result(DVal::String("x".into()), None)]);
    validate_records_for_ops(&body, &projection_batch())
        .expect("projection accepts a scalar tag-24 row");
}

#[test]
fn a_numeric_fault_unknown_to_this_client_is_readable_not_retryable_and_unknown() {
    let body = encode_future_fault(114).expect("encode future fault");
    let response = crate::client::api::codec::decode_reply_of_any_version(&body)
        .expect_err("unknown fault is surfaced as an error");
    assert!(response.is_outcome_unknown());
    assert!(!response.is_retryable());
    let ClientError::Db { code, message, .. } = response else {
        panic!("expected typed database error");
    };
    assert_eq!(code, "unknown_fault(114)");
    assert_eq!(message, "fault code 114 of a newer server");
}

fn reply_with_raw_records(records: &[u8]) -> Vec<u8> {
    let mut body = vec![
        0x81, 0x03, 0x81, 0x00, 0x84, 0x00, 0x01, 0x01, 0x81, 0x00, 0x81, 0x01,
    ];
    body.extend_from_slice(records);
    body.extend_from_slice(&[0x02, 0x90, 0x04, 0x05]);
    body
}

#[test]
fn non_array_records_are_a_protocol_refusal() {
    let body = reply_with_raw_records(&[0x05]);
    let error = validate_records_for_ops(&body, &select_all_batch())
        .expect_err("non-array records must be refused");
    assert!(matches!(&error, ClientError::Protocol(_)), "{error}");
}

#[test]
fn crafted_truncated_or_over_counted_record_arrays_fail_decode() {
    let cases: &[&[u8]] = &[
        &[0xdc],
        &[0xde, 0x00, 0x02, 0x05, 0xdc],
        &[0xdd, 0xff, 0xff, 0xff, 0xff],
    ];
    for records in cases {
        let body = reply_with_raw_records(records);
        assert!(
            decode_db_response(&body).is_err(),
            "crafted records {records:?} must be refused"
        );
    }
}

#[test]
fn replies_from_the_future_keep_their_code_and_skip_success_fields() {
    let vectors = include_str!(
        "../../../../../../../docs/guide-docs/client-server-protocol-spec/future-replies.txt"
    );
    for line in vectors.lines().filter(|line| !line.starts_with('#')) {
        let columns: Vec<&str> = line.split('\t').collect();
        let [name, hex, code] = columns[..] else {
            panic!("three columns: {line}");
        };
        let body: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex"))
            .collect();
        if let Some(kind) = code.strip_prefix("success:") {
            let response =
                decode_db_response(&body).unwrap_or_else(|error| panic!("{name}: {error}"));
            match (kind, response) {
                (
                    "tx_opened",
                    DbResponse::TxOpened {
                        tx_handle,
                        snapshot_version,
                        isolation,
                        idle_timeout_secs,
                        lifetime_secs,
                    },
                ) => {
                    assert_eq!((tx_handle, snapshot_version), (5, 9), "{name}");
                    assert_eq!(isolation, "snapshot", "{name}");
                    assert_eq!(idle_timeout_secs, Some(30), "{name}");
                    assert_eq!(lifetime_secs, Some(300), "{name}");
                }
                ("changes_since", DbResponse::Batch { response }) => {
                    let record = &response.results[&OpSlot(0)].records[0];
                    let QueryRecord::TypedReply(reply) = record else {
                        panic!("{name}: expected typed reply, got {record:?}");
                    };
                    let changes = ChangesSinceResponse {
                        changes_since: 7,
                        events: Vec::new(),
                        gap_at: None,
                        visible_through: Some(8),
                        lineage_id: Some("00112233445566778899aabbccddeeff".to_owned()),
                        history_epoch: Some(9),
                    };
                    assert!(
                        matches!(
                            reply.as_ref(),
                            TypedReplyDto::ChangesSinceResponse(actual) if actual == &changes
                        ),
                        "{name}: {reply:?}"
                    );
                }
                (unexpected, response) => {
                    panic!("{name}: unexpected {unexpected} reply: {response:?}")
                }
            }
            continue;
        }
        let error = crate::client::api::codec::decode_reply_of_any_version(&body)
            .and_then(crate::visibility::map_response)
            .expect_err(name);
        assert!(!error.is_retryable(), "{name}");
        assert!(
            matches!(&error, ClientError::Db { code: actual, .. } if actual == code),
            "{name}: {error:?}"
        );
    }
}
