use crate::ops::write::DVal;
use crate::read::Pagination;
use crate::wire::codec::tests::derive::typed_error_contract::Expected;
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};
use serde::{Deserialize, Serialize};
use shamir_types::types::record_id::RecordId;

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
        key: Vec<DVal>,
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
fn pagination_after_has_exact_numeric_and_named_bytes() {
    // Variant id 2 (After); member ids: key=0, limit=1, after_id=2.
    // after_id encodes as a base58 string (16 zero bytes -> sixteen '1' chars).
    let after_id = RecordId::try_from_bytes(&[0u8; 16]).unwrap();
    let cases: [(Pagination, PaginationTwin, Vec<u8>); 6] = [
        // key=[]; limit/after_id skipped.
        (
            Pagination::after(Vec::new(), None),
            PaginationTwin::After {
                key: Vec::new(),
                limit: None,
                after_id: None,
            },
            vec![0x81, 0x02, 0x81, 0x00, 0x90],
        ),
        // key=[Int(7), Str("x"), Null] — passthrough keeps string keys.
        (
            Pagination::after(
                vec![DVal::Int(7), DVal::String("x".to_owned()), DVal::Null],
                None,
            ),
            PaginationTwin::After {
                key: vec![DVal::Int(7), DVal::String("x".to_owned()), DVal::Null],
                limit: None,
                after_id: None,
            },
            vec![0x81, 0x02, 0x81, 0x00, 0x93, 0x07, 0xa1, b'x', 0xc0],
        ),
        // Same key + limit=Some(5).
        (
            Pagination::after(
                vec![DVal::Int(7), DVal::String("x".to_owned()), DVal::Null],
                Some(5),
            ),
            PaginationTwin::After {
                key: vec![DVal::Int(7), DVal::String("x".to_owned()), DVal::Null],
                limit: Some(5),
                after_id: None,
            },
            vec![
                0x81, 0x02, 0x82, 0x00, 0x93, 0x07, 0xa1, b'x', 0xc0, 0x01, 0x05,
            ],
        ),
        // The brief-required seek tuple [Int(7), Str("x"), Null] + after_id =
        // base58 of 16 zero bytes ("1" x 16).
        // 27 bytes; recount: 81 02 (2) + 82 (1) + [00 + 93 07 a1 x' c0 = 6]
        // + [02 + b0 + sixteen 0x31 = 18].
        (
            Pagination::after_with_id(
                vec![DVal::Int(7), DVal::String("x".to_owned()), DVal::Null],
                None,
                Some(after_id),
            ),
            PaginationTwin::After {
                key: vec![DVal::Int(7), DVal::String("x".to_owned()), DVal::Null],
                limit: None,
                after_id: Some(after_id),
            },
            {
                let mut bytes = vec![
                    0x81, 0x02, 0x82, 0x00, 0x93, 0x07, 0xa1, b'x', 0xc0, 0x02, 0xb0,
                ];
                bytes.extend_from_slice(&[0x31u8; 16]);
                bytes
            },
        ),
        // Minimal seek tuple [Null] with the same tie-breaker.
        // 24 bytes; recount: 81 02 (2) + 82 (1) + [00 + 91 c0 = 3]
        // + [02 + b0 + sixteen 0x31 = 18].
        (
            Pagination::after_with_id(vec![DVal::Null], None, Some(after_id)),
            PaginationTwin::After {
                key: vec![DVal::Null],
                limit: None,
                after_id: Some(after_id),
            },
            {
                let mut bytes = vec![0x81, 0x02, 0x82, 0x00, 0x91, 0xc0, 0x02, 0xb0];
                bytes.extend_from_slice(&[0x31u8; 16]);
                bytes
            },
        ),
        // DVal slot variety: F64, Bin, List, Map (bin field-id key kept).
        (
            Pagination::after(
                vec![
                    DVal::Float(2.0),
                    DVal::Binary(vec![1, 2]),
                    DVal::Array(vec![DVal::Null]),
                    {
                        let mut map = shamir_collections::TMap::default();
                        map.insert(crate::read::FieldId::new(1).unwrap(), DVal::Int(1));
                        DVal::Map(map)
                    },
                ],
                None,
            ),
            PaginationTwin::After {
                key: vec![
                    DVal::Float(2.0),
                    DVal::Binary(vec![1, 2]),
                    DVal::Array(vec![DVal::Null]),
                    {
                        let mut map = shamir_collections::TMap::default();
                        map.insert(crate::read::FieldId::new(1).unwrap(), DVal::Int(1));
                        DVal::Map(map)
                    },
                ],
                limit: None,
                after_id: None,
            },
            vec![
                0x81, 0x02, // After variant: {2: payload}
                0x81, 0x00, // payload {0: key}, key array header next
                0x94, // key array of 4 elements
                0xcb, 0x40, 0, 0, 0, 0, 0, 0, 0, // [0] F64(2.0)
                0xc4, 0x02, 0x01, 0x02, // [1] Bin([1,2])
                0x91, 0xc0, // [2] List([Null])
                0x81, 0xc4, 0x01, 0x01, 0x01, // [3] Map{f1: Int(1)} (bin field-id key)
            ],
        ),
    ];

    for (value, twin, golden) in cases {
        // The named form is refused for `After` (literal DVal tuple keys are
        // numeric-only); the scalar variants keep their named twin oracle.
        if !matches!(value, Pagination::After { .. }) {
            let named = rmp_serde::to_vec_named(&value).unwrap();
            assert_eq!(named, rmp_serde::to_vec_named(&twin).unwrap());
            assert_eq!(rmp_serde::from_slice::<Pagination>(&named).unwrap(), value);
        }
        assert_eq!(wire_encode(&value).unwrap(), golden);
        assert_eq!(wire_decode::<Pagination>(&golden).unwrap(), value);
    }
}

#[test]
fn pagination_after_rejects_unknown_member_and_positional_payload() {
    // Unknown After member id 3 (known ids 0,1,2) is denied.
    assert_error(
        &[0x81, 0x02, 0x82, 0x00, 0x90, 0x03, 0xc0],
        Expected::Decode,
    );
    // Positional array payload is rejected for After too.
    assert!(matches!(
        wire_decode::<Pagination>(&[0x81, 0x02, 0x92, 0x90, 0xc0]),
        Err(StrictIdsError::PositionalStruct)
    ));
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

    // After now HAS successful byte oracles: see
    // `pagination_after_has_exact_numeric_and_named_bytes` (the QueryValue and
    // base58 after_id members round-trip through the passthrough encoder).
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
