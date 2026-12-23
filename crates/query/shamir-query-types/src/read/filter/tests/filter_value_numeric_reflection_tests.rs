use crate::filter::{FieldId, FilterValue, FnCall};
use crate::ops::write::operand::DVal;
use crate::read::NavStep;
use crate::wire::codec::{wire_decode, wire_encode};

#[test]
fn numeric_reflection_values_round_trip_with_numeric_shapes() {
    let literal_key = FilterValue::LiteralKey {
        key: FieldId::new(42).unwrap(),
    };
    assert_eq!(wire_encode(&literal_key).unwrap(), b"\x81\x0d\x81\x00\x2a");
    assert_eq!(
        wire_decode::<FilterValue>(b"\x81\x0d\x81\x00\x2a").unwrap(),
        literal_key
    );

    let navigation = FilterValue::Navigation {
        steps: vec![
            NavStep::Field(FieldId::new(8).unwrap()),
            NavStep::IndexFromEnd(-1),
        ],
    };
    assert_eq!(
        wire_encode(&navigation).unwrap(),
        b"\x81\x0e\x81\x00\x92\x81\x00\x08\x81\x01\xff"
    );
    let identity = FilterValue::Navigation { steps: vec![] };
    assert_eq!(wire_encode(&identity).unwrap(), b"\x81\x0e\x81\x00\x90");
    // Design §10 requires tag 14 payload {0: [steps]}. Decode the literal
    // contract bytes independently; the current serializer emits the raw list.
    assert_eq!(
        wire_decode::<FilterValue>(b"\x81\x0e\x81\x00\x92\x81\x00\x08\x81\x01\xff").unwrap(),
        navigation
    );
    assert_eq!(
        wire_decode::<FilterValue>(b"\x81\x0e\x81\x00\x90").unwrap(),
        identity
    );

    let document = FilterValue::LiteralDocument {
        value: Box::new(DVal::Map(
            [(FieldId::new(1).unwrap(), DVal::String("x".into()))]
                .into_iter()
                .collect(),
        )),
    };
    assert_eq!(
        wire_encode(&document).unwrap(),
        b"\x81\x0f\x81\x00\x81\xc4\x01\x01\xa1x"
    );
    assert_eq!(
        wire_decode::<FilterValue>(&wire_encode(&document).unwrap()).unwrap(),
        document
    );

    for value in [literal_key, navigation, identity, document] {
        // Reflection values are numeric-only on every channel: direct
        // serialization must equal the wire bytes.
        let numeric = wire_encode(&value).unwrap();
        assert_eq!(rmp_serde::to_vec_named(&value).unwrap(), numeric);
    }
    for input in [r#"{"$literal_key":42}"#, r#"{"$document":{"x":1}}"#] {
        assert!(
            serde_json::from_str::<FilterValue>(input).is_err(),
            "{input}"
        );
    }
    let fn_args = FilterValue::FnCall {
        call: FnCall::complex(
            "pick",
            vec![FilterValue::Array(vec![FilterValue::LiteralKey {
                key: FieldId::new(2).unwrap(),
            }])],
        ),
    };
    assert_eq!(
        wire_decode::<FilterValue>(&wire_encode(&fn_args).unwrap()).unwrap(),
        fn_args
    );
}

#[test]
fn reflection_values_reject_bad_shapes_and_document_executable_values() {
    for bytes in [
        &b"\x81\x0d\x81\xa1x\x01"[..],
        &b"\x81\x0d\x81\x00\xc0"[..],
        &b"\x81\x0d\x81\x00\x01\x00"[..],
        &b"\x81\x0d\x81\x00\x00"[..],
        &b"\x81\x0e\x81\x01\x91\x81\x02\x01"[..],
        &b"\x81\x0e\x81\x00\x91\x81\x00\x00"[..],
        &b"\x81\x0e\x81\x00\x91\x82\x00\x01\x01"[..],
        &b"\x81\x0f\x81\x00\xc7\x00\x01"[..],
        &b"\x81\x0f\x81\x00\x81\x00\x01"[..],
        &b"\x81\x10\x00"[..],
        &b"\x81\x0d\x81\x00\x2a\x00"[..],
        &b"\x81\x0e\x81\x00\x90\x00"[..],
        &b"\x81\x0f\x81\x00\x81\xc4\x01\x01\xa1x\x00"[..],
    ] {
        assert!(wire_decode::<FilterValue>(bytes).is_err(), "{bytes:?}");
    }

    let executable = FilterValue::LiteralDocument {
        value: Box::new(DVal::Executable(FilterValue::Int(1))),
    };
    assert!(wire_encode(&executable).is_err());
    let reflective = FilterValue::LiteralDocument {
        value: Box::new(DVal::ReflectiveKey {
            scope: 0,
            field: FieldId::new(1).unwrap(),
        }),
    };
    assert!(wire_encode(&reflective).is_err());
}

