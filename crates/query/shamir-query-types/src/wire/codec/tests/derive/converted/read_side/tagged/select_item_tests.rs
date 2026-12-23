use crate::filter::FilterValue;
use crate::read::{AggFunc, AggregateField, FieldId, IdPath, Select, SelectExpr, SelectItem};
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};

fn field_target(id: u64) -> crate::read::FieldTarget {
    crate::read::FieldTarget::Source(IdPath::new(vec![FieldId::new(id).unwrap()]).unwrap())
}

#[test]
fn select_item_supported_variants_have_exact_numeric_bytes() {
    let cases = [
        // All is the bare unit variant id 0, not a one-entry map.
        (SelectItem::All, vec![0x00]),
        (
            SelectItem::Field {
                path: field_target(17),
                alias: crate::read::OutputSlot(0),
            },
            vec![0x81, 0x01, 0x82, 0x00, 0x91, 0x11, 0x01, 0x00],
        ),
        (
            SelectItem::CountAll {
                alias: crate::read::OutputSlot(0),
            },
            vec![0x81, 0x03, 0x81, 0x00, 0x00],
        ),
        (
            SelectItem::Expression {
                expr: SelectExpr::Literal {
                    value: crate::read::SelectExprValue::Int(5),
                },
                alias: crate::read::OutputSlot(0),
            },
            // Variant 6 payload: {0: expr, 1: alias}. The expr is the full
            // SelectExpr literal frame {5: {0: {2: 5}}} — the LiteralPayload
            // value wrapper `{0: ...}` around SelectExprValue is part of the
            // wire frame and must not be omitted.
            vec![
                0x81, 0x06, 0x82, 0x00, 0x81, 0x05, 0x81, 0x00, 0x81, 0x02, 0x05, 0x01, 0x00,
            ],
        ),
    ];
    for (item, golden) in cases {
        assert_eq!(rmp_serde::to_vec_named(&item).unwrap(), golden);
        assert_eq!(wire_encode(&item).unwrap(), golden);
        assert_eq!(wire_decode::<SelectItem>(&golden).unwrap(), item);
    }
}

#[test]
fn select_item_follows_the_shared_typed_error_contract() {
    assert!(matches!(
        wire_decode::<SelectItem>(&[0x81, 0x63, 0xc0]),
        Err(StrictIdsError::Decode(_))
    ));
}

#[test]
fn select_item_aggregate_variants_have_exact_numeric_bytes() {
    let all = AggregateField::All;
    let field = AggregateField::Field(IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap());
    let cases = [
        (
            SelectItem::Aggregate {
                func: AggFunc::Count,
                field: all.clone(),
                input: None,
                alias: crate::read::OutputSlot(0),
                distinct: false,
            },
            vec![
                0x81, 0x02, 0x84, 0x00, 0x00, 0x01, 0x01, 0x03, 0x00, 0x04, 0xc2,
            ],
        ),
        (
            SelectItem::Aggregate {
                func: AggFunc::Sum,
                field: field.clone(),
                input: None,
                alias: crate::read::OutputSlot(0),
                distinct: false,
            },
            vec![
                0x81, 0x02, 0x84, 0x00, 0x01, 0x01, 0x81, 0x00, 0x91, 0x01, 0x03, 0x00, 0x04, 0xc2,
            ],
        ),
        (
            SelectItem::AggregateFn {
                name: "f".into(),
                field: all.clone(),
                input: None,
                args: Vec::new(),
                alias: crate::read::OutputSlot(0),
                distinct: false,
            },
            vec![
                0x81, 0x04, 0x85, 0x00, 0xa1, b'f', 0x01, 0x01, 0x03, 0x90, 0x04, 0x00, 0x05, 0xc2,
            ],
        ),
        (
            SelectItem::AggregateFn {
                name: "f".into(),
                field: all.clone(),
                input: None,
                args: vec![
                    FilterValue::Int(7),
                    FilterValue::FieldRef {
                        path: field_target(17),
                    },
                ],
                alias: crate::read::OutputSlot(0),
                distinct: false,
            },
            vec![
                0x81, 0x04, 0x85, 0x00, 0xa1, b'f', 0x01, 0x01, 0x03, 0x92, 0x81, 0x02, 0x07, 0x81,
                0x07, 0x81, 0x00, 0x91, 0x11, 0x04, 0x00, 0x05, 0xc2,
            ],
        ),
        (
            SelectItem::Function {
                name: "f".into(),
                args: Vec::new(),
                alias: crate::read::OutputSlot(0),
            },
            vec![0x81, 0x05, 0x83, 0x00, 0xa1, b'f', 0x01, 0x90, 0x02, 0x00],
        ),
        (
            SelectItem::Function {
                name: "f".into(),
                args: vec![FilterValue::FieldRef {
                    path: field_target(17),
                }],
                alias: crate::read::OutputSlot(0),
            },
            vec![
                0x81, 0x05, 0x83, 0x00, 0xa1, b'f', 0x01, 0x91, 0x81, 0x07, 0x81, 0x00, 0x91, 0x11,
                0x02, 0x00,
            ],
        ),
    ];
    for (item, golden) in cases {
        assert_eq!(rmp_serde::to_vec_named(&item).unwrap(), golden);
        assert_eq!(wire_encode(&item).unwrap(), golden);
        assert_eq!(wire_decode::<SelectItem>(&golden).unwrap(), item);
    }
}

