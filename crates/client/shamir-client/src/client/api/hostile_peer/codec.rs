//! Producer-role and raw-array hostile-peer tests for the reply codec.

use shamir_collections::new_map;
use shamir_query_builder::batch::Batch;
use shamir_query_types::batch::{BatchRequest, BatchResponse};
use shamir_query_types::read::{FieldTarget, OpSlot, QueryRecord, QueryResult, ReadQuery, Select};
use shamir_query_types::wire::codec::wire_encode;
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
    results.insert(
        OpSlot(0),
        QueryResult {
            records,
            ..QueryResult::default()
        },
    );
    wire_encode(&DbResponse::Batch {
        response: BatchResponse {
            id: 1,
            results,
            execution_plan: Vec::new(),
            edge_provenance: new_map(),
            execution_time_us: 0,
            transaction: None,
            interner_delta: new_map(),
        },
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

/// The error replies of a newer server stay errors of a refused request.
#[test]
fn replies_from_the_future_keep_their_code() {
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
