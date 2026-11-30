use crate::admin::GroupRef;
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum GroupRefTwin {
    Name { name: String },
    Id { id: u64 },
}

#[test]
fn group_ref_has_exact_named_and_numeric_bytes_for_each_variant() {
    let cases = [
        (
            GroupRef::Name {
                name: "devs".to_string(),
            },
            GroupRefTwin::Name {
                name: "devs".to_string(),
            },
            &[
                0x81, 0xa4, b'n', b'a', b'm', b'e', 0xa4, b'd', b'e', b'v', b's',
            ][..],
            &[0x81, 0x00, 0x81, 0x00, 0xa4, b'd', b'e', b'v', b's'][..],
        ),
        (
            GroupRef::Id { id: 3 },
            GroupRefTwin::Id { id: 3 },
            &[0x81, 0xa2, b'i', b'd', 0x03][..],
            &[0x81, 0x01, 0x81, 0x00, 0x03][..],
        ),
    ];

    for (value, twin, named_golden, numeric_golden) in cases {
        let named = rmp_serde::to_vec_named(&value).unwrap();
        assert_eq!(named, named_golden);
        assert_eq!(named, rmp_serde::to_vec_named(&twin).unwrap());
        assert_eq!(rmp_serde::from_slice::<GroupRef>(&named).unwrap(), value);
        assert_eq!(wire_encode(&value).unwrap(), numeric_golden);
        assert_eq!(wire_decode::<GroupRef>(numeric_golden).unwrap(), value);
    }
}

#[test]
fn group_ref_string_and_id_boundaries_round_trip_on_named_and_numeric_paths() {
    let cases = [
        (
            GroupRef::Name {
                name: String::new(),
            },
            GroupRefTwin::Name {
                name: String::new(),
            },
            &[0x81, 0xa4, b'n', b'a', b'm', b'e', 0xa0][..],
            &[0x81, 0x00, 0x81, 0x00, 0xa0][..],
        ),
        (
            GroupRef::Id { id: 0 },
            GroupRefTwin::Id { id: 0 },
            &[0x81, 0xa2, b'i', b'd', 0x00][..],
            &[0x81, 0x01, 0x81, 0x00, 0x00][..],
        ),
        (
            GroupRef::Id { id: u64::MAX },
            GroupRefTwin::Id { id: u64::MAX },
            &[
                0x81, 0xa2, b'i', b'd', 0xcf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            ][..],
            &[
                0x81, 0x01, 0x81, 0x00, 0xcf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            ][..],
        ),
    ];

    for (value, twin, named_golden, numeric_golden) in cases {
        let named = rmp_serde::to_vec_named(&value).unwrap();
        assert_eq!(named, named_golden);
        assert_eq!(named, rmp_serde::to_vec_named(&twin).unwrap());
        assert_eq!(rmp_serde::from_slice::<GroupRef>(&named).unwrap(), value);

        let numeric = wire_encode(&value).unwrap();
        assert_eq!(numeric, numeric_golden);
        assert_eq!(wire_decode::<GroupRef>(&numeric).unwrap(), value);
    }
}

fn assert_error(bytes: &[u8], expected: Expected) {
    let error = wire_decode::<GroupRef>(bytes).expect_err("invalid bytes unexpectedly decoded");
    assert!(
        typed_error_contract::matches(&error, expected),
        "{bytes:02x?} gave {error:?}, expected {expected:?}"
    );
}

#[test]
fn group_ref_has_handwritten_typed_error_cases() {
    assert_error(&[0x81, 0x02, 0xc0], Expected::InvalidIdentifier);
    assert_error(&[0x80], Expected::InvalidShape);
    assert_error(&[0xc0], Expected::InvalidShape);
    assert_error(&[0x81, 0xa1, b'x', 0xc0], Expected::InvalidIdentifier);
    assert_error(
        &[0x81, 0xd0, 0x00, 0x81, 0x00, 0xa1, b'x'],
        Expected::InvalidIdentifier,
    );
    assert_error(&[0x00], Expected::InvalidShape);
    assert_error(
        &[0x82, 0x00, 0x81, 0x00, 0xa1, b'x', 0x01, 0x81, 0x00, 0x00],
        Expected::MultipleEntries,
    );
    assert_error(&[0x81, 0x00, 0x81, 0x00, 0x03], Expected::Decode);
    assert_error(
        &[0x81, 0x00, 0x81, 0x00, 0xa1, b'x', 0xff],
        Expected::Decode,
    );
}

#[test]
fn group_ref_rejects_unknown_numeric_fields_and_positional_struct_payloads() {
    // Name has field id 0; deny_unknown_fields makes id 1 invalid.
    assert_error(
        &[0x81, 0x00, 0x82, 0x00, 0xa1, b'x', 0x01, 0xc0],
        Expected::Decode,
    );

    assert!(matches!(
        wire_decode::<GroupRef>(&[0x81, 0x00, 0x91, 0xa1, b'x']),
        Err(StrictIdsError::PositionalStruct)
    ));
}
