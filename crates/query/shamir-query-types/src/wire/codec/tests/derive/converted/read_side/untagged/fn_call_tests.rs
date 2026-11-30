use crate::read::filter::{FilterValue, FnCall};
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
enum FnCallTwin {
    Simple(String),
    Complex {
        name: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        args: Vec<FilterValue>,
    },
}

// Hand-authored MessagePack named-Serde goldens.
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
fn fn_call_has_exact_named_and_numeric_bytes_for_each_variant() {
    let simple = FnCall::Simple("NOW".into());
    let simple_twin = FnCallTwin::Simple("NOW".into());
    let simple_named = rmp_serde::to_vec_named(&simple).unwrap();
    assert_eq!(simple_named, SIMPLE_NOW_NAMED);
    assert_eq!(simple_named, rmp_serde::to_vec_named(&simple_twin).unwrap());
    assert_eq!(
        rmp_serde::from_slice::<FnCall>(&simple_named).unwrap(),
        simple
    );
    assert_eq!(wire_encode(&simple).unwrap(), SIMPLE_NOW_NUMERIC);
    assert_eq!(wire_decode::<FnCall>(SIMPLE_NOW_NUMERIC).unwrap(), simple);

    // NONEMPTY args oracle omitted because its FilterValue payload is unconverted; it remains outside this round.
    let complex = FnCall::Complex {
        name: "COALESCE".into(),
        args: Vec::new(),
    };
    let complex_twin = FnCallTwin::Complex {
        name: "COALESCE".into(),
        args: Vec::new(),
    };
    let complex_named = rmp_serde::to_vec_named(&complex).unwrap();
    assert_eq!(complex_named, COMPLEX_COALESCE_NAMED);
    assert_eq!(
        complex_named,
        rmp_serde::to_vec_named(&complex_twin).unwrap()
    );
    assert_eq!(
        rmp_serde::from_slice::<FnCall>(&complex_named).unwrap(),
        complex
    );
    assert_eq!(wire_encode(&complex).unwrap(), COMPLEX_COALESCE_NUMERIC);
    assert_eq!(
        wire_decode::<FnCall>(COMPLEX_COALESCE_NUMERIC).unwrap(),
        complex
    );
}

#[test]
fn fn_call_empty_strings_round_trip_on_named_and_numeric_paths() {
    for (value, twin) in [
        (
            FnCall::Simple(String::new()),
            FnCallTwin::Simple(String::new()),
        ),
        (
            FnCall::Complex {
                name: String::new(),
                args: Vec::new(),
            },
            FnCallTwin::Complex {
                name: String::new(),
                args: Vec::new(),
            },
        ),
    ] {
        let named = rmp_serde::to_vec_named(&value).unwrap();
        assert_eq!(named, rmp_serde::to_vec_named(&twin).unwrap());
        assert_eq!(rmp_serde::from_slice::<FnCall>(&named).unwrap(), value);

        let numeric = wire_encode(&value).unwrap();
        assert_eq!(wire_decode::<FnCall>(&numeric).unwrap(), value);
    }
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