#[test]
fn function_argument_shapes_are_closed_by_function() {
    let valid = [
        FnCall::complex(
            "pick",
            vec![FilterValue::Array(vec![FilterValue::LiteralKey {
                key: FieldId::new(1).unwrap(),
            }])],
        ),
        FnCall::complex(
            "omit",
            vec![FilterValue::Array(vec![FilterValue::LiteralKey {
                key: FieldId::new(2).unwrap(),
            }])],
        ),
        FnCall::complex(
            "object",
            vec![FilterValue::Array(vec![FilterValue::LiteralKey {
                key: FieldId::new(3).unwrap(),
            }])],
        ),
        FnCall::complex(
            "has_key",
            vec![FilterValue::LiteralKey {
                key: FieldId::new(2).unwrap(),
            }],
        ),
        FnCall::complex("value_nav", vec![FilterValue::Navigation { steps: vec![] }]),
        FnCall::complex("exists", vec![FilterValue::Navigation { steps: vec![] }]),
        FnCall::complex(
            "get_path",
            vec![FilterValue::Array(vec![FilterValue::LiteralKey {
                key: FieldId::new(3).unwrap(),
            }])],
        ),
        FnCall::complex("get_path", vec![FilterValue::Array(vec![])]),
        FnCall::complex("get_path", vec![FilterValue::Navigation { steps: vec![] }]),
    ];
    for call in valid {
        wire_encode(&FilterValue::FnCall { call }).unwrap();
    }
    for call in [
        FnCall::complex(
            "pick",
            vec![FilterValue::Array(vec![FilterValue::String("x".into())])],
        ),
        FnCall::complex(
            "object",
            vec![FilterValue::Array(vec![FilterValue::String("x".into())])],
        ),
        FnCall::complex(
            "omit",
            vec![FilterValue::Array(vec![FilterValue::String("x".into())])],
        ),
        FnCall::complex("object", vec![]),
        FnCall::complex(
            "omit",
            vec![
                FilterValue::Array(vec![FilterValue::LiteralKey {
                    key: FieldId::new(1).unwrap(),
                }]),
                FilterValue::Array(vec![FilterValue::LiteralKey {
                    key: FieldId::new(2).unwrap(),
                }]),
            ],
        ),
        FnCall::complex(
            "pick",
            vec![
                FilterValue::Array(vec![FilterValue::LiteralKey {
                    key: FieldId::new(1).unwrap(),
                }]),
                FilterValue::Array(vec![FilterValue::LiteralKey {
                    key: FieldId::new(2).unwrap(),
                }]),
            ],
        ),
        FnCall::complex(
            "has_key",
            vec![
                FilterValue::LiteralKey {
                    key: FieldId::new(1).unwrap(),
                },
                FilterValue::LiteralKey {
                    key: FieldId::new(2).unwrap(),
                },
            ],
        ),
        FnCall::complex(
            "has_key",
            vec![FilterValue::Array(vec![FilterValue::LiteralKey {
                key: FieldId::new(1).unwrap(),
            }])],
        ),
        FnCall::complex("value_nav", vec![FilterValue::Array(vec![])]),
        FnCall::complex(
            "value_nav",
            vec![
                FilterValue::Navigation { steps: vec![] },
                FilterValue::Navigation { steps: vec![] },
            ],
        ),
        FnCall::complex(
            "exists",
            vec![FilterValue::LiteralKey {
                key: FieldId::new(1).unwrap(),
            }],
        ),
        FnCall::complex(
            "exists",
            vec![
                FilterValue::Navigation { steps: vec![] },
                FilterValue::Navigation { steps: vec![] },
            ],
        ),
        FnCall::complex(
            "get_path",
            vec![FilterValue::Array(vec![FilterValue::String("x".into())])],
        ),
        FnCall::complex("get_path", vec![]),
        FnCall::complex(
            "get_path",
            vec![FilterValue::LiteralKey {
                key: FieldId::new(1).unwrap(),
            }],
        ),
        FnCall::complex(
            "get_path",
            vec![
                FilterValue::Array(vec![]),
                FilterValue::Navigation { steps: vec![] },
            ],
        ),
    ] {
        assert!(wire_encode(&FilterValue::FnCall { call }).is_err());
    }
}

#[test]
fn row10_navigation_admits_only_field_and_index_steps() {
    use crate::read::{NavStep, OpSlot, OutputSlot};

    // Only field and index steps (including negative-from-end) are permitted.
    let permitted = FilterValue::Navigation {
        steps: vec![
            NavStep::Field(FieldId::new(3).unwrap()),
            NavStep::Index(2),
            NavStep::IndexFromEnd(-1),
        ],
    };
    let bytes = wire_encode(&permitted).unwrap();
    assert_eq!(
        bytes,
        b"\x81\x0e\x81\x00\x93\x81\x00\x03\x81\x01\x02\x81\x01\xff"
    );
    assert_eq!(
        wire_decode::<FilterValue>(b"\x81\x0e\x81\x00\x93\x81\x00\x03\x81\x01\x02\x81\x01\xff")
            .unwrap(),
        permitted
    );

    for step in [
        NavStep::All,
        NavStep::Count,
        NavStep::ProjectedColumn(OutputSlot(0)),
        NavStep::Identity,
        NavStep::NestedResult(OpSlot(0)),
    ] {
        let value = FilterValue::Navigation {
            steps: vec![NavStep::Field(FieldId::new(1).unwrap()), step],
        };
        assert!(wire_encode(&value).is_err(), "{step:?}");
    }

    // Index payload must be an integer.
    assert!(wire_decode::<FilterValue>(b"\x81\x0e\x81\x00\x91\x81\x01\xc0").is_err());
    // Unknown tags, duplicate entries, and positional shapes stay rejected.
    assert!(wire_decode::<FilterValue>(b"\x81\x0e\x81\x00\x91\x81\x02\x01").is_err());
    assert!(wire_decode::<FilterValue>(b"\x81\x0e\x81\x00\x91\x82\x00\x01\x01\x01").is_err());
    assert!(wire_decode::<FilterValue>(b"\x81\x0e\x81\x00\x91\x01").is_err());
}
