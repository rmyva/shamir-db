use crate::read::AggregateField;
use crate::wire::codec::tests::derive::typed_error_contract;
use crate::wire::codec::{wire_decode, wire_encode};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
enum AggregateFieldTwin {
    Field(Vec<String>),
    All,
}

#[test]
fn aggregate_field_has_exact_named_and_numeric_bytes() {
    let cases = [
        (
            AggregateField::Field(vec!["x".into()]),
            AggregateFieldTwin::Field(vec!["x".into()]),
            &[0x91, 0xa1, b'x'][..],
            &[0x81, 0x00, 0x91, 0xa1, b'x'][..],
        ),
        (
            AggregateField::All,
            AggregateFieldTwin::All,
            &[0xc0][..],
            &[0x01][..],
        ),
        (
            AggregateField::Field(Vec::new()),
            AggregateFieldTwin::Field(Vec::new()),
            &[0x90][..],
            &[0x81, 0x00, 0x90][..],
        ),
    ];

    for (value, twin, named_golden, numeric_golden) in cases {
        let named = rmp_serde::to_vec_named(&value).unwrap();
        assert_eq!(named, named_golden);
        assert_eq!(named, rmp_serde::to_vec_named(&twin).unwrap());
        assert_eq!(
            rmp_serde::from_slice::<AggregateField>(&named).unwrap(),
            value
        );
        assert_eq!(wire_encode(&value).unwrap(), numeric_golden);
        assert_eq!(
            wire_decode::<AggregateField>(numeric_golden).unwrap(),
            value
        );
    }
}

fn assert_error(bytes: &[u8], expected: typed_error_contract::Expected) {
    let error =
        wire_decode::<AggregateField>(bytes).expect_err("invalid bytes unexpectedly decoded");
    assert!(
        typed_error_contract::matches(&error, expected),
        "{bytes:02x?} gave {error:?}, expected {expected:?}"
    );
}

#[test]
fn aggregate_field_has_handwritten_typed_error_cases() {
    // The shared helper assumes unit id 0 and payload id 1; AggregateField has payload id 0 and unit id 1.
    assert_error(
        &[0x81, 0x02, 0xc0],
        typed_error_contract::Expected::InvalidIdentifier,
    );
    assert_error(&[0x80], typed_error_contract::Expected::InvalidShape);
    assert_error(&[0xc0], typed_error_contract::Expected::InvalidShape);
    assert_error(
        &[0x81, 0xa1, b'x', 0xc0],
        typed_error_contract::Expected::InvalidIdentifier,
    );
    assert_error(
        &[0x81, 0xd0, 0x01, 0xc0],
        typed_error_contract::Expected::InvalidIdentifier,
    );
    assert_error(&[0x00], typed_error_contract::Expected::InvalidShape);
    assert_error(
        &[0x82, 0x00, 0x91, 0xa1, b'x', 0x01, 0xc0],
        typed_error_contract::Expected::MultipleEntries,
    );
    assert_error(
        &[0x81, 0x00, 0xa1, b'x'],
        typed_error_contract::Expected::Decode,
    );
    assert_error(&[0x01, 0xff], typed_error_contract::Expected::Decode);
}
