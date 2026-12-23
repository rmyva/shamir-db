use crate::read::filter::{Filter, FilterValue, ValueCompareOp};
use crate::read::{FieldId, IdPath};
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};

fn cases() -> Vec<(Filter, u8, &'static str)> {
    let path = || IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap();
    vec![
        (
            Filter::Eq {
                field: crate::read::FieldTarget::Source(path()),
                value: FilterValue::String("y".into()),
            },
            0,
            "eq",
        ),
        (
            Filter::Ne {
                field: crate::read::FieldTarget::Source(path()),
                value: FilterValue::Int(1),
            },
            1,
            "ne",
        ),
        (
            Filter::Gt {
                field: crate::read::FieldTarget::Source(path()),
                value: FilterValue::Int(2),
            },
            2,
            "gt",
        ),
        (
            Filter::Gte {
                field: crate::read::FieldTarget::Source(path()),
                value: FilterValue::Int(3),
            },
            3,
            "gte",
        ),
        (
            Filter::Lt {
                field: crate::read::FieldTarget::Source(path()),
                value: FilterValue::Int(4),
            },
            4,
            "lt",
        ),
        (
            Filter::Lte {
                field: crate::read::FieldTarget::Source(path()),
                value: FilterValue::Int(5),
            },
            5,
            "lte",
        ),
        (
            Filter::Like {
                field: crate::read::FieldTarget::Source(path()),
                pattern: "p".into(),
            },
            6,
            "like",
        ),
        (
            Filter::ILike {
                field: crate::read::FieldTarget::Source(path()),
                pattern: "p".into(),
            },
            7,
            "i_like",
        ),
        (
            Filter::Regex {
                field: crate::read::FieldTarget::Source(path()),
                pattern: "p".into(),
            },
            8,
            "regex",
        ),
        (
            Filter::IsNull {
                field: crate::read::FieldTarget::Source(path()),
            },
            9,
            "is_null",
        ),
        (
            Filter::IsNotNull {
                field: crate::read::FieldTarget::Source(path()),
            },
            10,
            "is_not_null",
        ),
        (
            Filter::In {
                field: crate::read::FieldTarget::Source(path()),
                values: vec![FilterValue::Int(1)],
            },
            11,
            "in",
        ),
        (
            Filter::NotIn {
                field: crate::read::FieldTarget::Source(path()),
                values: vec![FilterValue::Int(1)],
            },
            12,
            "not_in",
        ),
        (
            Filter::Contains {
                field: crate::read::FieldTarget::Source(path()),
                value: FilterValue::String("v".into()),
            },
            13,
            "contains",
        ),
        (
            Filter::ContainsAny {
                field: crate::read::FieldTarget::Source(path()),
                values: vec![FilterValue::String("v".into())],
            },
            14,
            "contains_any",
        ),
        (
            Filter::ContainsAll {
                field: crate::read::FieldTarget::Source(path()),
                values: vec![FilterValue::String("v".into())],
            },
            15,
            "contains_all",
        ),
        (
            Filter::Between {
                field: crate::read::FieldTarget::Source(path()),
                from: FilterValue::Int(1),
                to: FilterValue::Int(2),
            },
            16,
            "between",
        ),
        (
            Filter::Exists {
                field: crate::read::FieldTarget::Source(path()),
            },
            17,
            "exists",
        ),
        (
            Filter::NotExists {
                field: crate::read::FieldTarget::Source(path()),
            },
            18,
            "not_exists",
        ),
        (
            Filter::And {
                filters: vec![Filter::IsNull {
                    field: crate::read::FieldTarget::Source(path()),
                }],
            },
            19,
            "and",
        ),
        (
            Filter::Or {
                filters: vec![Filter::Exists {
                    field: crate::read::FieldTarget::Source(path()),
                }],
            },
            20,
            "or",
        ),
        (
            Filter::Not {
                filter: Box::new(Filter::IsNull {
                    field: crate::read::FieldTarget::Source(path()),
                }),
            },
            21,
            "not",
        ),
        (
            Filter::FieldEq {
                field: crate::read::FieldTarget::Source(path()),
                value: FilterValue::Bool(true),
            },
            22,
            "field",
        ),
        (
            Filter::ValueCompare {
                left: FilterValue::Int(1),
                cmp: ValueCompareOp::Eq,
                right: FilterValue::Int(2),
            },
            23,
            "value_compare",
        ),
        (
            Filter::Fts {
                field: crate::read::FieldTarget::Source(path()),
                query: "q".into(),
                mode: "and".into(),
                limit: None,
            },
            24,
            "fts",
        ),
        (
            Filter::VectorSimilarity {
                field: crate::read::FieldTarget::Source(path()),
                query: vec![1.0],
                k: 2,
                ef_search: None,
                oversample: None,
            },
            25,
            "vector_similarity",
        ),
        (
            Filter::Computed {
                expr_op: "lower".into(),
                field: crate::read::FieldTarget::Source(path()),
                expr_args: None,
                cmp: "eq".into(),
                value: FilterValue::String("y".into()),
            },
            26,
            "computed",
        ),
    ]
}

