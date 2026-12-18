use crate::wire::codec::tests::derive::typed_error_contract::{matches, Expected};
use crate::wire::codec::{is_wire_mode, wire_decode, wire_encode};
use crate::write::{DVal, SetOp};
use crate::TableRef;
use shamir_collections::TMap;

const SET_PLAIN: &[u8] = &[
    0x83, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0xa1, b'k', 0x02, 0x81, 0xc4, 0x01, 0x01,
    0x01,
];

const SET_MAP_PLAIN: &[u8] = &[
    0x83, 0x00, 0xa5, b'u', b's', b'e', b'r', b's', 0x01, 0x81, 0xc4, 0x01, 0x01, 0x01, 0x02, 0x81,
    0xc4, 0x01, 0x02, 0x01,
];

fn set_plain() -> SetOp {
    let mut value = TMap::default();
    value.insert(crate::read::FieldId::new(1).unwrap(), DVal::Int(1));
    SetOp {
        set: TableRef::new("users"),
        key: DVal::String("k".into()),
        value: DVal::Map(value),
    }
}

fn set_map_plain() -> SetOp {
    let mut key = TMap::default();
    key.insert(crate::read::FieldId::new(1).unwrap(), DVal::Int(1));
    let mut value = TMap::default();
    value.insert(crate::read::FieldId::new(2).unwrap(), DVal::Int(1));
    SetOp {
        set: TableRef::new("users"),
        key: DVal::Map(key),
        value: DVal::Map(value),
    }
}

#[test]
fn set_op_exact_numeric_bytes_and_strict_dval_contract() {
    let cases = [
        (set_plain(), SET_PLAIN, 17),
        (set_map_plain(), SET_MAP_PLAIN, 20),
    ];
    assert_eq!(cases.len(), 2);
    for (value, golden, len) in cases {
        assert_eq!(wire_encode(&value).unwrap(), golden);
        assert_eq!(golden.len(), len);
        assert_eq!(wire_decode::<SetOp>(golden).unwrap(), value);
        assert!(rmp_serde::to_vec_named(&value).is_err());
        assert!(rmp_serde::from_slice::<SetOp>(golden).is_err());
        assert!(!is_wire_mode());
    }
    assert_eq!(SET_PLAIN[0], 0x83);
    assert_eq!(SET_PLAIN[1], 0x00);
    assert_eq!(SET_PLAIN[8], 0x01);
    assert_eq!(SET_PLAIN[11], 0x02);
    assert_eq!(SET_MAP_PLAIN[1], 0x00);
    assert_eq!(SET_MAP_PLAIN[8], 0x01);
    assert_eq!(SET_MAP_PLAIN[14], 0x02);
}

fn assert_rejected(bytes: &[u8], expected: Expected) {
    let error = wire_decode::<SetOp>(bytes).expect_err("invalid frame unexpectedly decoded");
    assert!(
        matches(&error, expected),
        "{bytes:02x?} gave {error:?}, expected {expected:?}"
    );
    assert!(!is_wire_mode(), "wire mode must be restored after errors");
}

#[test]
fn set_op_rejects_frames_with_derived_decode_classes() {
    let unknown: &[u8] = &[&[0x84u8][..], &SET_PLAIN[1..], &[0x03, 0xc0][..]].concat();
    assert_eq!(unknown.len(), 19);
    assert_rejected(unknown, Expected::Decode);
    assert_rejected(
        &[
            0x83, 0x01, 0xa1, b'k', 0x02, 0x81, 0xc4, 0x01, 0x01, 0x01, 0x00, 0xc3,
        ],
        Expected::InvalidShape,
    );
    let mut trailing = SET_PLAIN.to_vec();
    trailing.push(0xff);
    assert_rejected(&trailing, Expected::Decode);
    assert_rejected(&[0xc0], Expected::Decode);
    assert_rejected(&[0x00], Expected::Decode);
}
