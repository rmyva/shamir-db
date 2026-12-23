use crate::read::{AggregateField, FieldId, IdPath};
use crate::wire::codec::tests::derive::typed_error_contract;
use crate::wire::codec::{wire_decode, wire_encode};

#[test]
fn aggregate_field_has_exact_numeric_bytes_and_named_refusal() {
    let field = AggregateField::Field(IdPath::new(vec![FieldId::new(2).unwrap()]).unwrap());
    // Field variant golden: fixmap + key 0 + one-element path array [2]. 4 bytes.
    let cases = [
        (field, &[0x81, 0x00, 0x91, 0x02][..]),
        (AggregateField::All, &[0x01][..]),
    ];

    for (value, numeric_golden) in cases {
        assert_eq!(rmp_serde::to_vec_named(&value).unwrap(), numeric_golden);
        assert_eq!(wire_encode(&value).unwrap(), numeric_golden);
        assert_eq!(
            wire_decode::<AggregateField>(numeric_golden).unwrap(),
            value
        );
    }
    // Bare unit variant All encodes as the bare id 1; other bare ids are invalid.
    assert!(rmp_serde::from_slice::<AggregateField>(&[0x81, 0x02]).is_err());
    assert!(rmp_serde::from_slice::<AggregateField>(&[0x02]).is_err());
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
    assert_error(
        &[0x81, 0x02, 0xc0],
        typed_error_contract::Expected::InvalidIdentifier,
    );
    assert_error(&[0x80], typed_error_contract::Expected::InvalidShape);
    // Top-level nil reaches the visitor's unit-value path, classified as Decode.
    assert_error(&[0xc0], typed_error_contract::Expected::Decode);
    assert_error(
        &[0x81, 0xa1, b'x', 0xc0],
        typed_error_contract::Expected::InvalidIdentifier,
    );
    assert_error(
        &[0x81, 0xd0, 0x01, 0xc0],
        typed_error_contract::Expected::InvalidIdentifier,
    );
    // Bare id 0 names a payload variant, so it is rejected as an identifier.
    assert_error(&[0x00], typed_error_contract::Expected::InvalidIdentifier);
    assert_error(
        &[0x82, 0x00, 0x91, 0x02, 0x01, 0xc0],
        typed_error_contract::Expected::MultipleEntries,
    );
    assert_error(
        &[0x81, 0x00, 0x91, 0x02, 0x01, 0xa1, b'x'],
        typed_error_contract::Expected::Decode,
    );
    assert_error(&[0x81, 0x00, 0x90], typed_error_contract::Expected::Decode);
    assert_error(&[0x01, 0xff], typed_error_contract::Expected::Decode);
}
