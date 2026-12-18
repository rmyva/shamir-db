//! TxExecute-rooted exact-byte oracle (variant id 5): nested batch frame,
//! legacy named refusal fixture, and malformed-body typed refusals.

use super::fixtures::*;
use crate::batch::{BatchOp, ForEachOp, SubBatchOp};
use crate::filter::FilterValue;
use crate::read::BindingSlot;
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};
use crate::wire::DbRequest;
use shamir_collections::TMap;

#[test]
fn tx_execute_full_body_matches_exact_numeric_bytes_and_refuses_named_bytes() {
    let value = tx_execute(nested_batch());

    // Sub-frame sanity: the ops really are Batch=66 and ForEach=67 with the
    // one-entry {id: payload} shape, and the shared inner batch really is
    // the 51-byte empty-queries frame (ids {0,2,7,8,10}; member 1 forbidden,
    // member 12 retired, member 13 inherited).
    assert_eq!(wire_encode(&inner_batch()).unwrap(), INNER_BATCH_NUMERIC);
    assert_eq!(INNER_BATCH_NUMERIC.len(), INNER_BATCH_NUMERIC_LEN);
    let subbatch_bytes = wire_encode(&BatchOp::Batch(SubBatchOp {
        batch: inner_batch(),
        bind: TMap::default(),
    }))
    .unwrap();
    assert_eq!(subbatch_bytes, BATCH_OP_BATCH_NUMERIC);
    assert_eq!(subbatch_bytes.len(), BATCH_OP_BATCH_NUMERIC_LEN);
    let foreach_bytes = wire_encode(&BatchOp::ForEach(ForEachOp {
        over: FilterValue::Int(7),
        bind_row: BindingSlot(0),
        batch: inner_batch(),
    }))
    .unwrap();
    assert_eq!(foreach_bytes, BATCH_OP_FOR_EACH_NUMERIC);
    assert_eq!(foreach_bytes.len(), BATCH_OP_FOR_EACH_NUMERIC_LEN);

    let subbatch_struct_bytes = wire_encode(&SubBatchOp {
        batch: inner_batch(),
        bind: TMap::default(),
    })
    .unwrap();
    assert_eq!(subbatch_struct_bytes, SUB_BATCH_OP_NUMERIC);
    assert_eq!(subbatch_struct_bytes.len(), SUB_BATCH_OP_NUMERIC_LEN);
    let foreach_struct_bytes = wire_encode(&ForEachOp {
        over: FilterValue::Int(7),
        bind_row: BindingSlot(0),
        batch: inner_batch(),
    })
    .unwrap();
    assert_eq!(foreach_struct_bytes, FOR_EACH_OP_NUMERIC);
    assert_eq!(foreach_struct_bytes.len(), FOR_EACH_OP_NUMERIC_LEN);

    // FULL numeric frame: 226 bytes: 13-byte root prefix + 213-byte outer
    // batch. The production encoder emits exactly this frame: the outer
    // (top-level) batch carries the §B member-13 scope table and retired
    // member 12 is never written, while the nested inner batches inherit
    // scopes and carry no member 13. The query map is {0: sub-batch entry,
    // 1: for-each entry}; those OpSlot keys are unsigned indices, not the
    // old local labels "b" and "f".
    let numeric = TX_EXECUTE_NESTED_NUMERIC.to_vec();
    assert_eq!(wire_encode(&value).unwrap(), numeric);
    assert_eq!(numeric.len(), TX_EXECUTE_NESTED_NUMERIC_LEN);
    assert_eq!(NESTED_LIMITS_NAMED.len(), NESTED_LIMITS_NAMED_LEN);

    // Numeric-only nested payload and local labels: the local typed
    // serializer's named output for a batch-bearing value embeds the
    // numeric-keyed manual `BatchRequest` grammar (retired member 12
    // REMOVED from the DTO), so `to_vec_named(..)` never produces a genuine
    // named-form oracle here. The refusal is asserted against the explicit
    // legacy named field-bearing fixture below: the strict numeric decoder
    // must reject its string identifiers (design §B: member 13 scopes in the
    // numeric expected; the legacy named fixture omits them deliberately —
    // it is a refusal stimulus, never a positive oracle).
    let named = tx_execute_nested_named();
    assert!(matches!(
        wire_decode::<DbRequest>(&named),
        Err(ref e) if typed_error_contract::matches(e, Expected::InvalidIdentifier)
    ));
    assert!(rmp_serde::from_slice::<DbRequest>(&named).is_err());

    // Malformed named-frame MAP CARDINALITY: flip the root header from
    // 0x85 (FIVE pairs) to 0x84 (FOUR pairs) — the byte stream still
    // carries all five pairs, so the decoder must refuse the frame whose
    // header cardinality disagrees with its body.
    let mut bad_cardinality = named.clone();
    bad_cardinality[0] = 0x84;
    assert!(
        wire_decode::<DbRequest>(&bad_cardinality).is_err(),
        "named-frame map cardinality mismatch must be refused"
    );

    // Roundtrip identifies the TxExecute variant and reconstructs the value.
    match wire_decode::<DbRequest>(&numeric) {
        Ok(DbRequest::TxExecute {
            query_version,
            db,
            tx_handle,
            batch,
        }) => {
            assert_eq!(query_version, 5);
            assert_eq!(db, "db0");
            assert_eq!(tx_handle, 9);
            assert_eq!(batch, nested_batch());
        }
        other => panic!("expected DbRequest::TxExecute, got {other:?}"),
    }
    // Negative control: the strict numeric decoder refuses the legacy named
    // field-bearing fixture with typed InvalidIdentifier (string keys).
    assert!(matches!(
        wire_decode::<DbRequest>(&named),
        Err(ref e) if typed_error_contract::matches(e, Expected::InvalidIdentifier)
    ));
    assert!(rmp_serde::from_slice::<DbRequest>(&numeric).is_err());
    assert!(!crate::wire::codec::is_wire_mode());
}

#[test]
fn tx_execute_rejects_malformed_bodies_with_typed_errors() {
    // TxExecute payload missing the required `batch` field (id 3) -> Decode.
    let missing_batch = [
        0x81, 0x05, 0x83, 0x00, 0x04, 0x01, 0xa3, b'd', b'b', b'0', 0x02, 0x09,
    ];
    assert!(matches!(
        wire_decode::<DbRequest>(&missing_batch),
        Err(e) if typed_error_contract::matches(&e, Expected::Decode)
    ));
    // Scalar root payload where the TxExecute struct map lives -> Decode.
    assert!(matches!(
        wire_decode::<DbRequest>(&[0x81, 0x05, 0x09]),
        Err(e) if typed_error_contract::matches(&e, Expected::Decode)
    ));
    // Positional payload array -> PositionalStruct.
    assert!(matches!(
        wire_decode::<DbRequest>(&[0x81, 0x05, 0x94, 0x04, 0xa3, b'd', b'b', b'0', 0x09, 0x80]),
        Err(StrictIdsError::PositionalStruct)
    ));
}
