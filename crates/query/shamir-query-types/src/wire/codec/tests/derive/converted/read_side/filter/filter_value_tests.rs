use crate::read::filter::{Cond, Filter, FilterExpr, FilterExprOp, FilterValue, FnCall};
use crate::read::{FieldId, FieldTarget, IdPath};
use crate::wire::codec::tests::derive::typed_error_contract;
use crate::wire::codec::{wire_decode, wire_encode};

fn cases() -> Vec<(FilterValue, u8, &'static [u8], &'static [u8])> {
    vec![
        (FilterValue::Null, 0, &[0x00], &[0xc0]),
        (FilterValue::Bool(true), 1, &[0x81, 0x01, 0xc3], &[0xc3]),
        (FilterValue::Int(7), 2, &[0x81, 0x02, 0x07], &[0x07]),
        (
            FilterValue::Float(1.5),
            3,
            &[0x81, 0x03, 0xcb, 0x3f, 0xf8, 0, 0, 0, 0, 0, 0],
            &[0xcb, 0x3f, 0xf8, 0, 0, 0, 0, 0, 0],
        ),
        (
            FilterValue::Binary(vec![1, 2]),
            4,
            &[0x81, 0x04, 0xc4, 0x02, 0x01, 0x02],
            &[0xc4, 0x02, 0x01, 0x02],
        ),
        (
            FilterValue::String("x".into()),
            5,
            &[0x81, 0x05, 0xa1, b'x'],
            &[0xa1, b'x'],
        ),
        (
            FilterValue::Array(vec![FilterValue::Null]),
            6,
            &[0x81, 0x06, 0x91, 0x00],
            &[0x91, 0xc0],
        ),
        (
            FilterValue::QueryRef {
                reference: crate::read::RefStep {
                    op: crate::read::OpSlot(0),
                    steps: Vec::new(),
                },
            },
            8,
            &[0x81, 0x08, 0x82, 0x00, 0x00, 0x01, 0x90],
            &[],
        ),
        (
            FilterValue::FnCall {
                call: FnCall::Simple("NOW".into()),
            },
            9,
            &[0x81, 0x09, 0x81, 0x00, 0x81, 0x00, 0xa3, b'N', b'O', b'W'],
            &[0x81, 0xa3, b'$', b'f', b'n', 0xa3, b'N', b'O', b'W'],
        ),
        (
            FilterValue::Expr {
                expr: FilterExpr::new(FilterExprOp::Add, vec![FilterValue::Int(1)]),
            },
            10,
            &[
                0x81, 0x0a, 0x81, 0x00, 0x82, 0x00, 0x00, 0x01, 0x91, 0x81, 0x02, 0x01,
            ],
            &[
                0x81, 0xa5, b'$', b'e', b'x', b'p', b'r', 0x82, 0xa2, b'o', b'p', 0xa3, b'a', b'd',
                b'd', 0xa4, b'a', b'r', b'g', b's', 0x91, 0x01,
            ],
        ),
        (
            FilterValue::Cond {
                cond: Box::new(Cond::new(
                    Filter::IsNull {
                        field: crate::read::FieldTarget::Source(
                            IdPath::new(vec![FieldId::new(17).unwrap()]).unwrap(),
                        ),
                    },
                    FilterValue::String("yes".into()),
                    FilterValue::Null,
                )),
            },
            11,
            &[
                0x81, 0x0b, 0x81, 0x00, 0x83, 0x00, 0x81, 0x09, 0x81, 0x00, 0x91, 0x11, 0x01, 0x81,
                0x05, 0xa3, b'y', b'e', b's', 0x02, 0x00,
            ],
            &[
                0x81, 0xa5, b'$', b'c', b'o', b'n', b'd', 0x83, 0xa2, b'i', b'f', 0x82, 0xa2, b'o',
                b'p', 0xa7, b'i', b's', b'_', b'n', b'u', b'l', b'l', 0xa5, b'f', b'i', b'e', b'l',
                b'd', 0x91, 0x11, 0xa4, b't', b'h', b'e', b'n', 0xa3, b'y', b'e', b's', 0xa4, b'e',
                b'l', b's', b'e', 0xc0,
            ],
        ),
        (
            FilterValue::Param {
                slot: crate::read::BindingSlot(1),
            },
            12,
            &[0x81, 0x0c, 0x81, 0x00, 0x01],
            &[],
        ),
        (
            FilterValue::LiteralKey {
                key: FieldId::new(17).unwrap(),
            },
            13,
            &[0x81, 0x0d, 0x81, 0x00, 0x11],
            &[],
        ),
        (
            FilterValue::Navigation {
                steps: vec![crate::read::NavStep::Field(FieldId::new(17).unwrap())],
            },
            14,
            // §10 design oracle: Navigation payload is the member-0-wrapped
            // step table {0: [{0: field-id}]}. PRODUCTION MISMATCH: the
            // encoder (`read/filter/filter_value.rs:249-253`, `Row10NavSteps`)
            // omits the member-0 wrapper and emits `81 0e 91 ...` (bare step
            // array), so the numeric `wire_encode` oracle assertions fail
            // until production is fixed. Both consuming oracles
            // (`all_filter_value_ids_round_trip_and_preserve_numeric_bytes`
            // and `every_filter_value_marker_has_complete_numeric_bytes`)
            // intentionally keep the design-derived bytes unchanged.
            &[0x81, 0x0e, 0x81, 0x00, 0x91, 0x81, 0x00, 0x11],
            &[],
        ),
        (
            FilterValue::LiteralDocument {
                value: Box::new(crate::ops::write::DVal::Int(1)),
            },
            15,
            &[0x81, 0x0f, 0x81, 0x00, 0x01],
            &[],
        ),
    ]
}

