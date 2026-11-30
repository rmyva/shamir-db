use crate::read::Pagination;
use crate::wire::codec::tests::derive::typed_error_contract::Expected;
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};
use serde::{Deserialize, Serialize};
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "mode", deny_unknown_fields)]
enum PaginationTwin {
    LimitOffset {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u64>,
        #[serde(default)]
        offset: u64,
    },
    Page {
        page: u64,
        page_size: u64,
    },
    After {
        key: Vec<QueryValue>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u64>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            with = "twin_opt_record_id_base58"
        )]
        after_id: Option<RecordId>,
    },
    None,
}

// The production helper is private to limit.rs; this test-local equivalent lets the twin retain
// the same serde behavior without changing production visibility.
mod twin_opt_record_id_base58 {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use shamir_types::types::record_id::RecordId;

    pub fn serialize<S: Serializer>(
        value: &Option<RecordId>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match value {
            Some(id) => id.to_string().serialize(serializer),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<RecordId>, D::Error> {
        let value = Option::<String>::deserialize(deserializer)?;
        match value {
            Some(text) => text
                .parse::<RecordId>()
                .map(Some)
                .map_err(serde::de::Error::custom),
            None => Ok(None),
        }
    }
}

#[test]
fn pagination_supported_variants_have_exact_numeric_and_named_bytes() {
    const MAX: u64 = u64::MAX;
    let cases: [(Pagination, PaginationTwin, Vec<u8>); 6] = [
        (
            Pagination::LimitOffset {
                limit: None,
                offset: 0,
            },
            PaginationTwin::LimitOffset {
                limit: None,
                offset: 0,
            },
            vec![0x81, 0x00, 0x81, 0x01, 0x00],
        ),
        (
            Pagination::LimitOffset {
                limit: Some(0),
                offset: MAX,
            },
            PaginationTwin::LimitOffset {
                limit: Some(0),
                offset: MAX,
            },
            vec![
                0x81, 0x00, 0x82, 0x00, 0x00, 0x01, 0xcf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
                0xff,
            ],
        ),
        (
            Pagination::LimitOffset {
                limit: Some(MAX),
                offset: 0,
            },
            PaginationTwin::LimitOffset {
                limit: Some(MAX),
                offset: 0,
            },
            vec![
                0x81, 0x00, 0x82, 0x00, 0xcf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01,
                0x00,
            ],
        ),
        (
            Pagination::Page {
                page: 0,
                page_size: MAX,
            },
            PaginationTwin::Page {
                page: 0,
                page_size: MAX,
            },
            vec![
                0x81, 0x01, 0x82, 0x00, 0x00, 0x01, 0xcf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
                0xff,
            ],
        ),
        (
            Pagination::Page {
                page: MAX,
                page_size: 0,
            },
            PaginationTwin::Page {
                page: MAX,
                page_size: 0,
            },
            vec![
                0x81, 0x01, 0x82, 0x00, 0xcf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01,
                0x00,
            ],
        ),
        (Pagination::None, PaginationTwin::None, vec![0x03]),
    ];

    for (value, twin, golden) in cases {
        let named = rmp_serde::to_vec_named(&value).unwrap();
        assert_eq!(named, rmp_serde::to_vec_named(&twin).unwrap());
        assert_eq!(rmp_serde::from_slice::<Pagination>(&named).unwrap(), value);
        assert_eq!(wire_encode(&value).unwrap(), golden);
        assert_eq!(wire_decode::<Pagination>(&golden).unwrap(), value);
    }

    // Literal named bytes for the internally tagged unit variant.
    assert_eq!(
        rmp_serde::to_vec_named(&Pagination::None).unwrap(),
        [0x81, 0xa4, b'm', b'o', b'd', b'e', 0xa4, b'N', b'o', b'n', b'e']
    );
}

#[test]
fn pagination_default_is_none() {
    assert_eq!(Pagination::default(), Pagination::None);
}

fn assert_error(bytes: &[u8], expected: Expected) {
    let error = wire_decode::<Pagination>(bytes).expect_err("invalid bytes unexpectedly decoded");
    let matches = matches!(
        (&error, expected),
        (
            StrictIdsError::InvalidIdentifier,
            Expected::InvalidIdentifier
        ) | (StrictIdsError::InvalidShape, Expected::InvalidShape)
            | (StrictIdsError::MultipleEntries, Expected::MultipleEntries)
            | (StrictIdsError::Decode(_), Expected::Decode)
    );
    assert!(
        matches,
        "{bytes:02x?} gave {error:?}, expected {expected:?}"
    );
}

#[test]
fn pagination_has_handwritten_typed_error_cases() {
    // The shared typed-error helper assumes unit id 0 and payload id 1; Pagination's unit id is 3.
    assert_error(&[0x81, 0x63, 0xc0], Expected::InvalidIdentifier);
    assert_error(&[0x80], Expected::InvalidShape);
    assert_error(
        &[0x82, 0x00, 0x81, 0x01, 0x00, 0x01, 0xc0],
        Expected::MultipleEntries,
    );
    assert_error(&[0x81, 0x01, 0xa1, b'x'], Expected::Decode);
    assert_error(&[0x03, 0xff], Expected::Decode);
    // A signed marker carrying the valid id 0, a string map key and a bare payload id (LimitOffset).
    assert_error(&[0xd0, 0x00], Expected::InvalidIdentifier);
    assert_error(&[0x81, 0xa1, b'x', 0xc0], Expected::InvalidIdentifier);
    assert_error(&[0x00], Expected::InvalidShape);

    // After is a closed boundary: its Vec<QueryValue> and Option<RecordId> fields are
    // unconverted/non-scalar, so no named/numeric byte or round-trip oracle goes through it.
}

#[test]
fn pagination_deny_unknown_fields_and_positional_payloads() {
    // Unknown payload field id 2 is denied for Page (known ids are 0 and 1).
    assert_error(
        &[0x81, 0x01, 0x83, 0x00, 0x00, 0x01, 0x00, 0x02, 0xc0],
        Expected::Decode,
    );
    // A positional array payload is rejected by strict struct decoding.
    assert!(matches!(
        wire_decode::<Pagination>(&[0x81, 0x01, 0x92, 0x00, 0x00]),
        Err(StrictIdsError::PositionalStruct)
    ));
}
