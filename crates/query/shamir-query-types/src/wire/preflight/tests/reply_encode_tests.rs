//! Tests for the reply encoder: the numeric bytes and the error `Display`
//! contract.

use serde::Serialize;

use super::super::{check_numeric_root, encode_reply};
use crate::admin::NumDto;
use crate::batch::BatchResponse;
use crate::wire::codec::{wire_decode, wire_encode};
use crate::wire::db_message::DbResponse;
use shamir_collections::TMap;

#[test]
fn every_reply_sample_is_encoded_as_the_numeric_bytes() {
    let error = DbResponse::Error {
        fault: Box::new(crate::wire::WireFault::code(
            crate::wire::WireFaultCode::Internal,
        )),
    };
    let pong = DbResponse::Pong;
    let batch = DbResponse::Batch {
        response: BatchResponse::default()
            .with_id(0)
            .with_results(TMap::default())
            .with_execution_plan(Vec::new())
            .with_edge_provenance(TMap::default())
            .with_execution_time_us(0)
            .with_transaction(None)
            .with_interner_delta(TMap::default()),
    };

    for (name, value) in [("Error", &error), ("Pong", &pong), ("Batch", &batch)] {
        let bytes = encode_reply(value).expect("reply encode");
        assert_eq!(
            bytes,
            wire_encode(value).expect("wire encode"),
            "DbResponse::{name}"
        );
        assert_eq!(check_numeric_root(&bytes), Ok(()), "DbResponse::{name}");
    }
}

#[test]
fn numeric_on_num_dto_int_5_has_exact_bytes_and_round_trips() {
    // Hand-derived numeric bytes for `NumDto::Int(5)`: a one-entry payload
    // map (`{0: 5}`) — fixmap(1), identifier 0, positive fixint 5.
    let numeric_golden: &[u8] = &[0x81, 0x00, 0x05];
    let value = NumDto::Int(5);

    let numeric = encode_reply(&value).expect("numeric encode failed");
    assert_eq!(
        numeric, numeric_golden,
        "numeric bytes of NumDto::Int(5) differ from the hand-derived golden"
    );
    assert_eq!(
        wire_decode::<NumDto>(&numeric).expect("numeric round trip failed"),
        value,
        "numeric bytes did not decode back to NumDto::Int(5)"
    );
}

/// A type whose `Serialize` always fails, under every serializer.
struct AlwaysFails;

impl Serialize for AlwaysFails {
    fn serialize<S: serde::Serializer>(&self, _s: S) -> Result<S::Ok, S::Error> {
        Err(serde::ser::Error::custom::<&str>("nope"))
    }
}

#[test]
fn reply_encode_error_display_equals_inner_serde_error_text() {
    let error = encode_reply(&AlwaysFails).expect_err("AlwaysFails unexpectedly encoded");
    // Display is EXACTLY the inner serde error text.
    assert_eq!(error.to_string(), error.source.to_string());
    assert!(!error.to_string().is_empty());
}
