use crate::read::{FieldId, OutputSlot, QueryRecord};
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode};
use crate::write::DVal;
use serde_bytes::ByteBuf;
use shamir_collections::TMap;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;

#[test]
fn query_record_direct_values_have_exact_numeric_only_refusals() {
    let mut map = TMap::default();
    map.insert("a".to_string(), QueryValue::Int(1));
    let cases: [(QueryRecord, &[u8]); 6] = [
        (QueryRecord::Direct(QueryValue::Int(7)), &[0x07]),
        (QueryRecord::Direct(QueryValue::Null), &[0xc0]),
        (
            QueryRecord::Direct(QueryValue::Str("x".into())),
            &[0xa1, b'x'],
        ),
        (
            QueryRecord::Direct(QueryValue::F64(2.0)),
            &[0xcb, 0x40, 0, 0, 0, 0, 0, 0, 0],
        ),
        (
            QueryRecord::Direct(QueryValue::List(vec![QueryValue::Null])),
            &[0x91, 0xc0],
        ),
        (
            QueryRecord::Direct(QueryValue::Map(map)),
            &[0x81, 0xa1, b'a', 0x01],
        ),
    ];
    for (value, golden) in cases {
        // Direct rows are local-only: both serializers refuse them, and the
        // legacy bare payload is refused by the numeric decoder.
        assert!(
            rmp_serde::to_vec_named(&value).is_err(),
            "Direct encoded through plain serde"
        );
        assert!(wire_encode(&value).is_err(), "Direct encoded on wire");
        let error = wire_decode::<QueryRecord>(golden)
            .expect_err("legacy direct payload was accepted by the wire codec");
        assert!(
            typed_error_contract::matches(&error, Expected::Decode),
            "{error:?}"
        );
    }
}

#[test]
fn query_record_bin_slots_distinguish_id_bytes_from_direct_bin() {
    let id_bytes = QueryRecord::IdBytes(ByteBuf::from(vec![1, 2]));
    let golden = [0xc4, 0x02, 0x01, 0x02];
    assert!(rmp_serde::to_vec_named(&id_bytes).is_err());
    assert!(wire_encode(&id_bytes).is_err(), "IdBytes encoded on wire");
    let error = wire_decode::<QueryRecord>(&golden)
        .expect_err("legacy binary fallback was accepted by the wire codec");
    assert!(
        typed_error_contract::matches(&error, Expected::Decode),
        "{error:?}"
    );

    let direct_bin = QueryRecord::Direct(QueryValue::Bin(vec![1, 2]));
    assert!(rmp_serde::to_vec_named(&direct_bin).is_err());
    assert!(
        wire_encode(&direct_bin).is_err(),
        "Direct BIN encoded on wire"
    );
}

#[test]
fn query_record_inserted_records_legacy_string_frames_are_refused() {
    // Named frame of an Inserted row without an id: `{"b": 7}`.
    let no_id_bytes = [0x81, 0xa1, b'b', 0x07];
    assert!(wire_decode::<QueryRecord>(&no_id_bytes).is_err());

    // Named frame of an Inserted row with a canonical base58 `_id`
    // (full 16-byte RecordId `0x00 * 16` renders as sixteen `1`s).
    let mut with_id_bytes = vec![0x82, 0xa3, b'_', b'i', b'd', 0xb0];
    with_id_bytes.extend_from_slice(&[b'1'; 16]);
    with_id_bytes.extend_from_slice(&[0xa1, b'b', 0x07]);
    assert_eq!(with_id_bytes.len(), 25);
    assert!(wire_decode::<QueryRecord>(&with_id_bytes).is_err());
}