const UNKNOWN_EQ_FIELD_PROBE: &[u8] = &[
    0x81, 0x00, // {0: Eq payload}
    0x83, // payload map with three entries — member 2 does not exist for Eq
    0x00, 0x91, 0x01, 0x01, 0x81, 0x05, 0xa1, b'y', 0x02, 0x01,
];

#[test]
fn all_filter_ids_have_numeric_prefix_and_numeric_parity() {
    let cases = cases();
    assert_eq!(cases.len(), 27);
    for (sample, id, name) in cases {
        let numeric = wire_encode(&sample).unwrap();
        assert_eq!(&numeric[..2], &[0x81, id], "variant {id} ({name})");
        let numeric_round_trip = wire_decode::<Filter>(&numeric).unwrap();
        assert_eq!(
            numeric_round_trip, sample,
            "numeric round trip for {id} ({name})"
        );
        assert_eq!(
            rmp_serde::to_vec_named(&sample).unwrap(),
            numeric,
            "direct numeric serialization must equal wire bytes for {id} ({name})"
        );
    }
}

#[test]
fn filter_variants_match_complete_hand_derived_wire_bytes() {
    let path = || IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap();
    let cases: [(Filter, &[u8]); 6] = [
        (
            Filter::Eq {
                field: crate::read::FieldTarget::Source(path()),
                value: FilterValue::String("y".into()),
            },
            &[
                0x81, 0x00, 0x82, 0x00, 0x91, 0x01, 0x01, 0x81, 0x05, 0xa1, b'y',
            ],
        ),
        (
            Filter::And {
                filters: vec![Filter::Or {
                    filters: vec![Filter::Not {
                        filter: Box::new(Filter::IsNull {
                            field: crate::read::FieldTarget::Source(path()),
                        }),
                    }],
                }],
            },
            &[
                0x81, 0x13, 0x81, 0x00, 0x91, 0x81, 0x14, 0x81, 0x00, 0x91, 0x81, 0x15, 0x81, 0x00,
                0x81, 0x09, 0x81, 0x00, 0x91, 0x01,
            ],
        ),
        (
            Filter::Computed {
                expr_op: "lower".into(),
                field: crate::read::FieldTarget::Source(path()),
                expr_args: None,
                cmp: "eq".into(),
                value: FilterValue::String("y".into()),
            },
            &[
                0x81, 0x1a, 0x84, 0x00, 0xa5, b'l', b'o', b'w', b'e', b'r', 0x01, 0x91, 0x01, 0x03,
                0xa2, b'e', b'q', 0x04, 0x81, 0x05, 0xa1, b'y',
            ],
        ),
        (
            Filter::Contains {
                field: crate::read::FieldTarget::Source(path()),
                value: FilterValue::Param {
                    slot: crate::read::BindingSlot(1),
                },
            },
            &[
                0x81, 0x0d, 0x82, 0x00, 0x91, 0x01, 0x01, 0x81, 0x0c, 0x81, 0x00, 0x01,
            ],
        ),
        (
            Filter::Fts {
                field: crate::read::FieldTarget::Source(path()),
                query: "q".into(),
                mode: "and".into(),
                limit: None,
            },
            &[
                0x81, 0x18, 0x83, 0x00, 0x91, 0x01, 0x01, 0xa1, b'q', 0x02, 0xa3, b'a', b'n', b'd',
            ],
        ),
        (
            Filter::Between {
                field: crate::read::FieldTarget::Source(path()),
                from: FilterValue::Int(1),
                to: FilterValue::Int(2),
            },
            &[
                0x81, 0x10, 0x83, 0x00, 0x91, 0x01, 0x01, 0x81, 0x02, 0x01, 0x02, 0x81, 0x02, 0x02,
            ],
        ),
    ];
    for (sample, golden) in cases {
        assert_eq!(wire_encode(&sample).unwrap(), golden);
        assert_eq!(wire_decode::<Filter>(golden).unwrap(), sample);
    }
}

fn assert_filter_error(bytes: &[u8], expected: Expected) {
    let error = wire_decode::<Filter>(bytes).expect_err("invalid Filter bytes decoded");
    assert!(
        typed_error_contract::matches(&error, expected),
        "{bytes:02x?}: {error:?}, expected {expected:?}"
    );
}

