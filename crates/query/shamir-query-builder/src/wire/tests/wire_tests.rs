//! Tests for the `wire` module — QueryValue + msgpack multi-format encoding.

use serde::ser::SerializeSeq;
use shamir_query_types::batch::BatchRequest;

use std::rc::Rc;

use crate::batch::Batch;
use crate::dict::{DictError, FieldResolver};
use crate::wire::{ToWire, WireError};
use crate::Query;

/// Deterministic test dictionary (FNV-1a spelling → stable nonzero id).
#[derive(Debug, Clone, Copy, Default)]
struct TestDict;

impl FieldResolver for TestDict {
    fn field(&self, name: &str) -> Result<shamir_query_types::read::FieldId, DictError> {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in name.bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        Ok(shamir_query_types::read::FieldId::new(hash).unwrap())
    }
}

fn scope() -> Rc<dyn FieldResolver> {
    Rc::new(TestDict)
}

struct FailingWireValue;

struct MalformedSequence;

impl serde::Serialize for MalformedSequence {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut sequence = serializer.serialize_seq(Some(2))?;
        sequence.serialize_element(&shamir_types::types::value::QueryValue::Null)?;
        sequence.end()
    }
}

impl serde::Serialize for FailingWireValue {
    fn serialize<S: serde::Serializer>(&self, _serializer: S) -> Result<S::Ok, S::Error> {
        Err(serde::ser::Error::custom(
            "intentional serialization failure",
        ))
    }
}

#[test]
fn rv_query_builder_6931dbde_to_query_value_encode_failure_stays_encode() {
    let error = FailingWireValue.to_query_value().unwrap_err();
    assert!(matches!(error, WireError::Encode(_)));
}

#[test]
fn rv_query_builder_6931dbde_malformed_msgpack_is_decode_error() {
    let error = MalformedSequence.to_query_value().unwrap_err();
    assert!(matches!(error, WireError::Decode(_)));
}

#[test]
fn rv_query_builder_6931dbde_to_msgpack_wraps_encode_failure() {
    let value = FailingWireValue;
    let error = value.to_msgpack().unwrap_err();
    assert!(matches!(error, WireError::Encode(_)));
}

#[test]
fn batch_wire_encode_matches_typed_request() {
    let mut batch = Batch::new();
    batch
        .try_query(
            "u",
            Query::from("users")
                .with_scope(scope())
                .where_eq("active", true),
        )
        .unwrap();

    // The ToWire msgpack path and the canonical numeric codec agree byte
    // for byte on the built request.
    let via_to_wire = batch.to_msgpack().unwrap();
    let via_codec = shamir_query_types::wire::codec::wire_encode(&batch.build()).unwrap();
    assert_eq!(via_to_wire, via_codec);
}

#[test]
fn batch_wire_shape_is_slot_keyed_and_id_lowered() {
    let mut batch = Batch::new();
    batch
        .try_query(
            "u",
            Query::from("users")
                .with_scope(scope())
                .where_eq("active", true),
        )
        .unwrap();

    let built = batch.build();
    let bytes = shamir_query_types::wire::codec::wire_encode(&built).unwrap();
    let back: shamir_query_types::batch::BatchRequest =
        shamir_query_types::wire::codec::wire_decode(&bytes).unwrap();

    // Queries travel slot-keyed: alias "u" is OpSlot(0) on the wire.
    assert!(
        back.queries
            .contains_key(&shamir_query_types::read::OpSlot(0)),
        "slot 0 entry must be present"
    );
    assert_eq!(
        back.queries[&shamir_query_types::read::OpSlot(0)],
        built.queries[&shamir_query_types::read::OpSlot(0)]
    );
    // The WHERE field is lowered to the numeric dictionary id, not the
    // textual spelling.
    let text = String::from_utf8_lossy(&bytes).to_string();
    assert!(
        !text.contains("active"),
        "textual field spellings must not leak onto the numeric wire"
    );
}

#[test]
fn batch_msgpack_roundtrips() {
    let mut batch = Batch::new();
    batch
        .try_query(
            "u",
            Query::from("users")
                .with_scope(scope())
                .where_eq("active", true),
        )
        .unwrap();

    let bytes = batch.to_msgpack().unwrap();
    let parsed: BatchRequest = shamir_query_types::wire::codec::wire_decode(&bytes).unwrap();

    assert_eq!(parsed, batch.build());
}

// ============================================================================
// Msgpack round-trip (critical correctness check)
// ============================================================================

#[test]
fn batch_to_msgpack_roundtrips() {
    let mut batch = Batch::new();
    batch
        .try_query(
            "u",
            Query::from("users")
                .with_scope(scope())
                .where_eq("active", true),
        )
        .unwrap();

    let bytes = batch.to_msgpack().unwrap();
    let decoded: BatchRequest = shamir_query_types::wire::codec::wire_decode(&bytes).unwrap();

    assert_eq!(decoded, batch.build());
}

#[test]
fn batch_to_msgpack_via_trait_roundtrips() {
    let mut batch = Batch::new();
    batch
        .try_query(
            "u",
            Query::from("users")
                .with_scope(scope())
                .where_eq("active", true),
        )
        .unwrap();

    let built = batch.build();
    let bytes = built.to_msgpack().unwrap();
    let decoded: BatchRequest = shamir_query_types::wire::codec::wire_decode(&bytes).unwrap();

    assert_eq!(decoded, built);
}

// ============================================================================
// Blanket impl works on bare ReadQuery
// ============================================================================

#[test]
fn read_query_to_query_value() {
    let rq = Query::from("tasks")
        .with_scope(scope())
        .where_eq("done", false)
        .build()
        .unwrap();
    // FK1: the named QueryValue projection is removed; the numeric wire
    // codec is the only surface. Assert the same `from` through it.
    let bytes = rq.to_msgpack().unwrap();
    let back: shamir_query_types::read::ReadQuery =
        shamir_query_types::wire::codec::wire_decode(&bytes).unwrap();
    assert_eq!(back.from.table, "tasks", "unexpected `from`: {back:?}");
    assert_eq!(back, rq);
}

#[test]
fn read_query_to_msgpack_roundtrips() {
    let rq = Query::from("tasks")
        .with_scope(scope())
        .where_eq("done", false)
        .build()
        .unwrap();
    let bytes = rq.to_msgpack().unwrap();
    let decoded: shamir_query_types::read::ReadQuery =
        shamir_query_types::wire::codec::wire_decode(&bytes).unwrap();

    assert_eq!(decoded, rq);
}

// ============================================================================
// Multi-op batch encoding
// ============================================================================

#[test]
fn multi_op_batch_msgpack_roundtrip() {
    let mut batch = Batch::new();
    batch
        .try_query(
            "u",
            Query::from("users")
                .with_scope(scope())
                .where_eq("active", true),
        )
        .unwrap();
    batch
        .try_query(
            "o",
            Query::from("orders")
                .with_scope(scope())
                .where_gt("total", 100),
        )
        .unwrap();

    let bytes = batch.to_msgpack().unwrap();
    let decoded: BatchRequest = shamir_query_types::wire::codec::wire_decode(&bytes).unwrap();

    assert_eq!(decoded, batch.build());
}
