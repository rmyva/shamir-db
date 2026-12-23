//! Numeric wire-contract and typed-lowering tests for FilterValue decoding.

use crate::filter::{Cond, Filter, FilterExpr, FilterExprOp, FilterValue, FnCall};
use crate::read::{FieldId, FieldTarget, IdPath};
use crate::wire::codec::{wire_decode, wire_encode};
use serde::de::{Deserializer, Visitor};
use serde::Deserialize;
use serde_json::{json, Value};
use shamir_types::mpack;
use shamir_types::types::value::QueryValue;

fn query_value_from_json(wire: &Value) -> QueryValue {
    let bytes = rmp_serde::to_vec_named(wire).unwrap();
    rmp_serde::from_slice(&bytes).unwrap()
}

#[test]
fn marker_maps_lower_via_typed_query_value_route() {
    let cases = vec![
        (
            json!({
                "$fn": "NOW"
            }),
            FilterValue::FnCall {
                call: FnCall::simple("NOW"),
            },
        ),
        (
            json!({
                "$fn": {
                    "name": "F",
                    "args": [1]
                }
            }),
            FilterValue::FnCall {
                call: FnCall::complex("F", vec![FilterValue::Int(1)]),
            },
        ),
        (
            json!({
                "$expr": {
                    "op": "add",
                    "args": [1]
                }
            }),
            FilterValue::Expr {
                expr: FilterExpr::add(vec![FilterValue::Int(1)]),
            },
        ),
    ];
    // The `$cond` marker carries a `Filter`, which admits only the numeric
    // grammar (see `marker_numeric_wire_shapes`); the typed route refuses it.
    for (wire, expected) in cases {
        assert_eq!(
            FilterValue::try_from_query_value_ref(&query_value_from_json(&wire)).unwrap(),
            expected
        );
        // Numeric wire bytes are pinned and round-trip on every channel.
        let numeric = crate::wire::codec::wire_encode(&expected).unwrap();
        assert_eq!(rmp_serde::to_vec_named(&expected).unwrap(), numeric);
        assert_eq!(
            crate::wire::codec::wire_decode::<FilterValue>(&numeric).unwrap(),
            expected
        );
        assert_eq!(
            rmp_serde::from_slice::<FilterValue>(&numeric).unwrap(),
            expected
        );
        // Direct string-key JSON decode is refused by the numeric decoder.
        assert!(serde_json::from_value::<FilterValue>(wire.clone()).is_err());
    }
}

/// Numeric wire shapes for the marker payloads (§4/§10 slot table).
#[test]
fn marker_numeric_wire_shapes() {
    let cases: [(FilterValue, &[u8]); 4] = [
        (
            FilterValue::FnCall {
                call: FnCall::simple("NOW"),
            },
            b"\x81\x09\x81\x00\x81\x00\xa3NOW",
        ),
        (
            FilterValue::FnCall {
                call: FnCall::complex("F", vec![FilterValue::Int(1)]),
            },
            b"\x81\x09\x81\x00\x81\x01\x82\x00\xa1F\x01\x91\x81\x02\x01",
        ),
        (
            FilterValue::Expr {
                expr: FilterExpr::add(vec![FilterValue::Int(1)]),
            },
            b"\x81\x0a\x81\x00\x82\x00\x00\x01\x91\x81\x02\x01",
        ),
        (
            FilterValue::Cond {
                cond: Box::new(Cond::new(
                    Filter::Eq {
                        field: crate::read::FieldTarget::Source(
                            IdPath::new(vec![FieldId::new(8).unwrap()]).unwrap(),
                        ),
                        value: FilterValue::Int(1),
                    },
                    FilterValue::Bool(true),
                    FilterValue::Bool(false),
                )),
            },
            b"\x81\x0b\x81\x00\x83\x00\x81\x00\x82\x00\x91\x08\x01\x81\x02\x01\x01\x81\x01\xc3\x02\x81\x01\xc2",
        ),
    ];
    for (value, expected_bytes) in cases {
        assert_eq!(
            crate::wire::codec::wire_encode(&value).unwrap(),
            expected_bytes
        );
        assert_eq!(
            rmp_serde::to_vec_named(&value).unwrap(),
            expected_bytes,
            "direct numeric serialization must equal wire bytes"
        );
        assert_eq!(
            crate::wire::codec::wire_decode::<FilterValue>(expected_bytes).unwrap(),
            value
        );
    }
}