#[test]
fn select_wrapper_pins_ordinals_and_rejects_all_with_items() {
    let select = Select {
        items: vec![
            SelectItem::Field {
                path: field_target(17),
                alias: crate::read::OutputSlot(0),
            },
            SelectItem::Field {
                path: field_target(18),
                alias: crate::read::OutputSlot(1),
            },
        ],
        distinct: false,
    };
    let golden = [
        0x82, 0x00, 0x92, 0x81, 0x01, 0x82, 0x00, 0x91, 0x11, 0x01, 0x00, 0x81, 0x01, 0x82, 0x00,
        0x91, 0x12, 0x01, 0x01, 0x01, 0xc2,
    ];
    assert_eq!(wire_encode(&select).unwrap(), golden);
    assert_eq!(wire_decode::<Select>(&golden).unwrap(), select);
    assert_eq!(rmp_serde::to_vec_named(&select).unwrap(), golden);

    let wrong_slot = [
        0x81, 0x00, 0x91, 0x81, 0x01, 0x82, 0x00, 0x91, 0x11, 0x01, 0x01,
    ];
    assert!(matches!(
        wire_decode::<Select>(&wrong_slot),
        Err(StrictIdsError::Decode(_))
    ));
    let duplicate_slot = [
        0x81, 0x00, 0x92, 0x81, 0x01, 0x82, 0x00, 0x91, 0x11, 0x01, 0x00, 0x81, 0x01, 0x82, 0x00,
        0x91, 0x12, 0x01, 0x00,
    ];
    assert!(matches!(
        wire_decode::<Select>(&duplicate_slot),
        Err(StrictIdsError::Decode(_))
    ));
    let all_with_item = [
        0x82, 0x00, 0x92, 0x00, 0x81, 0x01, 0x82, 0x00, 0x91, 0x11, 0x01, 0x01, 0x01, 0xc2,
    ];
    assert!(matches!(
        wire_decode::<Select>(&all_with_item),
        Err(StrictIdsError::Decode(_))
    ));
}

#[test]
fn select_item_refuses_missing_or_malformed_alias_and_paths() {
    let missing_alias = [0x81, 0x01, 0x81, 0x00, 0x91, 0x11];
    let string_alias = [0x81, 0x01, 0x82, 0x00, 0x91, 0x11, 0x01, 0xa1, b'x'];
    let unknown_slot = [0x81, 0x01, 0x82, 0x00, 0x91, 0x11, 0x02, 0x00];
    let duplicate_field = [0x81, 0x01, 0x83, 0x00, 0x91, 0x11, 0x01, 0x00, 0x01, 0x00];
    let empty_path = [0x81, 0x01, 0x82, 0x00, 0x90, 0x01, 0x00];
    let malformed_target = [
        0x81, 0x01, 0x82, 0x00, 0x81, 0x07, 0x81, 0x00, 0x91, 0x11, 0x01, 0x00,
    ];
    let trailing = [0x81, 0x01, 0x82, 0x00, 0x91, 0x11, 0x01, 0x00, 0xc0];
    for bytes in [
        missing_alias.as_slice(),
        string_alias.as_slice(),
        unknown_slot.as_slice(),
        duplicate_field.as_slice(),
        empty_path.as_slice(),
        malformed_target.as_slice(),
    ] {
        assert!(
            matches!(
                wire_decode::<SelectItem>(bytes),
                Err(StrictIdsError::Decode(_))
                    | Err(StrictIdsError::InvalidIdentifier)
                    | Err(StrictIdsError::InvalidShape)
            ),
            "accepted malformed bytes {bytes:02x?}"
        );
    }
    // Output slots are unsigned `U` (design §§A, 5/6); a signed marker is not
    // admissible even for a nonnegative payload.
    // PRODUCTION DEFECT: `OutputSlot`'s derived `u64` decode currently accepts
    // a signed int8 marker with a nonnegative payload (`d0 00` decodes as slot
    // 0), so this strong expectation fails against production. The assertion
    // is deliberately kept at full strength (no weakening) as the exposing
    // test; production must gain a strict unsigned slot visitor.
    let signed_alias = [0x81, 0x01, 0x82, 0x00, 0x91, 0x11, 0x01, 0xd0, 0x00];
    assert!(
        matches!(
            wire_decode::<SelectItem>(&signed_alias),
            Err(StrictIdsError::Decode(_))
        ),
        "signed output-slot marker must be refused; production currently accepts it"
    );
    assert!(matches!(
        wire_decode::<SelectItem>(&trailing),
        Err(StrictIdsError::Decode(_))
    ));
    let item = SelectItem::Field {
        path: field_target(17),
        alias: crate::read::OutputSlot(0),
    };
    assert_eq!(
        rmp_serde::to_vec_named(&item).unwrap(),
        wire_encode(&item).unwrap()
    );
    assert!(rmp_serde::from_slice::<SelectItem>(&[
        0x81, 0xa5, b'F', b'i', b'e', b'l', b'd', 0x82, 0xa4, b'p', b'a', b't', b'h', 0x91, 0x11,
        0xa5, b'a', b'l', b'i', b'a', b's', 0x00
    ])
    .is_err());
}