#[test]
fn query_record_numeric_full_bin_map_roundtrips_with_and_without_id() {
    let mut fields = TMap::default();
    fields.insert(FieldId::new(1).unwrap(), DVal::Int(1));
    let value = DVal::Map(fields);
    let absent = QueryRecord::Full(value.clone(), None);
    let absent_golden = [
        0x81, 0x16, 0x81, 0x00, 0xc4, 0x05, 0x81, 0xc4, 0x01, 0x01, 0x01,
    ];
    assert_eq!(wire_encode(&absent).unwrap(), absent_golden);
    assert_eq!(wire_decode::<QueryRecord>(&absent_golden).unwrap(), absent);

    // A present-nil member is still a legal full row map: FieldId(1) -> Null.
    let mut nil_fields = TMap::default();
    nil_fields.insert(FieldId::new(1).unwrap(), DVal::Null);
    let nil_full = QueryRecord::Full(DVal::Map(nil_fields), None);
    let nil_full_golden = [
        0x81, 0x16, 0x81, 0x00, 0xc4, 0x05, 0x81, 0xc4, 0x01, 0x01, 0xc0,
    ];
    assert_eq!(wire_encode(&nil_full).unwrap(), nil_full_golden);
    assert_eq!(
        wire_decode::<QueryRecord>(&nil_full_golden).unwrap(),
        nil_full
    );

    let id = RecordId::try_from_bytes(&[0; 16]).unwrap();
    let present = QueryRecord::Full(value, Some(id));
    // Payload {0: BIN(row), 1: "111..."}: the canonical id member carries the
    // key byte 0x01 BEFORE the 16-byte base58 RecordId string.
    let mut present_golden = vec![
        0x81, 0x16, 0x82, 0x00, 0xc4, 0x05, 0x81, 0xc4, 0x01, 0x01, 0x01, 0x01, 0xb0,
    ];
    present_golden.extend_from_slice(&[b'1'; 16]);
    assert_eq!(present_golden.len(), 29);
    assert_eq!(wire_encode(&present).unwrap(), present_golden);
    assert_eq!(
        wire_decode::<QueryRecord>(&present_golden).unwrap(),
        present
    );
}

#[test]
fn query_record_numeric_projection_preserves_absent_slots_nil_and_nested_reflective_keys() {
    let absent = QueryRecord::Projection(TMap::default(), None);
    let absent_golden = [0x81, 0x17, 0x81, 0x00, 0x80];
    assert_eq!(wire_encode(&absent).unwrap(), absent_golden);
    assert_eq!(wire_decode::<QueryRecord>(&absent_golden).unwrap(), absent);

    let mut nil_projection = TMap::default();
    nil_projection.insert(OutputSlot(0), DVal::Null);
    let present_nil = QueryRecord::Projection(nil_projection, None);
    let nil_golden = [0x81, 0x17, 0x81, 0x00, 0x81, 0x00, 0xc0];
    assert_eq!(wire_encode(&present_nil).unwrap(), nil_golden);
    assert_eq!(
        wire_decode::<QueryRecord>(&nil_golden).unwrap(),
        present_nil
    );

    let id = RecordId::try_from_bytes(&[0; 16]).unwrap();
    let mut projected = TMap::default();
    projected.insert(OutputSlot(0), DVal::Int(7));
    let with_id = QueryRecord::Projection(projected, Some(id));
    let mut id_golden = vec![0x81, 0x17, 0x82, 0x00, 0x81, 0x00, 0x07, 0x01, 0xb0];
    id_golden.extend_from_slice(&[b'1'; 16]);
    assert_eq!(wire_encode(&with_id).unwrap(), id_golden);
    assert_eq!(wire_decode::<QueryRecord>(&id_golden).unwrap(), with_id);

    let mut nested = TMap::default();
    nested.insert(
        OutputSlot(0),
        DVal::Array(vec![DVal::ReflectiveKey {
            scope: 1,
            field: FieldId::new(1).unwrap(),
        }]),
    );
    let nested = QueryRecord::Projection(nested, None);
    let nested_golden = [
        0x81, 0x17, 0x81, 0x00, 0x81, 0x00, 0x91, 0xc7, 0x03, 0x02, 0x92, 0x01, 0x01,
    ];
    assert_eq!(wire_encode(&nested).unwrap(), nested_golden);
    assert_eq!(wire_decode::<QueryRecord>(&nested_golden).unwrap(), nested);
}