#[test]
fn named_query_and_parameter_references_are_refused() {
    for input in [
        r#"{"$query":"q"}"#,
        r#"{"$query":"q","path":"x"}"#,
        r#"{"$param":"p"}"#,
    ] {
        assert!(serde_json::from_str::<FilterValue>(input).is_err());
    }
    // Query/parameter references still cannot travel without numeric slots.
    let query_ref = FilterValue::query_ref(crate::read::OpSlot(1));
    let bytes = rmp_serde::to_vec_named(&query_ref).unwrap();
    assert_eq!(bytes, crate::wire::codec::wire_encode(&query_ref).unwrap());
    let param = FilterValue::Param {
        slot: crate::read::BindingSlot(1),
    };
    let bytes = rmp_serde::to_vec_named(&param).unwrap();
    assert_eq!(bytes, crate::wire::codec::wire_encode(&param).unwrap());
    // The typed QueryValue route refuses the named markers outright.
    for (value, expected) in [
        (
            mpack!({ "$query": "x" }),
            "named query references are local-only",
        ),
        (
            mpack!({ "$param": "x" }),
            "named parameter references are local-only",
        ),
    ] {
        let error = FilterValue::try_from_query_value(value)
            .unwrap_err()
            .to_string();
        assert!(error.contains(expected), "{error}");
    }
}

/// Marker carriers serialize numerically on every channel; legacy named
/// MessagePack frames stay refused by the numeric decoder.
#[test]
fn marker_carriers_serialize_numerically_and_refuse_legacy_frames() {
    let cond = FilterValue::Cond {
        cond: Box::new(Cond::new(
            Filter::Eq {
                field: crate::read::FieldTarget::Source(
                    IdPath::new(vec![FieldId::new(8).unwrap()]).unwrap(),
                ),
                value: FilterValue::Int(1),
            },
            FilterValue::Bool(true),
            FilterValue::Bool(false),
        )),
    };
    let numeric = rmp_serde::to_vec_named(&cond).unwrap();
    assert_eq!(numeric, crate::wire::codec::wire_encode(&cond).unwrap());
    let bytes = rmp_serde::to_vec_named(&serde_json::json!({
        "$cond": {
            "if": {"op": "eq", "field": [8], "value": 1},
            "then": true,
            "else": false
        }
    }))
    .unwrap();
    assert!(rmp_serde::from_slice::<FilterValue>(&bytes).is_err());
    assert!(crate::wire::codec::wire_decode::<FilterValue>(&bytes).is_err());
}

#[test]
fn named_field_refs_are_refused_for_text_and_map_paths() {
    for input in [r#"{"$ref":["a","b"]}"#, r#"{"$ref":{"a":1}}"#] {
        assert!(
            serde_json::from_str::<FilterValue>(input).is_err(),
            "accepted named field reference: {input}"
        );
        let wire: Value = serde_json::from_str(input).unwrap();
        let value = query_value_from_json(&wire);
        let error = FilterValue::try_from_query_value_ref(&value)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("field references are not supported"),
            "{error}"
        );
    }
    // FieldRef still refuses marker-map decodes in numeric form.
    assert!(crate::wire::codec::wire_decode::<FilterValue>(&[
        0x81, 0xa4, b'$', b'r', b'e', b'f', 0x91, 0x11
    ])
    .is_err());
}

#[test]
fn literals_preserve_wire_types_on_numeric_channels() {
    for value in [
        FilterValue::Null,
        FilterValue::Bool(true),
        FilterValue::Int(-9),
        FilterValue::Float(1.5),
        FilterValue::String("text".into()),
        FilterValue::Array(vec![FilterValue::Int(1), FilterValue::Bool(false)]),
        FilterValue::Binary(vec![1, 2, 3]),
    ] {
        let numeric = rmp_serde::to_vec_named(&value).unwrap();
        assert_eq!(numeric, crate::wire::codec::wire_encode(&value).unwrap());
        assert_eq!(
            rmp_serde::from_slice::<FilterValue>(&numeric).unwrap(),
            value
        );
        assert_eq!(
            crate::wire::codec::wire_decode::<FilterValue>(&numeric).unwrap(),
            value
        );
    }
}

