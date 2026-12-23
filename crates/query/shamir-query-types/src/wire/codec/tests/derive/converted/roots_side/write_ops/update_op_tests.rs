use crate::filter::{FieldId, Filter, FilterValue, IdPath};
use crate::read::FieldTarget;
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode};
use crate::write::{DVal, UpdateOp, UpdateReturnMode, UpdateSelect};
use crate::TableRef;
use shamir_types::mpack;

fn filter_eq() -> Filter {
    Filter::Eq {
        field: crate::read::FieldTarget::Source(
            IdPath::new(vec![FieldId::new(21).unwrap()]).unwrap(),
        ),
        value: FilterValue::String("active".into()),
    }
}

/// The numeric-vector scalar sample (`numeric_vectors.json`
/// `updateop-minimal`): `UpdateOp {update: "users", set: "v"}` — scalar
/// `DVal::String` set, member ids 0 update, 1 where (skip-None hole),
/// 2 set, 3 select (skip hole), 4 expected_version (skip hole).
/// 11 bytes; recount 1: 1 header + 7 + 3 = 11; recount 2:
/// [00 + a5"users" = 7] + [02 + a1"v" = 3].
const UPDATE_MIN: &[u8] = &[
    0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0xa1, b'v',
];

/// Numeric document map keyed by field id 1. Its map key is BIN(01),
/// never the previous string key `"v"`.
/// 14 bytes: header 1 + table 7 + set member pair 1 + document 5.
const UPDATE_SET_DOCUMENT: &[u8] = &[
    0x82, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0x81, 0xc4, 0x01, 0x01, 0x01,
];

/// `where` and expected_version with a field-id keyed set document.
/// 33 bytes: 1 header + 7 table + 17 filter pair + 6 set pair + 2 version.
const UPDATE_WHERE_DOCUMENT: &[u8] = &[
    0x84, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0x81, 0x00, 0x82, 0x00, 0x91, 0x15, 0x01,
    0x81, 0x05, 0xa6, b'a', b'c', b't', b'i', b'v', b'e', 0x02, 0x81, 0xc4, 0x01, 0x01, 0x01, 0x04,
    0x07,
];

/// `select` present with an explicit projection: `UpdateSelect
/// {return_mode: Changed(1), fields: Some([Source([FieldId(1)])])} =
/// {0: 01, 1: [[1]]} = 82 00 01 01 91 91 01 (8).
/// 19 bytes; recount 1: 1 header + 7 + 3 + 8 = 19; recount 2:
/// [00 + a5"users" = 7] + [02 + a1"v" = 3] +
/// [03 + 82 00 01 01 91 91 01 = 8].
const UPDATE_SELECT: &[u8] = &[
    0x83, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0xa1, b'v', 0x03, 0x82, 0x00, 0x01, 0x01,
    0x91, 0x91, 0x01,
];

/// `select` present with `return_mode` All (index 0, NOT the default
/// `Changed`): `UpdateSelect` member id 0 is
/// `return_mode` and its VALUE follows it (ops/write/types.rs lines 19-43):
/// `return_mode: All(0), fields: None` = {0: 00} = 81 00 00 (4-byte pair).
/// Member ids {0, 2, 3, 4} -> fixmap 0x84.
/// 17 bytes; recount 1: 1 header + 7 + 3 + 4 + 2 = 17; recount 2:
/// [00 + a5"users" = 7] + [02 + a1"v" = 3] + [03 + 81 00 00 = 4]
/// + [04 + 07 = 2].
const UPDATE_DEFAULTS: &[u8] = &[
    0x84, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0xa1, b'v', 0x03, 0x81, 0x00, 0x00, 0x04,
    0x07,
];

/// `select` with the third `UpdateReturnMode` variant Unchanged(2), no
/// fields: {0: 02} = 81 00 02 (4-byte pair). 15 bytes; recount 1:
/// 1 header + 7 + 3 + 4 = 15; recount 2: [00 + a5"users" = 7]
/// + [02 + a1"v" = 3] + [03 + 81 00 02 = 4].
const UPDATE_UNCHANGED: &[u8] = &[
    0x83, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0xa1, b'v', 0x03, 0x81, 0x00, 0x02,
];

fn update_min() -> UpdateOp {
    UpdateOp {
        update: TableRef::new("users"),
        where_clause: None,
        set: DVal::String("v".into()),
        select: None,
        expected_version: None,
    }
}

fn update_set_plain() -> UpdateOp {
    let mut set = shamir_collections::TMap::default();
    set.insert(FieldId::new(1).unwrap(), DVal::Int(1));
    UpdateOp {
        set: DVal::Map(set),
        ..update_min()
    }
}