#[test]
fn query_record_numeric_result_roundtrips_scalar_and_nested_reflective_key() {
    let absent = QueryRecord::Result(DVal::Int(7), None);
    let absent_golden = [0x81, 0x18, 0x81, 0x00, 0x07];
    assert_eq!(wire_encode(&absent).unwrap(), absent_golden);
    assert_eq!(wire_decode::<QueryRecord>(&absent_golden).unwrap(), absent);

    // An unknown payload member id is skipped (success replies gain optional
    // members): payload map 2 entries ((0 -> 7), (2 -> 1)) decodes as the
    // canonical tag-24 row holding 7 with no record id.
    let skipped_unknown = [0x81, 0x18, 0x82, 0x00, 0x07, 0x02, 0x01];
    let decoded = wire_decode::<QueryRecord>(&skipped_unknown).unwrap();
    assert_eq!(decoded, QueryRecord::Result(DVal::Int(7), None));
    assert_eq!(wire_encode(&decoded).unwrap(), absent_golden);

    let id = RecordId::try_from_bytes(&[0; 16]).unwrap();
    let present = QueryRecord::Result(DVal::Int(7), Some(id));
    let mut present_golden = vec![0x81, 0x18, 0x82, 0x00, 0x07, 0x01, 0xb0];
    present_golden.extend_from_slice(&[b'1'; 16]);
    assert_eq!(wire_encode(&present).unwrap(), present_golden);
    assert_eq!(
        wire_decode::<QueryRecord>(&present_golden).unwrap(),
        present
    );

    let nested = QueryRecord::Result(
        DVal::Array(vec![DVal::ReflectiveKey {
            scope: 1,
            field: FieldId::new(1).unwrap(),
        }]),
        None,
    );
    let nested_golden = [
        0x81, 0x18, 0x81, 0x00, 0x91, 0xc7, 0x03, 0x02, 0x92, 0x01, 0x01,
    ];
    assert_eq!(wire_encode(&nested).unwrap(), nested_golden);
    assert_eq!(wire_decode::<QueryRecord>(&nested_golden).unwrap(), nested);
}

#[test]
fn query_record_numeric_envelopes_reject_invalid_shapes_and_members() {
    let cases: &[&[u8]] = &[
        &[0xc4, 0x01, 0x00],                         // raw outer BIN
        &[0x81, 0xa2, b'2', b'2', 0x80],             // named tag
        &[0x81, 0x16, 0x81, 0x00, 0x81, 0xc4, 1, 1], // full value is not BIN
        &[
            0x81, 0x16, 0x81, 0x01, 0xb0, b'1', b'1', b'1', b'1', b'1', b'1', b'1', b'1', b'1',
            b'1', b'1', b'1', b'1', b'1', b'1', b'1',
        ], // id member without a row value
        &[0x81, 0x16, 0x81, 0x00, 0xc4, 0x01, 0x01], // full DVal is not a map
        &[0x82, 0x16, 0x80, 0x16, 0x80],             // duplicate outer variant entries
        &[0x81, 0x18, 0x81, 0x00, 0x81, 0x00, 0x07], // tag 24 map payload
        &[0x81, 0x17, 0x81, 0x00, 0x07],             // scalar payload for tag 23
        &[0x81, 0x18, 0x81, 0x00, 0x81, 0x00, 0x07], // map payload for scalar tag 24
        &[0x81, 0x17, 0x81, 0x00, 0x82, 0x00, 1, 0x00, 2], // duplicate slot
        &[0x81, 0x17, 0x81, 0x00, 0x81, 0xa1, b'x', 1], // named slot
        &[0x81, 0x18, 0x81, 0x00, 0x07, 0x07],       // trailing byte
        &[0x81, 0x18, 0x82, 0x00, 0x07, 0x01, 0xc0], // nil ID
        &[0x81, 0x18, 0x83, 0x00, 0x07, 0x02, 0x01, 0x02, 0xc2], // duplicate unknown member
        &[0x81, 0x18, 0x82, 0x00, 0x07, 0x00, 0x08], // duplicate member
    ];
    // Tag 31 is assigned to no row variant (the TypedReply reply types and
    // the service receipts sit at 0..=21, 25..=27 and 22..=24 are the numeric
    // rows); the decoder must classify it as an invalid identifier.
    let unknown_tag = [0x81, 0x1f, 0x81, 0x00, 0xc0];
    let error = wire_decode::<QueryRecord>(&unknown_tag).expect_err("unknown row tag decoded");
    assert!(
        typed_error_contract::matches(&error, Expected::InvalidIdentifier),
        "{error:?}"
    );
    for bytes in cases {
        let error = wire_decode::<QueryRecord>(bytes).expect_err("invalid numeric row decoded");
        assert!(
            typed_error_contract::matches(&error, Expected::Decode),
            "{error:?} for {bytes:02x?}"
        );
    }
}
#[test]
fn query_record_rejects_non_finite_values_and_trailing_bytes() {
    let nan = [0xcb, 0x7f, 0xf8, 0, 0, 0, 0, 0, 0];
    let error = wire_decode::<QueryRecord>(&nan).expect_err("NaN decoded");
    assert!(
        typed_error_contract::matches(&error, Expected::Decode),
        "{error:?}"
    );
    let error = wire_decode::<QueryRecord>(&[0x07, 0x07]).expect_err("trailing bytes decoded");
    assert!(
        typed_error_contract::matches(&error, Expected::Decode),
        "{error:?}"
    );
}
