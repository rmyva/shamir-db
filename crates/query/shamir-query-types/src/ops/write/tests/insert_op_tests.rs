//! Strict numeric-wire tests for the byte-backed `InsertOp` representation.

use serde_bytes::ByteBuf;
use shamir_types::mpack;

use crate::filter::FilterValue;
use crate::read::{BindingSlot, FieldId, FieldTarget, IdPath};
use crate::wire::codec::{wire_decode, wire_encode};
use crate::wire::nesting_limit_in;
use crate::write::{ConflictAction, DVal, InsertConflict, InsertOp, InsertSelect};
use crate::TableRef;

fn table_ref() -> TableRef {
    TableRef::new("users")
}

#[test]
fn insert_select_fields_roundtrip_as_numeric_field_targets_and_refuse_legacy_map() {
    // Design row 5: RETURNING projections carry ONE-SEGMENT source paths or
    // supported record identity — never dotted traversal or output aliases.
    let projection = InsertSelect {
        fields: Some(vec![FieldTarget::Source(
            IdPath::new(vec![FieldId::new(17).unwrap()]).unwrap(),
        )]),
    };
    // InsertSelect.fields is member 0; each Source target is its numeric
    // FieldId path [17], with no named path segments.
    let golden = [0x81, 0x00, 0x91, 0x91, 0x11];
    assert_eq!(wire_encode(&projection).unwrap(), golden);
    assert_eq!(wire_decode::<InsertSelect>(&golden).unwrap(), projection);
    assert_eq!(
        wire_encode(&wire_decode::<InsertSelect>(&golden).unwrap()).unwrap(),
        golden
    );

    // A dotted traversal path [17, 300] is refused on decode. 8 bytes.
    let multi_segment = [0x81, 0x00, 0x91, 0x92, 0x11, 0xcd, 0x01, 0x2c];
    assert!(wire_decode::<InsertSelect>(&multi_segment).is_err());

    // An output-alias target {0:0} is refused on decode. 6 bytes.
    let output_alias = [0x81, 0x00, 0x91, 0x81, 0x00, 0x00];
    assert!(wire_decode::<InsertSelect>(&output_alias).is_err());

    let named = rmp_serde::to_vec_named(&mpack!({
        "fields": ["address.city"]
    }))
    .unwrap();
    assert!(wire_decode::<InsertSelect>(&named).is_err());
    assert_eq!(rmp_serde::to_vec_named(&projection).unwrap(), golden);
}

#[test]
fn insert_op_numeric_wire_roundtrips_storage_record_bin() {
    // A single id-keyed storage map: field id 1 -> integer 7. The map key
    // is a MessagePack BIN byte string containing field id 1.
    let raw_record = vec![0x81, 0xc4, 0x01, 0x01, 0x07];
    assert_eq!(raw_record.len(), 5);
    let op = InsertOp {
        insert_into: table_ref(),
        records_idmsgpack: vec![ByteBuf::from(raw_record.clone())],
        select: None,
        on_conflict: None,
    };

    let bytes = wire_encode(&op).unwrap();
    assert_eq!(
        bytes,
        [
            0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0x91, 0xc4, 0x05, 0x81, 0xc4,
            0x01, 0x01, 0x07
        ]
    );
    let back: InsertOp = wire_decode(&bytes).unwrap();
    assert_eq!(op, back);
    assert_eq!(wire_encode(&back).unwrap(), bytes);
    assert_eq!(back.records_idmsgpack[0].as_ref(), raw_record.as_slice());
}

/// Decodes an `InsertOp` whose one record is `arrays` arrays around `leaf`;
/// a refusal yields the nesting bound it names.
fn decode_nested_record(arrays: usize, leaf: &[u8]) -> Result<(), Option<u64>> {
    let mut record = vec![0x91; arrays];
    record.extend_from_slice(leaf);
    let mut bytes = vec![
        0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0x91, 0xc5,
    ];
    bytes.extend_from_slice(&u16::try_from(record.len()).unwrap().to_be_bytes());
    bytes.extend_from_slice(&record);
    wire_decode::<InsertOp>(&bytes)
        .map(|_| ())
        .map_err(|error| nesting_limit_in(&error.to_string()))
}