#[test]
fn named_query_references_are_refused() {
    for input in [
        r#"{"path":"x","$query":"q"}"#,
        r#"{"$query":"q","path":"x"}"#,
        r#"{"path":null,"$query":"q"}"#,
        r#"{"$query":"q","path":null}"#,
    ] {
        assert!(serde_json::from_str::<FilterValue>(input).is_err());
        let wire: Value = serde_json::from_str(input).unwrap();
        let bytes = rmp_serde::to_vec_named(&wire).unwrap();
        assert!(rmp_serde::from_slice::<FilterValue>(&bytes).is_err());
    }
}

#[test]
fn unsigned_boundaries_remain_exact() {
    // Bare JSON scalars are no longer a FilterValue channel: the numeric
    // decoder refuses them. Decimal-string / large-value carriers now come
    // from typed QueryValue lowering (see filter_value_conv_tests.rs).
    assert!(serde_json::from_str::<FilterValue>(&i64::MAX.to_string()).is_err());
    for number in [i64::MAX as u64 + 1, u64::MAX] {
        assert!(serde_json::from_str::<FilterValue>(&format!("\"{number}\"")).is_err());
    }
    // Raw MessagePack integers are no longer admitted on the numeric wire:
    // a top-level raw u64::MAX is an invalid identifier.
    let bytes = [0xcf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff];
    let error = rmp_serde::from_slice::<FilterValue>(&bytes)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("EXTERNAL_ENUM_INVALID_IDENTIFIER"),
        "{error}"
    );
    // The same magnitude nested inside an array element is refused too.
    let mut nested = vec![0x81, 0x06, 0x91];
    nested.extend_from_slice(&bytes);
    let error = rmp_serde::from_slice::<FilterValue>(&nested)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("EXTERNAL_ENUM_INVALID_IDENTIFIER"),
        "{error}"
    );
    // In-range integers travel as tagged numeric payloads, not raw scalars.
    let int = FilterValue::Int(i64::MAX);
    let tagged = [
        0x81, 0x02, 0xcf, 0x7f, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    ];
    assert_eq!(rmp_serde::to_vec_named(&int).unwrap(), tagged);
    assert_eq!(rmp_serde::from_slice::<FilterValue>(&tagged).unwrap(), int);
}

