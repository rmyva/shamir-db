use crate::admin::types::NumDto;
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
enum NumDtoTwin {
    Int(i64),
    F64(f64),
}

#[test]
fn num_dto_has_exact_named_and_numeric_bytes() {
    let cases = [
        (
            NumDto::Int(5),
            NumDtoTwin::Int(5),
            &[0x05][..],
            &[0x81, 0x00, 0x05][..],
        ),
        (
            NumDto::F64(1.5),
            NumDtoTwin::F64(1.5),
            &[0xcb, 0x3f, 0xf8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00][..],
            &[
                0x81, 0x01, 0xcb, 0x3f, 0xf8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            ][..],
        ),
    ];

    for (value, twin, named_golden, numeric_golden) in cases {
        let named = rmp_serde::to_vec_named(&value).unwrap();
        assert_eq!(named, named_golden);
        assert_eq!(named, rmp_serde::to_vec_named(&twin).unwrap());
        assert_eq!(rmp_serde::from_slice::<NumDto>(&named).unwrap(), value);
        assert_eq!(wire_encode(&value).unwrap(), numeric_golden);
        assert_eq!(wire_decode::<NumDto>(numeric_golden).unwrap(), value);
    }

    // The f64 1.5 bytes decode to F64 rather than Int because of ordered untagged variant matching.
    assert_eq!(
        rmp_serde::from_slice::<NumDto>(&[0xcb, 0x3f, 0xf8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,])
            .unwrap(),
        NumDto::F64(1.5)
    );
}

#[test]
fn num_dto_integer_boundaries_round_trip_on_named_and_numeric_paths() {
    for value in [i64::MIN, i64::MAX].map(NumDto::Int) {
        let named = rmp_serde::to_vec_named(&value).unwrap();
        assert_eq!(rmp_serde::from_slice::<NumDto>(&named).unwrap(), value);

        let numeric = wire_encode(&value).unwrap();
        assert_eq!(wire_decode::<NumDto>(&numeric).unwrap(), value);
    }
}

fn assert_error(bytes: &[u8], expected: Expected) {
    let error = wire_decode::<NumDto>(bytes).expect_err("invalid bytes unexpectedly decoded");
    assert!(
        typed_error_contract::matches(&error, expected),
        "{bytes:02x?} gave {error:?}, expected {expected:?}"
    );
}

#[test]
fn num_dto_has_handwritten_typed_error_cases() {
    // NumDto has payload variants at ids 0 and 1, with no unit variant.
    assert_error(&[0x81, 0x02, 0xc0], Expected::InvalidIdentifier);
    assert_error(&[0x80], Expected::InvalidShape);
    assert_error(&[0xc0], Expected::InvalidShape);
    assert_error(&[0x81, 0xa1, b'x', 0xc0], Expected::InvalidIdentifier);
    assert_error(&[0x81, 0xd0, 0x00, 0x05], Expected::InvalidIdentifier);
    assert_error(&[0x00], Expected::InvalidShape);
    assert_error(&[0x82, 0x00, 0x05, 0x01, 0xc0], Expected::MultipleEntries);
    assert_error(&[0x81, 0x00, 0xa1, b'x'], Expected::Decode);
    assert_error(&[0x81, 0x01, 0xa1, b'x'], Expected::Decode);
    assert_error(&[0x81, 0x00, 0x05, 0xff], Expected::Decode);
}
