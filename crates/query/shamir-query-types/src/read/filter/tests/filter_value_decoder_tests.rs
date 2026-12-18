//! Wire-contract and rejection tests for FilterValue decoding.

use crate::filter::{Cond, Filter, FilterExpr, FilterValue, FnCall};
use crate::read::{FieldId, IdPath};
use serde::de::{Deserializer, Visitor};
use serde::Deserialize;
use serde_json::{json, Value};

#[test]
fn marker_wire_shapes_and_round_trips() {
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
    // grammar (see `marker_numeric_wire_shapes`); named/JSON channels refuse
    // it, so it is exercised there and by the refusal test below.
    for (wire, expected) in cases {
        assert_eq!(
            serde_json::from_value::<FilterValue>(wire.clone()).unwrap(),
            expected
        );
        let bytes = rmp_serde::to_vec_named(&wire).unwrap();
        let buffered: shamir_types::types::value::QueryValue =
            rmp_serde::from_slice(&bytes).unwrap();
        assert_eq!(
            FilterValue::try_from_query_value_ref(&buffered).unwrap(),
            expected
        );
        assert_eq!(serde_json::to_value(&expected).unwrap(), wire);
        assert_eq!(
            serde_json::from_str::<FilterValue>(&serde_json::to_string(&expected).unwrap())
                .unwrap(),
            expected
        );
        // The numeric-only wire round-trips marker maps; the named
        // MessagePack channel stays available for marker-only literals.
        let numeric = crate::wire::codec::wire_encode(&expected).unwrap();
        assert_eq!(
            crate::wire::codec::wire_decode::<FilterValue>(&numeric).unwrap(),
            expected
        );
        assert_eq!(
            rmp_serde::from_slice::<FilterValue>(&rmp_serde::to_vec_named(&expected).unwrap())
                .unwrap(),
            expected
        );
    }
}

/// Numeric wire shapes for the marker payloads (§4/§10 slot table), and the
/// named-form refusal for the `Filter`-carrying `$cond` marker.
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
            crate::wire::codec::wire_decode::<FilterValue>(expected_bytes).unwrap(),
            value
        );
        if matches!(value, FilterValue::Cond { .. }) {
            assert!(rmp_serde::to_vec_named(&value).is_err());
        }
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
    assert!(serde_json::to_value(FilterValue::query_ref(crate::read::OpSlot(1))).is_err());
    assert!(serde_json::to_value(FilterValue::Param {
        slot: crate::read::BindingSlot(1),
    })
    .is_err());
}

/// Obsolete named-form marker serialization is refused; the numeric wire
/// bytes are covered by `marker_numeric_wire_shapes`.
#[test]
fn named_messagepack_marker_serialization_is_refused_for_filter_carriers() {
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
    let error = rmp_serde::to_vec_named(&cond).unwrap_err().to_string();
    assert!(
        error.contains("Filter requires numeric wire encoding"),
        "{error}"
    );
    let bytes = rmp_serde::to_vec_named(&serde_json::json!({
        "$cond": {
            "if": {"op": "eq", "field": [8], "value": 1},
            "then": true,
            "else": false
        }
    }))
    .unwrap();
    let error = rmp_serde::from_slice::<FilterValue>(&bytes)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("Filter requires numeric wire encoding"),
        "{error}"
    );
}

#[test]
fn named_field_refs_are_refused_for_text_and_map_paths() {
    for input in [r#"{"$ref":["a","b"]}"#, r#"{"$ref":{"a":1}}"#] {
        assert!(
            serde_json::from_str::<FilterValue>(input).is_err(),
            "accepted named field reference: {input}"
        );
    }
    let path = IdPath::new(vec![FieldId::new(8).unwrap()]).unwrap();
    assert!(
        serde_json::to_value(FilterValue::field_ref(crate::read::FieldTarget::Source(
            path
        )))
        .is_err()
    );
}

