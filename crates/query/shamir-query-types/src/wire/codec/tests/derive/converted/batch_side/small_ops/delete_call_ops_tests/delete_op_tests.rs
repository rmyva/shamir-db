use crate::read::filter::{Filter, FilterValue};
use crate::read::{FieldId, FieldTarget, IdPath};
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};
use crate::write::{DeleteOp, DeleteSelect};
use shamir_types::mpack;

// Reused golden bytes: Filter::Eq {field: [17], value: "y"} — numeric source
// path hand-derived per field-id-wire.md §4 (the literal "y" stays text);
// TableRef::new("users")
// from converted/batch_side/table_ref_tests.rs (6 bytes).
pub(super) const TABLE: &[u8] = &[0xa5, b'u', b's', b'e', b'r', b's'];
pub(super) const FILTER_EQ: &[u8] = &[
    0x81, 0x00, 0x82, 0x00, 0x91, 0x11, 0x01, 0x81, 0x05, 0xa1, b'y',
];

// ---------------------------------------------------------------------------
// DeleteOp — field ids: 0 delete_from, 1 where (renamed), 2 select (skip),
// 3 expected_version (skip).
// ---------------------------------------------------------------------------

// 30 bytes; recount 1: 1 header + 7 (key + table) + 12 (key + filter) + 8
// (key + select) + 2 (key + version); recount 2: 30 tokens from the literal.
const DELETE_FULL: &[u8] = &[
    0x84, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0x81, 0x00, 0x82, 0x00, 0x91, 0x11, 0x01,
    0x81, 0x05, 0xa1, b'y', 0x02, 0x81, 0x00, 0x91, 0x91, 0x01, 0x03, 0x07,
];

#[test]
fn delete_op_full_frame_exact_bytes_round_trip_and_named_refusal() {
    let value = DeleteOp {
        delete_from: crate::TableRef::new("users"),
        where_clause: Filter::Eq {
            field: crate::read::FieldTarget::Source(
                IdPath::new(vec![FieldId::new(17).unwrap()]).unwrap(),
            ),
            value: FilterValue::String("y".into()),
        },
        select: Some(DeleteSelect {
            fields: Some(vec![FieldTarget::Source(
                IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap(),
            )]),
        }),
        expected_version: Some(7),
    };
    assert_eq!(wire_encode(&value).unwrap(), DELETE_FULL);
    assert_eq!(wire_decode::<DeleteOp>(DELETE_FULL).unwrap(), value);
    let named = rmp_serde::to_vec_named(&value);
    assert!(named.is_err());
    let named_path = rmp_serde::to_vec_named(&mpack!({
        "delete_from": "users",
        "where": {"op": "eq", "field": "status", "value": "y"},
        "select": {"fields": ["address.city"]},
        "expected_version": 7
    }))
    .unwrap();
    assert!(rmp_serde::from_slice::<DeleteOp>(&named_path).is_err());
}

#[test]
fn delete_op_expected_version_boundaries_exact_frames_and_round_trips() {
    let make = |v: Option<u64>| DeleteOp {
        delete_from: crate::TableRef::new("users"),
        where_clause: Filter::Eq {
            field: crate::read::FieldTarget::Source(
                IdPath::new(vec![FieldId::new(17).unwrap()]).unwrap(),
            ),
            value: FilterValue::String("y".into()),
        },
        select: None,
        expected_version: v,
    };
    // Hand-derived MessagePack integer encodings and widths per boundary.
    let boundaries: [(u64, usize, &[u8]); 10] = [
        (0, 1, &[0x00][..]),                                     // positive fixint
        (127, 1, &[0x7f][..]),                                   // positive fixint
        (128, 2, &[0xcc, 0x80][..]),                             // uint8
        (255, 2, &[0xcc, 0xff][..]),                             // uint8
        (256, 3, &[0xcd, 0x01, 0x00][..]),                       // uint16
        (65_535, 3, &[0xcd, 0xff, 0xff][..]),                    // uint16
        (65_536, 5, &[0xce, 0x00, 0x01, 0x00, 0x00][..]),        // uint32
        (4_294_967_295, 5, &[0xce, 0xff, 0xff, 0xff, 0xff][..]), // uint32
        (
            4_294_967_296,
            9,
            &[0xcf, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00][..],
        ), // uint64
        (
            u64::MAX,
            9,
            &[0xcf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff][..],
        ), // uint64
    ];
    for (v, suffix_len, suffix) in boundaries {
        let value = make(Some(v));
        // select is skipped, so serde_derive 1.0.229 counts only the three
        // emitted fields (ser.rs:348-360 conditional length; forwarded to
        // the eager map header via indexed_keys.rs:289-296 and written
        // eagerly by rmp-serde encode.rs:741-751): wire_encode writes the
        // CORRECT three-entry map {0: table, 1: filter, 3: suffix}.
        let mut expected = vec![0x83, 0x00];
        expected.extend_from_slice(TABLE);
        expected.extend_from_slice(&[0x01]);
        expected.extend_from_slice(FILTER_EQ);
        expected.extend_from_slice(&[0x03]);
        expected.extend_from_slice(suffix);
        assert_eq!(wire_encode(&value).unwrap(), &expected[..], "u64 {v}");
        assert_eq!(expected.len(), 21 + suffix_len, "u64 {v} width");
        // The frame decodes and re-encodes identically (canonical).
        assert_eq!(wire_decode::<DeleteOp>(&expected).unwrap(), value);
        assert_eq!(
            wire_encode(&wire_decode::<DeleteOp>(&expected).unwrap()).unwrap(),
            &expected[..]
        );
    }
}