#[test]
fn all_filter_value_ids_round_trip_and_preserve_numeric_bytes() {
    let cases = cases();
    assert_eq!(cases.len(), 15);
    for (value, id, numeric_golden, named_golden) in cases {
        let numeric = wire_encode(&value).unwrap();
        assert_eq!(numeric, numeric_golden, "FilterValue id {id}");
        if id == 0 {
            assert_eq!(numeric.as_slice(), &[0x00]);
        } else {
            assert_eq!(&numeric[..2], &[0x81, id]);
        }
        assert_eq!(wire_decode::<FilterValue>(numeric_golden).unwrap(), value);
        let named = rmp_serde::to_vec_named(&value);
        if matches!(id, 8 | 11 | 12 | 13 | 14 | 15) {
            assert!(
                named.is_err(),
                "wire-only FilterValue variant must refuse named codec"
            );
        } else {
            let named = named.unwrap();
            assert_eq!(named, named_golden, "named FilterValue id {id}");
            let named_round_trip = rmp_serde::from_slice::<FilterValue>(&named).unwrap();
            assert_eq!(named_round_trip, value);
            assert_eq!(rmp_serde::to_vec_named(&named_round_trip).unwrap(), named);
        }
    }
    assert!(!crate::wire::codec::is_wire_mode());
}

#[test]
fn filter_value_cond_round_trips_in_numeric_mode() {
    let value = FilterValue::Cond {
        cond: Box::new(Cond::new(
            Filter::IsNull {
                field: crate::read::FieldTarget::Source(
                    IdPath::new(vec![FieldId::new(17).unwrap()]).unwrap(),
                ),
            },
            FilterValue::String("yes".into()),
            FilterValue::Null,
        )),
    };
    let numeric = wire_encode(&value).unwrap();
    assert_eq!(wire_decode::<FilterValue>(&numeric).unwrap(), value);
    assert!(!crate::wire::codec::is_wire_mode());
}