#[test]
fn literal_record_containers_are_bounded_at_256() {
    for arrays in [255, 256] {
        assert_eq!(decode_nested_record(arrays, &[0x07]), Ok(()), "{arrays}");
    }
    assert_eq!(decode_nested_record(257, &[0x07]), Err(Some(256)));
}

#[test]
fn template_record_nesting_is_bounded_at_64() {
    // The EXT +1 operand forces the strict template walk.
    let operand = wire_encode(&DVal::Executable(FilterValue::Param {
        slot: BindingSlot(0),
    }))
    .unwrap();
    for arrays in [63, 64] {
        assert_eq!(decode_nested_record(arrays, &operand), Ok(()), "{arrays}");
    }
    assert_eq!(decode_nested_record(65, &operand), Err(Some(64)));
    // Past both bounds the physical one is named.
    assert_eq!(decode_nested_record(257, &operand), Err(Some(256)));
}

#[test]
fn insert_op_records_member_requires_bin_not_array_of_bytes() {
    // Member 2 is a nested array of BIN byte strings, not a BIN row.
    let bytes = [0x83, 0x00, 0xa1, b't', 0x02, 0x91, 0x91, 0xc4, 0x01, 0x07];
    assert!(wire_decode::<InsertOp>(&bytes).is_err());
}

#[test]
fn insert_op_encode_refuses_invalid_records() {
    let invalid_records: [&[u8]; 2] = [
        &[0x81, 0xc4, 0x01, 0x00, 0x07], // zero field id
        &[0xc7, 0x01, 0x00, 0x00],       // EXT marker
    ];
    for record in invalid_records {
        let op = InsertOp {
            insert_into: table_ref(),
            records_idmsgpack: vec![ByteBuf::from(record)],
            select: None,
            on_conflict: None,
        };
        assert!(wire_encode(&op).is_err());
    }
}

#[test]
fn insert_op_records_member_requires_bin_not_string() {
    let bytes = [
        0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0x91, 0xa1, b'x',
    ];
    assert!(wire_decode::<InsertOp>(&bytes).is_err());
}

#[test]
fn insert_op_record_bin_must_contain_exactly_one_value() {
    // BIN contains two concatenated valid scalar MessagePack values.
    let bytes = [
        0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0x91, 0xc4, 0x02, 0x01, 0x07,
    ];
    assert!(wire_decode::<InsertOp>(&bytes).is_err());
}

#[test]
fn insert_op_tombstone_member_one_is_refused() {
    // Member 0 is insert_into; member 1 is intentionally tombstoned.
    let bytes = wire_encode(&mpack!({
        0: "users",
        1: []
    }))
    .unwrap();
    assert!(wire_decode::<InsertOp>(&bytes).is_err());
}

#[test]
fn insert_op_record_maps_require_canonical_bin_field_keys_at_every_level() {
    let invalid_records: [&[u8]; 3] = [
        &[0x81, 0xc4, 0x01, 0x00, 0x07],       // zero field id
        &[0x81, 0xc4, 0x02, 0x01, 0x00, 0x07], // noncanonical width
        &[0x81, 0xc4, 0x01, 0x01, 0x91, 0x81, 0xa1, b'x', 0x01], // nested array/map
    ];
    for record in invalid_records {
        let mut bytes = vec![0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0x91];
        bytes.push(0xc4);
        bytes.push(u8::try_from(record.len()).unwrap());
        bytes.extend_from_slice(record);
        assert!(wire_decode::<InsertOp>(&bytes).is_err());
    }
}

#[test]
fn insert_op_record_map_accepts_canonical_two_byte_field_key_through_arrays() {
    // Array root -> map -> BIN field id 256 (little-endian 0x0100) -> scalar.
    let record = [0x91, 0x81, 0xc4, 0x02, 0x00, 0x01, 0x07];
    let mut bytes = vec![0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0x91];
    bytes.extend_from_slice(&[0xc4, u8::try_from(record.len()).unwrap()]);
    bytes.extend_from_slice(&record);
    assert!(wire_decode::<InsertOp>(&bytes).is_ok());
}