#[test]
fn rejects_ambiguous_or_invalid_marker_maps() {
    // The typed QueryValue route preserves the historical diagnostics;
    // the numeric decoder refuses the same shapes outright.
    let cases = [
        // Two refused markers: the first key in map order names the error.
        (r#"{"$ref":42,"$query":"q"}"#, "references"),
        (r#"{"$query":"q","$ref":["x"]}"#, "query references"),
        (r#"{"$ref":["a"],"path":["b"]}"#, "field references"),
        // Well-typed `path` next to a non-query marker must still be refused.
        (r#"{"$ref":["a"],"path":"b"}"#, "field references"),
        (r#"{"$param":"x","path":"b"}"#, "parameter references"),
        (r#"{"$ref":["a"],"path":null}"#, "field references"),
        (r#"{"$query":"q","extra":1}"#, "query references"),
        (r#"{}"#, "discriminator"),
        (r#"{"path":null}"#, "unexpected key path"),
        (r#"{"$param":1}"#, "parameter references"),
        (r#"{"$ref":42}"#, "field references"),
        (r#"{"$query":42}"#, "query references"),
        (r#"{"$fn":42}"#, "invalid $fn"),
        (r#"{"$expr":42}"#, "invalid $expr"),
        (r#"{"$cond":42}"#, "invalid $cond"),
        (r#"{"$unknown":1}"#, "unexpected key $unknown"),
    ];
    for (input, key) in cases {
        let wire: Value = serde_json::from_str(input).unwrap();
        let value = query_value_from_json(&wire);
        let error = FilterValue::try_from_query_value_ref(&value)
            .unwrap_err()
            .to_string();
        assert!(error.contains(key), "{input}: {error}");
        // The numeric decoder refuses the same frames on every channel.
        assert!(
            serde_json::from_str::<FilterValue>(input).is_err(),
            "{input}: JSON accepted a malformed marker map"
        );
        let bytes = rmp_serde::to_vec_named(&wire).unwrap();
        assert!(
            rmp_serde::from_slice::<FilterValue>(&bytes).is_err(),
            "{input}: MessagePack accepted a malformed marker map"
        );
    }
    // Duplicate JSON keys are refused by the numeric decoder's multi-entry
    // and unknown-key classifications.
    for input in [
        r#"{"$query":"a","$query":"b"}"#,
        r#"{"path":null,"path":null}"#,
    ] {
        assert!(
            serde_json::from_str::<FilterValue>(input).is_err(),
            "{input}"
        );
    }
}

/// A deserializer whose only callback is `visit_none`, which serde_json and
/// rmp_serde never produce for a bare nil but other formats do.
struct NoneDeserializer;

impl<'de> Deserializer<'de> for NoneDeserializer {
    type Error = serde::de::value::Error;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
        visitor.visit_none()
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf option unit unit_struct newtype_struct seq tuple
        tuple_struct map struct enum identifier ignored_any
    }
}

#[test]
fn visit_none_callback_is_refused_by_the_numeric_decoder() {
    let error = FilterValue::deserialize(NoneDeserializer)
        .expect_err("visit_none must not decode as Null on the numeric wire");
    assert!(
        error.to_string().contains("EXTERNAL_ENUM_INVALID_SHAPE"),
        "{error}"
    );
}

#[test]
fn typed_lowering_refuses_conflicting_and_cond_markers() {
    let conflicting = mpack!({
        "$fn": "NOW",
        "$expr": {"op": "add", "args": []}
    });
    let error = FilterValue::try_from_query_value(conflicting)
        .unwrap_err()
        .to_string();
    assert!(error.contains("conflicting keys $fn and $expr"), "{error}");

    let cond = mpack!({
        "$cond": {"if": {"op": "eq", "field": [1], "value": 1}, "then": 1, "else": 0}
    });
    let error = FilterValue::try_from_query_value(cond)
        .unwrap_err()
        .to_string();
    assert!(error.contains("invalid $cond"), "{error}");
}

fn deep_field() -> FieldTarget {
    FieldTarget::Source(IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap())
}

fn deep_filter_value(levels: usize) -> FilterValue {
    let mut value = FilterValue::Int(1);
    for level in 0..levels {
        value = match level % 4 {
            0 => FilterValue::Cond {
                cond: Box::new(Cond::new(
                    Filter::Eq {
                        field: deep_field(),
                        value,
                    },
                    FilterValue::String(format!("then-{level}")),
                    FilterValue::Null,
                )),
            },
            1 => FilterValue::Expr {
                expr: FilterExpr::new(FilterExprOp::Add, vec![value, FilterValue::Int(1)]),
            },
            2 => FilterValue::FnCall {
                call: FnCall::complex("COALESCE", vec![value, FilterValue::Null]),
            },
            _ => FilterValue::Array(vec![value, FilterValue::Bool(true)]),
        };
    }
    value
}

#[test]
fn deep_filter_and_filter_value_cycles_round_trip_numeric_and_direct_at_depth_six() {
    let value = deep_filter_value(6);
    let wire_bytes = wire_encode(&value).unwrap();
    assert_eq!(rmp_serde::to_vec_named(&value).unwrap(), wire_bytes);
    assert_eq!(wire_decode::<FilterValue>(&wire_bytes).unwrap(), value);
    assert_eq!(
        rmp_serde::from_slice::<FilterValue>(&wire_bytes).unwrap(),
        value
    );

    let filter = Filter::And {
        filters: vec![Filter::Or {
            filters: vec![Filter::Not {
                filter: Box::new(Filter::Eq {
                    field: deep_field(),
                    value,
                }),
            }],
        }],
    };
    let filter_bytes = wire_encode(&filter).unwrap();
    assert_eq!(rmp_serde::to_vec_named(&filter).unwrap(), filter_bytes);
    assert_eq!(wire_decode::<Filter>(&filter_bytes).unwrap(), filter);
    assert_eq!(
        rmp_serde::from_slice::<Filter>(&filter_bytes).unwrap(),
        filter
    );
}