#[test]
fn update_op_exact_numeric_bytes_skip_holes_and_dollar_slot() {
    let cases = [
        (update_min(), UPDATE_MIN, 11),
        (update_set_plain(), UPDATE_SET_DOCUMENT, 14),
        (
            UpdateOp {
                where_clause: Some(filter_eq()),
                set: DVal::Map({
                    let mut map = shamir_collections::TMap::default();
                    map.insert(FieldId::new(1).unwrap(), DVal::Int(1));
                    map
                }),
                expected_version: Some(7),
                ..update_min()
            },
            UPDATE_WHERE_DOCUMENT,
            33,
        ),
        (
            UpdateOp {
                select: Some(UpdateSelect {
                    return_mode: UpdateReturnMode::Changed,
                    fields: Some(vec![FieldTarget::Source(
                        IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap(),
                    )]),
                }),
                ..update_min()
            },
            UPDATE_SELECT,
            19,
        ),
        (
            UpdateOp {
                select: Some(UpdateSelect {
                    return_mode: UpdateReturnMode::All,
                    fields: None,
                }),
                expected_version: Some(7),
                ..update_min()
            },
            UPDATE_DEFAULTS,
            17,
        ),
        (
            UpdateOp {
                select: Some(UpdateSelect {
                    return_mode: UpdateReturnMode::Unchanged,
                    fields: None,
                }),
                ..update_min()
            },
            UPDATE_UNCHANGED,
            15,
        ),
    ];
    assert_eq!(cases.len(), 6);
    for (value, golden, len) in cases {
        assert_eq!(wire_encode(&value).unwrap(), golden);
        assert_eq!(golden.len(), len, "hand-count mismatch");
        assert_eq!(wire_decode::<UpdateOp>(golden).unwrap(), value);
        assert_eq!(rmp_serde::to_vec_named(&value).unwrap(), golden);
    }
    // The plain serializer emits the same numeric bytes as `wire_encode`
    // (UPDATE_MIN = {0: "users", 2: "v"}, identical to this UpdateOp).
    assert_eq!(
        rmp_serde::to_vec_named(&UpdateOp {
            where_clause: None,
            set: DVal::String("v".into()),
            ..update_min()
        })
        .unwrap(),
        UPDATE_MIN
    );
    // Legacy string-keyed field names are refused by the plain decoder too.
    let legacy = rmp_serde::to_vec_named(&mpack!({ "update": "users", "set": "v" })).unwrap();
    assert!(rmp_serde::from_slice::<UpdateOp>(&legacy).is_err());
}

#[test]
fn update_op_expected_version_u64_width_boundaries() {
    // Frame shape: {0: "users", 2: "v", 4: <v>} — header 0x83 plus
    // UPDATE_MIN[1..] (10 bytes) plus the 04 expected_version pair.
    // Totals are 12 + the integer payload length.
    // Each encoding is hand-derived: positive fixint 0x00..0x7f (1 byte),
    // uint8 0xcc (2), uint16 0xcd (3), uint32 0xce (5), uint64 0xcf (9).
    let cases: [(u64, &[u8]); 10] = [
        (0, &[0x00]),
        (127, &[0x7f]),
        (128, &[0xcc, 0x80]),
        (255, &[0xcc, 0xff]),
        (256, &[0xcd, 0x01, 0x00]),
        (65535, &[0xcd, 0xff, 0xff]),
        (65536, &[0xce, 0x00, 0x01, 0x00, 0x00]),
        (4294967295, &[0xce, 0xff, 0xff, 0xff, 0xff]),
        (
            4294967296,
            &[0xcf, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00],
        ),
        (
            u64::MAX,
            &[0xcf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff],
        ),
    ];
    assert_eq!(cases.len(), 10);
    for (version, encoding) in cases {
        let value = UpdateOp {
            expected_version: Some(version),
            ..update_min()
        };
        let golden = [&[0x83u8][..], &UPDATE_MIN[1..], &[0x04][..]].concat();
        let golden = [golden.as_slice(), encoding].concat();
        assert_eq!(wire_encode(&value).unwrap(), golden);
        assert_eq!(wire_decode::<UpdateOp>(&golden).unwrap(), value);
    }
}

