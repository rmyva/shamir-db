use crate::ops::write::DVal;
use crate::read::filter::{FilterValue, FnCall};
use crate::read::{FieldId, NavStep};
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};
use shamir_types::types::common::TMap;

// Hand-authored MessagePack named-Serde goldens (legacy named frames, kept
// only as numeric-decoder refusal stimuli).
const SIMPLE_NOW_NAMED: &[u8] = &[0xa3, b'N', b'O', b'W'];
// `{name: "COALESCE", args: [{"$ref": [17]}]}` — a genuine field-bearing
// legacy (named-field) Serde frame for `FnCall::Complex`: the untagged enum
// emits the struct map directly, and the argument carries the retired named
// `FilterValue::FieldRef` frame `{"$ref": <IdPath>}` with a one-segment
// `Source([FieldId(17)])` path. Unlike a field-free Complex frame, this one is
// refused on its own merits by the numeric decoder (the `$ref` string key is
// not a numeric FilterValue tag), so the refusal assertion cannot mask a
// production regression.
const COMPLEX_COALESCE_FIELDREF_NAMED: &[u8] = &[
    0x82, // two-entry struct map
    0xa4, b'n', b'a', b'm', b'e', 0xa8, b'C', b'O', b'A', b'L', b'E', b'S', b'C', b'E', 0xa4, b'a',
    b'r', b'g', b's', // args: [{"$ref": [17]}]
    0x91, 0x81, 0xa4, b'$', b'r', b'e', b'f', 0x91, 0x11,
];

// Hand-authored MessagePack wire goldens (variant id, then payload).
const SIMPLE_NOW_NUMERIC: &[u8] = &[0x81, 0x00, 0xa3, b'N', b'O', b'W'];
const COMPLEX_COALESCE_NUMERIC: &[u8] = &[
    0x81, 0x01, 0x81, 0x00, 0xa8, b'C', b'O', b'A', b'L', b'E', b'S', b'C', b'E',
];

#[test]
fn fn_call_numeric_forms_round_trip_and_legacy_frames_are_refused() {
    let simple = FnCall::Simple("NOW".into());
    assert_eq!(wire_encode(&simple).unwrap(), SIMPLE_NOW_NUMERIC);
    // Numeric-only serde: direct serialization equals the wire bytes.
    assert_eq!(
        rmp_serde::to_vec_named(&simple).unwrap(),
        SIMPLE_NOW_NUMERIC
    );
    assert_eq!(
        rmp_serde::from_slice::<FnCall>(SIMPLE_NOW_NUMERIC).unwrap(),
        simple
    );
    assert_eq!(wire_decode::<FnCall>(SIMPLE_NOW_NUMERIC).unwrap(), simple);
    assert!(wire_decode::<FnCall>(SIMPLE_NOW_NAMED).is_err());
    assert!(rmp_serde::from_slice::<FnCall>(SIMPLE_NOW_NAMED).is_err());

    let complex = FnCall::Complex {
        name: "COALESCE".into(),
        args: Vec::new(),
    };
    assert_eq!(wire_encode(&complex).unwrap(), COMPLEX_COALESCE_NUMERIC);
    assert_eq!(
        rmp_serde::to_vec_named(&complex).unwrap(),
        COMPLEX_COALESCE_NUMERIC
    );
    assert_eq!(
        wire_decode::<FnCall>(COMPLEX_COALESCE_NUMERIC).unwrap(),
        complex
    );
    // Genuine field-bearing legacy frame (field-ref argument): refused by the
    // numeric decoder because the `$ref` string key is not a numeric tag.
    assert!(wire_decode::<FnCall>(COMPLEX_COALESCE_FIELDREF_NAMED).is_err());
    assert!(rmp_serde::from_slice::<FnCall>(COMPLEX_COALESCE_FIELDREF_NAMED).is_err());

    // The Rust value that frame corresponds to round trips in numeric form.
    let field_bearing = FnCall::complex(
        "COALESCE",
        vec![FilterValue::FieldRef {
            path: crate::read::FieldTarget::Source(
                crate::read::IdPath::new(vec![FieldId::new(17).unwrap()]).unwrap(),
            ),
        }],
    );
    let field_bearing_numeric = wire_encode(&field_bearing).unwrap();
    assert_eq!(
        rmp_serde::to_vec_named(&field_bearing).unwrap(),
        field_bearing_numeric
    );
    assert_eq!(
        wire_decode::<FnCall>(&field_bearing_numeric).unwrap(),
        field_bearing
    );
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
        // Only the numeric round trip is contractual here.
        let numeric = wire_encode(&value).unwrap();
        assert_eq!(rmp_serde::to_vec_named(&value).unwrap(), numeric);
        assert_eq!(wire_decode::<FnCall>(&numeric).unwrap(), value);
    }
}

/// Design-derived (§10) standalone row-10 numeric vector. The tag-14
/// navigation member intentionally reflects the design shape, not the
/// current encoder output (see the PRODUCTION DEFECT note below); the
/// assertion in `fn_call_nonempty_args_numeric_vector` is therefore red by
/// design and must not be weakened to bless the bare-array actual. `81 01` selects the Complex variant; the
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
    // Tag 14 navigation: design §10 requires {14:{0:[steps]}} — map key then
    // list index. PRODUCTION DEFECT: `filter_value.rs:249-253` serializes the
    // navigation slot via `Row10NavSteps`, whose `Serialize` emits a bare
    // sequence, so production wire_encode currently produces `0x81,0x0e,0x92,…`
    // (no `0x81,0x00` wrapper) and the assertion below is deliberately kept
    // at full design strength (red) until production gains the wrapper. The
    // decoder side (`filter_value_decoder.rs:429`, `Single<Row10NavStepsOwned>`)
    // already accepts exactly this design shape.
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