#[test]
fn delete_op_skip_holes_encode_correctly_sized_maps_and_round_trip() {
    let value = DeleteOp {
        delete_from: crate::TableRef::new("users"),
        where_clause: Filter::Eq {
            field: crate::read::FieldTarget::Source(
                IdPath::new(vec![FieldId::new(17).unwrap()]).unwrap(),
            ),
            value: FilterValue::String("y".into()),
        },
        select: None,
        expected_version: None,
    };
    // Both optional members skipped: serde_derive 1.0.229 counts only the
    // two emitted fields (ser.rs:348-360 conditional length), so the encoder
    // writes the CORRECT two-entry map; it decodes and re-encodes identically.
    // 20 bytes; recount 1: 1 + 7 + 12; recount 2: token count.
    let both_skipped_bytes = [
        0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0x81, 0x00, 0x82, 0x00, 0x91, 0x11,
        0x01, 0x81, 0x05, 0xa1, b'y',
    ];
    assert_eq!(wire_encode(&value).unwrap(), &both_skipped_bytes[..]);
    let decoded = wire_decode::<DeleteOp>(&both_skipped_bytes).unwrap();
    assert_eq!(decoded, value);
    assert!(decoded.select.is_none());
    assert_eq!(decoded.expected_version, None);
    assert_eq!(wire_encode(&decoded).unwrap(), &both_skipped_bytes[..]);
    // Hand frame {0: table, 1: filter, 3: version}: select defaults to None.
    // 22 bytes; recount 1: 1 + 7 + 12 + 2; recount 2: token count.
    let no_select = [
        0x83, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0x81, 0x00, 0x82, 0x00, 0x91, 0x11,
        0x01, 0x81, 0x05, 0xa1, b'y', 0x03, 0x07,
    ];
    let decoded = wire_decode::<DeleteOp>(&no_select).unwrap();
    assert!(decoded.select.is_none());
    assert_eq!(decoded.expected_version, Some(7));
    // expected_version ABSENT while select present: correctly-sized
    // three-member map {0: table, 1: filter, 2: select} decodes with
    // expected_version defaulting to None.
    // 28 bytes; recount 1: 1 + 7 + 12 + 8; recount 2: token count.
    let no_version = [
        0x83, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0x81, 0x00, 0x82, 0x00, 0x91, 0x11,
        0x01, 0x81, 0x05, 0xa1, b'y', 0x02, 0x81, 0x00, 0x91, 0x91, 0x01,
    ];
    let decoded = wire_decode::<DeleteOp>(&no_version).unwrap();
    assert_eq!(decoded.expected_version, None);
    assert_eq!(
        decoded.select,
        Some(DeleteSelect {
            fields: Some(vec![FieldTarget::Source(
                IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap(),
            )])
        })
    );
    // BOTH optional members absent: correctly-sized two-member map
    // {0: table, 1: filter} decodes with select None, expected_version None.
    // 20 bytes; recount 1: 1 + 7 + 12; recount 2: token count.
    let both_absent = [
        0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0x81, 0x00, 0x82, 0x00, 0x91, 0x11,
        0x01, 0x81, 0x05, 0xa1, b'y',
    ];
    let decoded = wire_decode::<DeleteOp>(&both_absent).unwrap();
    assert!(decoded.select.is_none());
    assert_eq!(decoded.expected_version, None);
    // DeleteSelect.fields: None (its own skip attribute): serde_derive 1.0.229
    // gives the nested struct a conditional length of 0 (ser.rs:348-360), so
    // the nested value is the EMPTY map 0x80. wire_encode of
    // select = Some(fields: None), expected_version = Some(7) is these exact
    // 24 bytes, decodes and re-encodes identically (canonical).
    // 24 bytes; recount 1: 1 header + 7 (table entry) + 12 (filter entry)
    // + 2 (select key + 0x80) + 2 (version key + 07); recount 2: tokens.
    let fields_none = DeleteOp {
        delete_from: crate::TableRef::new("users"),
        where_clause: Filter::Eq {
            field: crate::read::FieldTarget::Source(
                IdPath::new(vec![FieldId::new(17).unwrap()]).unwrap(),
            ),
            value: FilterValue::String("y".into()),
        },
        select: Some(DeleteSelect { fields: None }),
        expected_version: Some(7),
    };
    let fields_none_bytes = [
        0x84, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0x81, 0x00, 0x82, 0x00, 0x91, 0x11,
        0x01, 0x81, 0x05, 0xa1, b'y', 0x02, 0x80, 0x03, 0x07,
    ];
    assert_eq!(wire_encode(&fields_none).unwrap(), &fields_none_bytes[..]);
    let decoded = wire_decode::<DeleteOp>(&fields_none_bytes).unwrap();
    assert_eq!(decoded, fields_none);
    assert_eq!(wire_encode(&decoded).unwrap(), &fields_none_bytes[..]);
    // A hand-written canonical frame whose select member is the EMPTY map
    // 0x80 decodes to select = Some(DeleteSelect { fields: None }) with
    // expected_version present; it is byte-identical to the encoder frame
    // above (checked by the two asserts before this block).
    // 24 bytes; recount 1: 1 header + 7 (table entry) + 12 (filter entry)
    // + 2 (select key + 0x80) + 2 (version key + 07); recount 2: tokens.
    let select_empty_map = [
        0x84, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0x81, 0x00, 0x82, 0x00, 0x91, 0x11,
        0x01, 0x81, 0x05, 0xa1, b'y', 0x02, 0x80, 0x03, 0x07,
    ];
    let decoded = wire_decode::<DeleteOp>(&select_empty_map).unwrap();
    assert_eq!(decoded.select, Some(DeleteSelect { fields: None }));
    assert_eq!(decoded.expected_version, Some(7));
}