#[test]
fn insert_op_record_allows_scalar_bin_and_array_roots() {
    // Root scalar BIN (containing one scalar), then root array of a scalar.
    for record in [&[0xc4, 0x01, 0x07][..], &[0x91, 0x07][..]] {
        let mut bytes = vec![0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0x91];
        bytes.extend_from_slice(&[0xc4, u8::try_from(record.len()).unwrap()]);
        bytes.extend_from_slice(record);
        assert!(wire_decode::<InsertOp>(&bytes).is_ok());
    }
}

#[test]
fn insert_op_on_conflict_roundtrips_numeric_wire() {
    let op = InsertOp {
        insert_into: table_ref(),
        records_idmsgpack: Vec::new(),
        select: None,
        on_conflict: Some(InsertConflict {
            target: vec![IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap()],
            action: ConflictAction::Select,
        }),
    };
    let bytes = wire_encode(&op).unwrap();
    let back: InsertOp = wire_decode(&bytes).unwrap();
    assert_eq!(op, back);
    assert_eq!(back.on_conflict.unwrap().action, ConflictAction::Select);
}

#[test]
fn insert_op_named_wire_is_not_a_strict_entry_point() {
    let named = rmp_serde::to_vec_named(&mpack!({
        "insert_into": "users",
        "values": []
    }))
    .unwrap();
    assert!(wire_decode::<InsertOp>(&named).is_err());
    assert!(rmp_serde::from_slice::<InsertOp>(&named).is_err());
}

#[test]
fn insert_select_serialize_refuses_invalid_returning_fields_and_keeps_valid() {
    // Design row 5 (encode side): the InsertSelect serializer refuses the
    // same shapes its decoder refuses.
    let multi_segment = InsertSelect {
        fields: Some(vec![FieldTarget::Source(
            IdPath::new(vec![FieldId::new(1).unwrap(), FieldId::new(2).unwrap()]).unwrap(),
        )]),
    };
    assert!(wire_encode(&multi_segment).is_err());

    let output_alias = InsertSelect {
        fields: Some(vec![FieldTarget::Output(crate::read::OutputSlot(0))]),
    };
    assert!(wire_encode(&output_alias).is_err());

    let valid = InsertSelect {
        fields: Some(vec![
            FieldTarget::Source(IdPath::new(vec![FieldId::new(17).unwrap()]).unwrap()),
            FieldTarget::RecordIdentity,
        ]),
    };
    let bytes = wire_encode(&valid).unwrap();
    assert_eq!(wire_decode::<InsertSelect>(&bytes).unwrap(), valid);
}

#[test]
fn insert_conflict_rejects_unknown_fields_and_non_lowercase_action() {
    // Numeric grammar only: member keys are the field ids 0 (target) and
    // 1 (action); the action rides its numeric variant id.
    let typed = InsertConflict {
        target: vec![IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap()],
        action: ConflictAction::Select,
    };
    let bytes = wire_encode(&typed).unwrap();
    assert_eq!(
        wire_decode::<InsertConflict>(&bytes).unwrap(),
        typed,
        "numeric InsertConflict frame round-trips"
    );

    // Unknown member 2 denied.
    let unknown = {
        let mut frame = bytes.clone();
        // Grow the member map header from 2 to 3 entries and append {2: 1}.
        frame[0] = 0x83;
        frame.extend_from_slice(&[0x02, 0x01]);
        frame
    };
    assert!(
        wire_decode::<InsertConflict>(&unknown).is_err(),
        "unknown fields must be denied on InsertConflict"
    );

    // A string action identifier is refused on the numeric wire, so the
    // legacy non-lowercase (and lowercase) names cannot decode.
    let upper = {
        let mut frame = Vec::new();
        rmp::encode::write_map_len(&mut frame, 2).unwrap();
        rmp::encode::write_uint(&mut frame, 0).unwrap();
        rmp::encode::write_array_len(&mut frame, 1).unwrap();
        rmp::encode::write_array_len(&mut frame, 1).unwrap();
        rmp::encode::write_uint(&mut frame, 1).unwrap();
        rmp::encode::write_uint(&mut frame, 1).unwrap();
        rmp::encode::write_str(&mut frame, "SELECT").unwrap();
        frame
    };
    assert!(
        wire_decode::<InsertConflict>(&upper).is_err(),
        "non-lowercase action must be denied on InsertConflict"
    );
}