#[test]
fn update_op_select_omitted_return_mode_defaults_to_changed() {
    // Input: `select` present but EMPTY ({}) — both UpdateSelect members
    // omitted (ops/write/types.rs lines 19-43: `return_mode` is member id 0
    // with `#[serde(default)]`, `fields` is skip-None). The numeric form is
    // 83 00 a5"users" 02 81 c4 01 15 01 03 80 = 16 bytes (recount 1:
    // 1 header + 7 + 6 + 2 = 16; recount 2: [00 + a5"users" = 7]
    // + [02 + 81 c4 01 15 01 = 6] + [03 + 80 = 2]).
    let input: &[u8] = &[
        0x83, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0x81, 0xc4, 0x01, 0x15, 0x01, 0x03,
        0x80,
    ];
    let decoded = wire_decode::<UpdateOp>(input).unwrap();
    assert_eq!(
        decoded.select,
        Some(UpdateSelect {
            return_mode: UpdateReturnMode::Changed,
            fields: None,
        })
    );
    // Canonical re-encode: `return_mode` has NO skip attr, so the default
    // Changed(1) is ALWAYS written: `select` = {0: 01} = 81 00 01 ->
    // 83 00 a5"users" 02 81 c4 01 15 01 03 81 00 01 = 18 bytes (recount 1:
    // 1 + 7 + 6 + 4 = 18; recount 2: [00 + a5"users" = 7]
    // + [02 + 81 c4 01 15 01 = 6] + [03 + 81 00 01 = 4]). The vector below
    // holds 18 entries — the earlier "17" undercounted the six-byte set pair.
    let canonical: &[u8] = &[
        0x83, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0x81, 0xc4, 0x01, 0x15, 0x01, 0x03,
        0x81, 0x00, 0x01,
    ];
    assert_eq!(wire_encode(&decoded).unwrap(), canonical);
    assert_eq!(input.len(), 16);
    assert_eq!(canonical.len(), 18);
}

fn assert_rejected(bytes: &[u8], expected: Expected) {
    let error = wire_decode::<UpdateOp>(bytes).expect_err("invalid frame unexpectedly decoded");
    assert!(
        typed_error_contract::matches(&error, expected),
        "{bytes:02x?} gave {error:?}, expected {expected:?}"
    );
}

#[test]
fn update_op_rejects_frames_with_derived_decode_classes() {
    // Unknown member: declared ids are 0 update, 1 where, 2 set, 3 select,
    // 4 expected_version — id 5 is UNDECLARED -> Decode. The frame carries
    // the COMPLETE required members (0 table, 2 set) and only appends the
    // undeclared {5: nil} pair: 83 00 a5"users" 02 a1"v" 05 c0
    // = 13 bytes.
    let unknown: &[u8] = &[
        0x83, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0xa1, b'v', 0x05, 0xc0,
    ];
    assert_eq!(unknown.len(), 13);
    assert_rejected(unknown, Expected::Decode);
    // Wrong member type: string where the u64 expected_version lives, AFTER
    // the valid update (id 0) and set (id 2) members -> Decode (the FK
    // wrong-member precedent, numeric_vectors.json
    // reject-foreign-key-dto-wrong-member-type). 14 bytes:
    // 83 00 a5"users" 02 a1"v" 04 a1"x".
    assert_rejected(
        &[
            0x83, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x02, 0xa1, b'v', 0x04, 0xa1, b'x',
        ],
        Expected::Decode,
    );
    // Wrong member type: bool where the TableRef (id 0 update) lives. The
    // map visits the valid id-2 scalar set and id-4 expected_version members
    // FIRST and the malformed id-0 bool LAST -> the wire TableRef visitor
    // `visit_bool` (ops/table_ref.rs lines 177-179, the registered
    // invalid-shape custom message) -> InvalidShape. 8 bytes;
    // recount: 1 header + (02+a1"v" = 3) + (04+07 = 2) + (00+c3 = 2) = 8:
    // 83 02 a1"v" 04 07 00 c3.
    assert_rejected(
        &[0x83, 0x02, 0xa1, b'v', 0x04, 0x07, 0x00, 0xc3],
        Expected::InvalidShape,
    );
    // Trailing bytes -> Decode.
    let mut trailing = UPDATE_MIN.to_vec();
    trailing.push(0xff);
    assert_rejected(&trailing, Expected::Decode);
    // A scalar where the struct map is expected -> Decode.
    assert_rejected(&[0xc0], Expected::Decode);
}

#[test]
fn update_select_serialize_refuses_invalid_returning_fields_and_keeps_valid() {
    // Design row 5 (encode side): the serializer must refuse the same shapes
    // the decoder refuses — multi-segment Source paths and output-alias
    // targets {0:slot}.
    let multi_segment = UpdateSelect {
        return_mode: UpdateReturnMode::Changed,
        fields: Some(vec![FieldTarget::Source(
            IdPath::new(vec![FieldId::new(1).unwrap(), FieldId::new(2).unwrap()]).unwrap(),
        )]),
    };
    assert!(wire_encode(&multi_segment).is_err());

    let output_alias = UpdateSelect {
        return_mode: UpdateReturnMode::Changed,
        fields: Some(vec![FieldTarget::Output(crate::read::OutputSlot(0))]),
    };
    assert!(wire_encode(&output_alias).is_err());

    // One-segment Source and RecordIdentity targets keep encoding and
    // round-tripping exactly as before.
    let valid = UpdateSelect {
        return_mode: UpdateReturnMode::Changed,
        fields: Some(vec![
            FieldTarget::Source(IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap()),
            FieldTarget::RecordIdentity,
        ]),
    };
    let bytes = wire_encode(&valid).unwrap();
    assert_eq!(wire_decode::<UpdateSelect>(&bytes).unwrap(), valid);
}