#[test]
fn delete_op_reject_frames_derive_their_classes_from_the_real_paths() {
    fn reject<T: serde::de::DeserializeOwned + std::fmt::Debug>(bytes: &[u8], expected: Expected) {
        let error = crate::wire::codec::wire_decode::<T>(bytes).expect_err("invalid frame decoded");
        assert!(
            typed_error_contract::matches(&error, expected),
            "{bytes:02x?}: {error:?}, expected {expected:?}"
        );
    }
    // Undeclared member id 5 (declared ids 0..=3) -> Decode.
    reject::<DeleteOp>(
        &[
            0x85, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0x81, 0x00, 0x82, 0x00, 0x91,
            0x11, 0x01, 0x81, 0x05, 0xa1, b'y', 0x02, 0x81, 0x00, 0x91, 0x01, 0x03, 0x07, 0x05,
            0x00,
        ],
        Expected::Decode,
    );
    // Wrong member type: nil where the delete_from TableRef is expected.
    // TableRef's wire visitor rejects unit/none with
    // EXTERNAL_ENUM_INVALID_SHAPE (ops/table_ref.rs:169-176 visit_unit and
    // visit_none), and wire_decode maps that exact message to
    // StrictIdsError::InvalidShape (wire/codec/entry.rs:90-95).
    reject::<DeleteOp>(
        &[
            0x84, 0x00, 0xc0, 0x01, 0x81, 0x00, 0x82, 0x00, 0x91, 0x11, 0x01, 0x81, 0x05, 0xa1,
            b'y', 0x02, 0x81, 0x00, 0x91, 0x01, 0x03, 0x07,
        ],
        Expected::InvalidShape,
    );
    // Trailing bytes -> Decode.
    reject::<DeleteOp>(&[DELETE_FULL, &[0xff][..]].concat(), Expected::Decode);
    // Scalar where a struct map is expected -> Decode.
    reject::<DeleteOp>(&[0x01], Expected::Decode);
    // Positional array -> PositionalStruct.
    let error = crate::wire::codec::wire_decode::<DeleteOp>(&[
        0x94, 0xa5, b'u', b's', b'e', b'r', b's', 0x81, 0x00, 0x82, 0x00, 0x91, 0x11, 0x01, 0x81,
        0x05, 0xa1, b'y', 0x80, 0xc0,
    ])
    .expect_err("positional decoded");
    assert!(matches!(error, StrictIdsError::PositionalStruct));
}

// Derive anchors: DeleteOp is ops/write/types.rs:160-182 (deny_unknown_fields;
// `where` rename; select and expected_version default+skip; DeleteSelect at
// ops/write/types.rs:50-57); indexed struct keys via
// wire/codec/indexed_keys.rs:74-97.

#[test]
fn delete_select_serialize_refuses_invalid_returning_fields_and_keeps_valid() {
    // Design row 5 (encode side): the DeleteSelect serializer refuses the
    // same shapes its decoder refuses.
    let multi_segment = DeleteSelect {
        fields: Some(vec![FieldTarget::Source(
            IdPath::new(vec![FieldId::new(1).unwrap(), FieldId::new(2).unwrap()]).unwrap(),
        )]),
    };
    assert!(wire_encode(&multi_segment).is_err());

    let output_alias = DeleteSelect {
        fields: Some(vec![FieldTarget::Output(crate::read::OutputSlot(0))]),
    };
    assert!(wire_encode(&output_alias).is_err());

    let valid = DeleteSelect {
        fields: Some(vec![
            FieldTarget::Source(IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap()),
            FieldTarget::RecordIdentity,
        ]),
    };
    let bytes = wire_encode(&valid).unwrap();
    assert_eq!(wire_decode::<DeleteSelect>(&bytes).unwrap(), valid);
}