#[test]
fn filter_value_field_ref_uses_numeric_tag_seven_and_refuses_named_codec() {
    let value = FilterValue::FieldRef {
        path: FieldTarget::Source(IdPath::new(vec![FieldId::new(17).unwrap()]).unwrap()),
    };
    const NUMERIC: &[u8] = &[0x81, 0x07, 0x81, 0x00, 0x91, 0x11];
    assert_eq!(wire_encode(&value).unwrap(), NUMERIC);
    assert_eq!(wire_decode::<FilterValue>(NUMERIC).unwrap(), value);
    assert!(rmp_serde::to_vec_named(&value).is_err());
    let named_path = &[0x91, 0xa1, b'x'];
    assert!(wire_decode::<FilterValue>(named_path).is_err());
    assert!(!crate::wire::codec::is_wire_mode());
}

#[test]
fn filter_value_binary_uses_bin_marker_and_rejects_integer_array() {
    let binary = FilterValue::Binary(vec![0x01, 0x02]);
    const BIN: &[u8] = &[0x81, 0x04, 0xc4, 0x02, 0x01, 0x02];
    assert_eq!(wire_encode(&binary).unwrap(), BIN);
    assert_eq!(wire_decode::<FilterValue>(BIN).unwrap(), binary);
    assert!(wire_decode::<FilterValue>(&[0x81, 0x04, 0x92, 0x01, 0x02]).is_err());
    assert!(!crate::wire::codec::is_wire_mode());
}

#[test]
fn filter_value_uses_shared_typed_error_contract() {
    // FilterValue's wire visitor rejects map key 0 outright (id 0 is the bare-nil
    // Null variant), so the shared malformed map-form Null probe
    // [82,00,c0,01,c0] yields InvalidShape here, not MultipleEntries; that
    // classification is asserted directly below rather than through the
    // shared CASES expectation. MultipleEntries coverage uses a well-formed
    // numeric one-entry variant map (Bool = {1: true}) plus an extra map
    // entry, which still exercises the MultipleEntries classification for
    // FilterValue.
    let malformed_map_form_null: &[u8] = &[0x82, 0x00, 0xc0, 0x01, 0xc0];
    let null_error = wire_decode::<FilterValue>(malformed_map_form_null)
        .expect_err("malformed map-form Null decoded");
    assert!(
        typed_error_contract::matches(&null_error, typed_error_contract::Expected::InvalidShape),
        "{malformed_map_form_null:02x?}: {null_error:?}, expected InvalidShape"
    );
    let substituted: &[(&[u8], typed_error_contract::Expected)] = &[(
        &[0x82, 0x01, 0xc3, 0x02, 0xc0],
        typed_error_contract::Expected::MultipleEntries,
    )];
    for &(bytes, expected) in substituted {
        let error =
            wire_decode::<FilterValue>(bytes).expect_err("invalid FilterValue frame decoded");
        assert!(
            typed_error_contract::matches(&error, expected),
            "{bytes:02x?}: {error:?}, expected {expected:?}"
        );
    }
    for &(bytes, expected) in typed_error_contract::CASES {
        if bytes == malformed_map_form_null {
            continue;
        }
        let error =
            wire_decode::<FilterValue>(bytes).expect_err("invalid FilterValue frame decoded");
        assert!(
            typed_error_contract::matches(&error, expected),
            "FilterValue: {bytes:02x?}: {error:?}, expected {expected:?}"
        );
    }
    assert!(!crate::wire::codec::is_wire_mode());
}

#[test]
fn every_filter_value_marker_has_complete_numeric_bytes() {
    for (value, id, bytes, _) in cases()
        .into_iter()
        .filter(|(_, id, _, _)| *id >= 7 && *id <= 15)
    {
        assert_eq!(wire_encode(&value).unwrap(), bytes, "marker id {id}");
        assert_eq!(wire_decode::<FilterValue>(bytes).unwrap(), value);
    }
    assert!(!crate::wire::codec::is_wire_mode());
}