#[test]
fn filter_has_filter_specific_typed_error_contract() {
    // Complete valid Filter payloads precede the multi-entry and trailing-byte probes.
    assert_filter_error(
        &[
            0x82, 0x00, 0x82, 0x00, 0x91, 0x01, 0x01, 0x81, 0x05, 0xa1, b'y', 0x01, 0xc0,
        ],
        Expected::MultipleEntries,
    );
    assert_filter_error(
        &[
            0x81, 0x00, 0x82, 0x00, 0x91, 0x01, 0x01, 0x81, 0x05, 0xa1, b'y', 0xff,
        ],
        Expected::Decode,
    );
    assert_filter_error(&[0x81, 0xa1, b'x', 0xc0], Expected::InvalidIdentifier);
    assert_filter_error(&[0xa1, b'x'], Expected::InvalidShape);
    assert_filter_error(&[0x81, 0x00, 0x81, 0x01, 0xc0], Expected::InvalidShape);
    assert_filter_error(
        &[0x81, 0x00, 0x81, 0x00, 0x81, 0x00, 0x91, 0x01],
        Expected::Decode,
    );
    assert_filter_error(
        &[
            0x81, 0xd0, 0x00, 0x82, 0x00, 0x91, 0x01, 0x01, 0x81, 0x05, 0xa1, b'y',
        ],
        Expected::InvalidIdentifier,
    );
    assert_filter_error(&[0x81, 0x63, 0xc0], Expected::InvalidIdentifier);
    assert_filter_error(&[0x80], Expected::InvalidShape);
    assert_filter_error(&[0xc0], Expected::InvalidShape);
    assert_filter_error(&[0x00], Expected::InvalidShape);
    assert_filter_error(&[0x81, 0x01, 0x81, 0x00, 0xa1, b'x'], Expected::Decode);
    // An unknown numeric payload member exercises deny_unknown_fields.
    assert!(wire_decode::<Filter>(UNKNOWN_EQ_FIELD_PROBE).is_err());
    assert!(matches!(
        wire_decode::<Filter>(&[0x81, 0x00, 0x92, 0x90, 0xc0]),
        Err(StrictIdsError::PositionalStruct)
    ));
}

#[test]
fn filter_serializes_field_paths_numerically_and_refuses_named_frames() {
    // Numeric-only Filter serializes identically on every channel.
    let sample = Filter::Eq {
        field: crate::read::FieldTarget::Source(
            IdPath::new(vec![FieldId::new(17).unwrap()]).unwrap(),
        ),
        value: FilterValue::String("y".into()),
    };
    assert_eq!(
        rmp_serde::to_vec_named(&sample).unwrap(),
        wire_encode(&sample).unwrap()
    );
    // The legacy named source-map form is refused by the strict wire decoder.
    assert!(wire_decode::<Filter>(&[
        0x83, 0xa2, b'o', b'p', 0xa2, b'e', b'q', 0xa5, b'f', b'i', b'e', b'l', b'd', 0x91, 0xa1,
        b'x', 0xa5, b'v', b'a', b'l', b'u', b'e', 0x01,
    ])
    .is_err());
}

#[test]
fn filter_exhaustive_variant_match_is_pinned() {
    for (filter, _, _) in cases() {
        let _ = match &filter {
            Filter::Eq { .. } => 0,
            Filter::Ne { .. } => 1,
            Filter::Gt { .. } => 2,
            Filter::Gte { .. } => 3,
            Filter::Lt { .. } => 4,
            Filter::Lte { .. } => 5,
            Filter::Like { .. } => 6,
            Filter::ILike { .. } => 7,
            Filter::Regex { .. } => 8,
            Filter::IsNull { .. } => 9,
            Filter::IsNotNull { .. } => 10,
            Filter::In { .. } => 11,
            Filter::NotIn { .. } => 12,
            Filter::Contains { .. } => 13,
            Filter::ContainsAny { .. } => 14,
            Filter::ContainsAll { .. } => 15,
            Filter::Between { .. } => 16,
            Filter::Exists { .. } => 17,
            Filter::NotExists { .. } => 18,
            Filter::And { .. } => 19,
            Filter::Or { .. } => 20,
            Filter::Not { .. } => 21,
            Filter::FieldEq { .. } => 22,
            Filter::ValueCompare { .. } => 23,
            Filter::Fts { .. } => 24,
            Filter::VectorSimilarity { .. } => 25,
            Filter::Computed { .. } => 26,
        };
    }
}

#[test]
fn filter_validation_rejects_only_one_level_beyond_limit_after_decode() {
    let mut at_limit = Filter::IsNull {
        field: crate::read::FieldTarget::Source(
            IdPath::new(vec![FieldId::new(17).unwrap()]).unwrap(),
        ),
    };
    for _ in 1..crate::read::filter::MAX_FILTER_DEPTH {
        at_limit = Filter::Not {
            filter: Box::new(at_limit),
        };
    }
    let at_bytes = wire_encode(&at_limit).unwrap();
    let decoded_at: Filter = wire_decode(&at_bytes).unwrap();
    assert!(crate::read::filter::check_filter_depth(&decoded_at).is_ok());

    let over_limit = Filter::Not {
        filter: Box::new(at_limit),
    };
    let over_bytes = wire_encode(&over_limit).unwrap();
    let decoded_over: Filter = wire_decode(&over_bytes).unwrap();
    assert!(crate::read::filter::check_filter_depth(&decoded_over).is_err());
}