#[test]
fn literals_and_binary_preserve_wire_types() {
    for value in [
        FilterValue::Null,
        FilterValue::Bool(true),
        FilterValue::Int(-9),
        FilterValue::Float(1.5),
        FilterValue::String("text".into()),
        FilterValue::Array(vec![FilterValue::Int(1), FilterValue::Bool(false)]),
    ] {
        assert_eq!(
            serde_json::from_str::<FilterValue>(&serde_json::to_string(&value).unwrap()).unwrap(),
            value
        );
        assert_eq!(
            rmp_serde::from_slice::<FilterValue>(&rmp_serde::to_vec_named(&value).unwrap())
                .unwrap(),
            value
        );
    }
    let value = FilterValue::Binary(vec![1, 2, 3]);
    assert_eq!(
        rmp_serde::from_slice::<FilterValue>(&rmp_serde::to_vec_named(&value).unwrap()).unwrap(),
        value
    );
    // JSON represents bytes as an array, not a distinct binary wire type.
    assert_eq!(
        serde_json::from_str::<FilterValue>(&serde_json::to_string(&value).unwrap()).unwrap(),
        FilterValue::Array(vec![1.into(), 2.into(), 3.into()])
    );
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
    // Only i64-range unsigned values remain integers on the wire; larger
    // unsigned magnitudes must travel as decimal strings (JSON channel) and
    // are refused as raw msgpack integers.
    assert_eq!(
        serde_json::from_str::<FilterValue>(&i64::MAX.to_string()).unwrap(),
        FilterValue::Int(i64::MAX)
    );
    for number in [i64::MAX as u64 + 1, u64::MAX] {
        assert_eq!(
            serde_json::from_str::<FilterValue>(&format!("\"{number}\"")).unwrap(),
            FilterValue::String(number.to_string())
        );
    }
    for number in [i64::MAX as u64 + 1, u64::MAX] {
        let bytes = rmp_serde::to_vec(&number).unwrap();
        let error = rmp_serde::from_slice::<FilterValue>(&bytes)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("exceeds signed 64-bit range"),
            "{}: {}",
            number,
            error
        );
    }
}

#[test]
fn rejects_ambiguous_or_invalid_marker_maps() {
    // The first two cases exposed discriminator fallback before this fix.
    // The empty map was already rejected; it remains a rejection control.
    let cases = [
        (r#"{"$ref":42,"$query":"q"}"#, "field references"),
        (r#"{"$query":"q","$ref":["x"]}"#, "query references"),
        (r#"{"$ref":["a"],"path":["b"]}"#, "field references"),
        // Well-typed `path` next to a non-query marker must still be refused.
        (r#"{"$ref":["a"],"path":"b"}"#, "field references"),
        (r#"{"$param":"x","path":"b"}"#, "parameter references"),
        (r#"{"$ref":["a"],"path":null}"#, "field references"),
        (r#"{"$query":"q","extra":1}"#, "query references"),
        (r#"{}"#, "discriminator"),
        (r#"{"path":null}"#, "path"),
        (r#"{"$param":1}"#, "parameter references"),
        (r#"{"$ref":42}"#, "field references"),
        (r#"{"$query":42}"#, "query references"),
        (r#"{"$fn":42}"#, "$fn"),
        (r#"{"$expr":42}"#, "$expr"),
        (r#"{"$cond":42}"#, "$cond"),
        (r#"{"$unknown":1}"#, "$unknown"),
        (r#"{"$query":"a","$query":"b"}"#, "query references"),
        (r#"{"path":null,"path":null,"$query":"q"}"#, "path"),
    ];
    for (input, key) in cases {
        let error = serde_json::from_str::<FilterValue>(input)
            .unwrap_err()
            .to_string();
        assert!(error.contains(key), "{input}: {error}");
        // Preserve duplicate keys for JSON above; other cases also exercise MessagePack maps.
        if !input.contains("\"$query\":\"a\",\"$query\"")
            && !input.contains("\"path\":null,\"path\"")
        {
            let wire: Value = serde_json::from_str(input).unwrap();
            let bytes = rmp_serde::to_vec_named(&wire).unwrap();
            assert!(
                rmp_serde::from_slice::<FilterValue>(&bytes).is_err(),
                "{input}: MessagePack accepted malformed marker map"
            );
        }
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
fn visit_none_callback_decodes_as_null() {
    assert_eq!(
        FilterValue::deserialize(NoneDeserializer).unwrap(),
        FilterValue::Null
    );
}
