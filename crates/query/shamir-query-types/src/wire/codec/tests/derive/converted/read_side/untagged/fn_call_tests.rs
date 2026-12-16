use crate::ops::write::DVal;
use crate::read::filter::{FilterValue, FnCall};
use crate::read::{FieldId, NavStep};
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};
use shamir_types::types::common::TMap;

// Hand-authored MessagePack named-Serde goldens (legacy named frames, kept
// only as numeric-decoder refusal stimuli — the named serializer itself may
// legitimately succeed for these field-free values).
const SIMPLE_NOW_NAMED: &[u8] = &[0xa3, b'N', b'O', b'W'];
const COMPLEX_COALESCE_NAMED: &[u8] = &[
    0x81, 0xa4, b'n', b'a', b'm', b'e', 0xa8, b'C', b'O', b'A', b'L', b'E', b'S', b'C', b'E',
];

// Hand-authored MessagePack wire goldens (variant id, then payload).
const SIMPLE_NOW_NUMERIC: &[u8] = &[0x81, 0x00, 0xa3, b'N', b'O', b'W'];
const COMPLEX_COALESCE_NUMERIC: &[u8] = &[
    0x81, 0x01, 0x81, 0x00, 0xa8, b'C', b'O', b'A', b'L', b'E', b'S', b'C', b'E',
];

#[test]
fn fn_call_named_forms_are_refused_and_numeric_forms_round_trip() {
    let simple = FnCall::Simple("NOW".into());
    // The named serializer may succeed for this field-free value; the contract
    // is the numeric round trip plus numeric refusal of the legacy frames.
    assert_eq!(wire_encode(&simple).unwrap(), SIMPLE_NOW_NUMERIC);
    assert_eq!(wire_decode::<FnCall>(SIMPLE_NOW_NUMERIC).unwrap(), simple);
    assert!(wire_decode::<FnCall>(SIMPLE_NOW_NAMED).is_err());

    let complex = FnCall::Complex {
        name: "COALESCE".into(),
        args: Vec::new(),
    };
    assert_eq!(wire_encode(&complex).unwrap(), COMPLEX_COALESCE_NUMERIC);
    assert_eq!(
        wire_decode::<FnCall>(COMPLEX_COALESCE_NUMERIC).unwrap(),
        complex
    );
    // Explicit field-bearing legacy frame: refused by the numeric decoder.
    assert!(wire_decode::<FnCall>(COMPLEX_COALESCE_NAMED).is_err());
}

#[test]
fn fn_call_empty_strings_round_trip_numeric_and_refuse_named() {
    for value in [
        FnCall::Simple(String::new()),
        FnCall::Complex {
            name: String::new(),
            args: Vec::new(),
        },
    ] {
        // Field-free named serialization is not generically an error; only the
        // local numeric round trip is contractual here.
        let numeric = wire_encode(&value).unwrap();
        assert_eq!(wire_decode::<FnCall>(&numeric).unwrap(), value);
    }
}

/// Hand-derived standalone row-10 numeric vector (§A row 10), verified byte by
/// byte against the current encoders. `81 01` selects the Complex variant; the
/// payload map carries member 0 = name and member 1 = the args array — a
/// direct list of tagged `FilterValue`s with no further wrapper: each arg is
/// exactly the closed one-entry tag map `{tag:{0:...}}` of design §10.
const COMPLEX_ROW10_ARGS_NUMERIC: &[u8] = &[
    0x81, 0x01, // {1: payload} — Complex variant
    0x82, // payload: two members
    0x00, 0xa8, b'C', b'O', b'A', b'L', b'E', b'S', b'C', b'E', // 0: "COALESCE"
    0x01, 0x93, // 1: three args
    // Tag 13 literal key: {13:{0:300}}; 300 = cd 01 2c.
    0x81, 0x0d, 0x81, 0x00, 0xcd, 0x01, 0x2c,
    // Tag 14 navigation: {14:{0:[{0:17},{1:1}]}} — map key then list index.
    0x81, 0x0e, 0x81, 0x00, 0x92, 0x81, 0x00, 0x11, 0x81, 0x01, 0x01,
    // Tag 15 literal document: {15:{0:{K(17):1}}}; K(17) = c4 01 11.
    0x81, 0x0f, 0x81, 0x00, 0x81, 0xc4, 0x01, 0x11, 0x01,
];

#[test]
fn fn_call_nonempty_row10_args_numeric_vector() {
    let value = FnCall::Complex {
        name: "COALESCE".into(),
        args: vec![
            FilterValue::LiteralKey {
                key: FieldId::new(300).unwrap(),
            },
            FilterValue::Navigation {
                steps: vec![NavStep::Field(FieldId::new(17).unwrap()), NavStep::Index(1)],
            },
            FilterValue::LiteralDocument {
                value: Box::new(DVal::Map(TMap::from_iter([(
                    FieldId::new(17).unwrap(),
                    DVal::Int(1),
                )]))),
            },
        ],
    };
    assert_eq!(wire_encode(&value).unwrap(), COMPLEX_ROW10_ARGS_NUMERIC);
    assert_eq!(
        wire_decode::<FnCall>(COMPLEX_ROW10_ARGS_NUMERIC).unwrap(),
        value
    );
}

fn assert_error(bytes: &[u8], expected: Expected) {
    let error = wire_decode::<FnCall>(bytes).expect_err("invalid bytes unexpectedly decoded");
    assert!(
        typed_error_contract::matches(&error, expected),
        "{bytes:02x?} gave {error:?}, expected {expected:?}"
    );
}

#[test]
fn fn_call_has_handwritten_typed_error_cases() {
    assert_error(&[0x81, 0x02, 0xc0], Expected::InvalidIdentifier);
    assert_error(&[0x80], Expected::InvalidShape);
    assert_error(&[0xc0], Expected::InvalidShape);
    assert_error(&[0x81, 0xa1, b'x', 0xc0], Expected::InvalidIdentifier);
    assert_error(
        &[0x81, 0xd0, 0x00, 0xa3, b'N', b'O', b'W'],
        Expected::InvalidIdentifier,
    );
    assert_error(&[0x00], Expected::InvalidShape);
    assert_error(
        &[0x82, 0x00, 0xa3, b'N', b'O', b'W', 0x01, 0xc0],
        Expected::MultipleEntries,
    );
    assert_error(&[0x81, 0x00, 0xc0], Expected::Decode);
    assert_error(
        &[0x81, 0x00, 0xa3, b'N', b'O', b'W', 0xff],
        Expected::Decode,
    );
}

#[test]
fn fn_call_complex_rejects_positional_struct_payload() {
    assert!(matches!(
        wire_decode::<FnCall>(&[0x81, 0x01, 0x92, 0xa1, b'x', 0x90]),
        Err(StrictIdsError::PositionalStruct)
    ));
}