#[test]
fn select_item_aggregate_input_distinguishes_missing_null_and_nil() {
    let absent = [
        0x81, 0x02, 0x84, 0x00, 0x00, 0x01, 0x01, 0x03, 0x00, 0x04, 0xc2,
    ];
    let present_null = [
        0x81, 0x02, 0x85, 0x00, 0x00, 0x01, 0x01, 0x02, 0x00, 0x03, 0x00, 0x04, 0xc2,
    ];
    let present_nil = [
        0x81, 0x02, 0x85, 0x00, 0x00, 0x01, 0x01, 0x02, 0xc0, 0x03, 0x00, 0x04, 0xc2,
    ];
    assert!(matches!(
        wire_decode::<SelectItem>(&absent).unwrap(),
        SelectItem::Aggregate { input: None, .. }
    ));
    let expected = SelectItem::Aggregate {
        func: AggFunc::Count,
        field: AggregateField::All,
        input: Some(FilterValue::Null),
        alias: crate::read::OutputSlot(0),
        distinct: false,
    };
    assert_eq!(wire_decode::<SelectItem>(&present_null).unwrap(), expected);
    assert_eq!(wire_encode(&expected).unwrap(), present_null);
    assert!(matches!(
        wire_decode::<SelectItem>(&present_nil),
        Err(StrictIdsError::InvalidShape)
    ));
}

#[test]
fn select_item_rejects_unknown_and_positional_payloads() {
    let unknown_field = [0x81, 0x01, 0x83, 0x00, 0x91, 0x11, 0x01, 0x00, 0x02, 0xc0];
    assert!(matches!(
        wire_decode::<SelectItem>(&unknown_field),
        Err(StrictIdsError::Decode(_))
    ));
    let positional = [0x81, 0x01, 0x92, 0x91, 0x11, 0x00];
    assert!(matches!(
        wire_decode::<SelectItem>(&positional),
        Err(StrictIdsError::PositionalStruct)
    ));
}

#[test]
fn select_item_aggregate_variants_reject_unknown_and_positional_payloads() {
    for (bytes, variant) in [
        (
            &[
                0x81, 0x02, 0x85, 0x00, 0x00, 0x01, 0x01, 0x03, 0x00, 0x04, 0xc2, 0x05, 0xc0,
            ][..],
            2,
        ),
        (
            &[
                0x81, 0x04, 0x86, 0x00, 0xa1, b'f', 0x01, 0x01, 0x03, 0x90, 0x04, 0x00, 0x05, 0xc2,
                0x06, 0xc0,
            ][..],
            4,
        ),
        (
            &[
                0x81, 0x05, 0x84, 0x00, 0xa1, b'f', 0x01, 0x90, 0x02, 0x00, 0x03, 0xc0,
            ][..],
            5,
        ),
    ] {
        assert!(
            matches!(
                wire_decode::<SelectItem>(bytes),
                Err(StrictIdsError::Decode(_))
            ),
            "variant {variant}"
        );
    }
    for variant in [0x02u8, 0x04, 0x05] {
        assert!(
            matches!(
                wire_decode::<SelectItem>(&[0x81, variant, 0x92, 0x00, 0xc0]),
                Err(StrictIdsError::PositionalStruct)
            ),
            "variant {variant}"
        );
    }
}

#[test]
fn select_item_function_query_ref_argument_round_trips_with_op_slot_bytes() {
    let item = SelectItem::Function {
        name: "f".into(),
        args: vec![
            FilterValue::Int(7),
            FilterValue::QueryRef {
                reference: crate::read::RefStep {
                    op: crate::read::OpSlot(0),
                    steps: Vec::new(),
                },
            },
        ],
        alias: crate::read::OutputSlot(0),
    };
    let bytes = wire_encode(&item).unwrap();
    // query-ref member: variant 8, {0: op slot 0, 1: empty step list}.
    let query_ref = [0x81, 0x08, 0x82, 0x00, 0x00, 0x01, 0x90];
    assert!(bytes
        .windows(query_ref.len())
        .any(|window| window == query_ref));
    assert_eq!(wire_decode::<SelectItem>(&bytes).unwrap(), item);
}
