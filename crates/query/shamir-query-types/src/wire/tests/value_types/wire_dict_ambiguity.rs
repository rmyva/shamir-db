//! Test-only probes for indexed wire ambiguity and buffered filter decoding.
use crate::admin::ResourceRef;
use crate::filter::{FilterExpr, FilterValue};
use serde::de::{Error as _, MapAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;
use std::fmt;

/// Test-only external enum representation: exactly one numeric-index map entry.
#[derive(Debug, Clone, PartialEq)]
struct ExplicitResourceRef {
    variant_index: u32,
    payload: String,
}

impl From<&ResourceRef> for ExplicitResourceRef {
    fn from(value: &ResourceRef) -> Self {
        match value {
            ResourceRef::Database { database } => Self {
                variant_index: 0,
                payload: database.clone(),
            },
            ResourceRef::Function { function } => Self {
                variant_index: 3,
                payload: function.clone(),
            },
            _ => panic!("test form covers Database and Function only"),
        }
    }
}

impl TryFrom<ExplicitResourceRef> for ResourceRef {
    type Error = &'static str;

    fn try_from(value: ExplicitResourceRef) -> Result<Self, Self::Error> {
        match value.variant_index {
            0 => Ok(Self::Database {
                database: value.payload,
            }),
            3 => Ok(Self::Function {
                function: value.payload,
            }),
            _ => Err("unknown ResourceRef variant index"),
        }
    }
}

impl Serialize for ExplicitResourceRef {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(1))?;
        map.serialize_entry(&self.variant_index, &self.payload)?;
        map.end()
    }
}

impl<'de> Deserialize<'de> for ExplicitResourceRef {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ExplicitVisitor;

        impl<'de> Visitor<'de> for ExplicitVisitor {
            type Value = ExplicitResourceRef;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a single-entry numeric-index ResourceRef map")
            }

            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                let (variant_index, payload) = map
                    .next_entry::<u32, String>()?
                    .ok_or_else(|| M::Error::custom("expected one ResourceRef map entry"))?;
                if map.next_entry::<u32, String>()?.is_some() {
                    return Err(M::Error::custom(
                        "expected exactly one ResourceRef map entry",
                    ));
                }
                if !matches!(variant_index, 0 | 3) {
                    return Err(M::Error::custom("unexpected ResourceRef variant index"));
                }
                Ok(ExplicitResourceRef {
                    variant_index,
                    payload,
                })
            }
        }

        deserializer.deserialize_map(ExplicitVisitor)
    }
}

#[test]
fn untagged_resource_refs_alias_but_numeric_map_form_roundtrips() {
    let database = ResourceRef::Database {
        database: "same".to_owned(),
    };
    let function = ResourceRef::Function {
        function: "same".to_owned(),
    };

    assert_eq!(
        super::wire_dict_spike::indexed(&database),
        super::wire_dict_spike::indexed(&function)
    );
    for (source, expected_index) in [(&database, 0), (&function, 3)] {
        let explicit = ExplicitResourceRef::from(source);
        assert_eq!(explicit.variant_index, expected_index);
        let bytes = rmp_serde::to_vec(&explicit).unwrap();
        assert_eq!(
            rmp_serde::from_slice::<ExplicitResourceRef>(&bytes).unwrap(),
            explicit
        );
        assert_eq!(
            ResourceRef::try_from(rmp_serde::from_slice::<ExplicitResourceRef>(&bytes).unwrap())
                .unwrap(),
            *source
        );
    }
    assert!(rmp_serde::from_slice::<ExplicitResourceRef>(&[0x80]).is_err());
    // Two entries are invalid even when both numeric indices are recognized.
    assert!(rmp_serde::from_slice::<ExplicitResourceRef>(&[
        0x82, 0x00, 0xa1, b'a', 0x03, 0xa1, b'b'
    ])
    .is_err());
}

fn query_map(entries: impl IntoIterator<Item = (String, QueryValue)>) -> QueryValue {
    let mut map = new_map();
    for (key, value) in entries {
        map.insert(key, value);
    }
    QueryValue::Map(map)
}

fn direct_expr(op: QueryValue) -> QueryValue {
    query_map([(
        "$expr".to_owned(),
        query_map([
            ("op".to_owned(), op),
            (
                "args".to_owned(),
                QueryValue::List(vec![QueryValue::Int(2), QueryValue::Int(3)]),
            ),
        ]),
    )])
}

#[test]
fn buffered_filter_value_probe_distinguishes_direct_and_untagged_paths() {
    // FnCall is derived #[serde(untagged)]; FilterValue serializes untagged but
    // has a hand-written Deserialize/deserialize_any visitor for marker maps.
    // FilterExpr is an ordinary derived struct and FilterExprOp is an external
    // unit enum with lowercase variant names. Indexed struct fields do not
    // rewrite dynamic "$expr" marker keys consumed by FilterValue's map visitor.
    //
    // BufferedValue::deserialize_enum accepts strings and integer identifiers.
    // However, derived untagged FnCall first buffers private Content; its enum
    // replay accepts strings or one-entry maps, not a bare integer identifier.
    let direct_string =
        FilterValue::try_from_query_value(direct_expr(QueryValue::Str("add".into()))).unwrap();
    assert_eq!(
        direct_string,
        FilterValue::Expr {
            expr: FilterExpr::add(vec![FilterValue::Int(2), FilterValue::Int(3)])
        }
    );
    let direct_numeric = FilterValue::try_from_query_value(direct_expr(QueryValue::Int(0)));
    assert_eq!(direct_numeric, Ok(direct_string.clone()));

    let mut wrapped = new_map();
    wrapped.insert(
        "$fn".to_owned(),
        query_map([
            ("name".to_owned(), QueryValue::Str("F".into())),
            (
                "args".to_owned(),
                QueryValue::List(vec![direct_expr(QueryValue::Int(0))]),
            ),
        ]),
    );
    assert!(FilterValue::try_from_query_value(QueryValue::Map(wrapped)).is_err());

    // A named op in the nested untagged FnCall path remains replayable.
    let mut wrapped_named = new_map();
    wrapped_named.insert(
        "$fn".to_owned(),
        query_map([
            ("name".to_owned(), QueryValue::Str("F".into())),
            (
                "args".to_owned(),
                QueryValue::List(vec![direct_expr(QueryValue::Str("add".into()))]),
            ),
        ]),
    );
    let decoded = FilterValue::try_from_query_value(QueryValue::Map(wrapped_named)).unwrap();
    assert_eq!(
        decoded,
        FilterValue::FnCall {
            call: crate::filter::FnCall::complex("F", vec![direct_string])
        }
    );
}

// Explicit indexed representation for the recursive Complex -> FilterValue ->
// FilterExpr path. The node tags are MessagePack map keys; the expression's
// operator is independently represented by numeric index 0 (Add).
#[derive(Debug, Clone, PartialEq)]
enum NumericFilterNode {
    Int(i64),
    String(String),
    ComplexCall {
        name: String,
        args: Vec<NumericFilterNode>,
    },
    Expr {
        op_index: u32,
        args: Vec<NumericFilterNode>,
    },
}

impl Serialize for NumericFilterNode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(1))?;
        match self {
            Self::Int(value) => map.serialize_entry(&2u32, value)?,
            Self::String(value) => map.serialize_entry(&5u32, value)?,
            Self::ComplexCall { name, args } => {
                map.serialize_entry(&9u32, &ComplexPayload { name, args })?
            }
            Self::Expr { op_index, args } => {
                map.serialize_entry(&10u32, &ExprPayload { op_index, args })?
            }
        }
        map.end()
    }
}

#[derive(Serialize)]
struct ComplexPayload<'a> {
    name: &'a str,
    args: &'a [NumericFilterNode],
}

#[derive(Serialize)]
struct ExprPayload<'a> {
    op_index: &'a u32,
    args: &'a [NumericFilterNode],
}

#[derive(Deserialize)]
struct OwnedComplexPayload {
    name: String,
    args: Vec<NumericFilterNode>,
}

#[derive(Deserialize)]
struct OwnedExprPayload {
    op_index: u32,
    args: Vec<NumericFilterNode>,
}

impl<'de> Deserialize<'de> for NumericFilterNode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct NodeVisitor;
        impl<'de> Visitor<'de> for NodeVisitor {
            type Value = NumericFilterNode;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a single-entry numeric-index filter node map")
            }
            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                let index = map
                    .next_key::<u32>()?
                    .ok_or_else(|| M::Error::custom("expected one filter node map entry"))?;
                let node = match index {
                    2 => NumericFilterNode::Int(map.next_value::<i64>()?),
                    5 => NumericFilterNode::String(map.next_value::<String>()?),
                    9 => {
                        let payload = map.next_value::<OwnedComplexPayload>()?;
                        NumericFilterNode::ComplexCall {
                            name: payload.name,
                            args: payload.args,
                        }
                    }
                    10 => {
                        let payload = map.next_value::<OwnedExprPayload>()?;
                        if payload.op_index != 0 {
                            return Err(M::Error::custom("unknown expression operator index"));
                        }
                        NumericFilterNode::Expr {
                            op_index: payload.op_index,
                            args: payload.args,
                        }
                    }
                    _ => return Err(M::Error::custom("unknown filter node index")),
                };
                if map.next_key::<u32>()?.is_some() {
                    return Err(M::Error::custom(
                        "expected exactly one filter node map entry",
                    ));
                }
                Ok(node)
            }
        }
        deserializer.deserialize_map(NodeVisitor)
    }
}

impl From<&FilterValue> for NumericFilterNode {
    fn from(value: &FilterValue) -> Self {
        match value {
            FilterValue::Int(value) => Self::Int(*value),
            FilterValue::String(value) => Self::String(value.clone()),
            FilterValue::FnCall {
                call: crate::filter::FnCall::Complex { name, args },
            } => Self::ComplexCall {
                name: name.clone(),
                args: args.iter().map(Self::from).collect(),
            },
            FilterValue::Expr { expr } => Self::Expr {
                op_index: 0,
                args: expr.args.iter().map(Self::from).collect(),
            },
            _ => panic!("numeric wire probe covers Int, String, Complex call, and Add expression"),
        }
    }
}

impl TryFrom<NumericFilterNode> for FilterValue {
    type Error = &'static str;

    fn try_from(node: NumericFilterNode) -> Result<Self, Self::Error> {
        match node {
            NumericFilterNode::Int(value) => Ok(FilterValue::Int(value)),
            NumericFilterNode::String(value) => Ok(FilterValue::String(value)),
            NumericFilterNode::ComplexCall { name, args } => Ok(FilterValue::FnCall {
                call: crate::filter::FnCall::complex(
                    name,
                    args.into_iter()
                        .map(FilterValue::try_from)
                        .collect::<Result<_, _>>()?,
                ),
            }),
            NumericFilterNode::Expr { op_index: 0, args } => Ok(FilterValue::Expr {
                expr: FilterExpr::add(
                    args.into_iter()
                        .map(FilterValue::try_from)
                        .collect::<Result<_, _>>()?,
                ),
            }),
            NumericFilterNode::Expr { .. } => Err("unknown expression operator index"),
        }
    }
}

#[test]
fn recursive_numeric_msgpack_form_roundtrips_complex_call_filter_expr_chain() {
    let source = FilterValue::FnCall {
        call: crate::filter::FnCall::complex(
            "F",
            vec![FilterValue::Expr {
                expr: FilterExpr::add(vec![FilterValue::Int(2), FilterValue::String("x".into())]),
            }],
        ),
    };
    let wire = NumericFilterNode::from(&source);
    let bytes = rmp_serde::to_vec(&wire).unwrap();
    let decoded = rmp_serde::from_slice::<NumericFilterNode>(&bytes).unwrap();
    assert_eq!(decoded, wire);
    assert_eq!(FilterValue::try_from(decoded), Ok(source));

    // Numeric node tags follow FilterValue declaration order: Complex=9,
    // Expr=10, Int=2, String=5. Expr's operator is numeric Add=0, never "add".
    assert_eq!(bytes[0], 0x81);
    assert_eq!(bytes[1], 0x09);
    assert!(bytes.windows(2).any(|pair| pair == [0x81, 0x0a]));
    assert!(bytes.windows(2).any(|pair| pair == [0x81, 0x02]));
    assert!(bytes.windows(2).any(|pair| pair == [0x81, 0x05]));
    assert!(!bytes.windows(3).any(|triple| triple == [0xa3, b'a', b'd']));

    // The explicit numeric decoder does not accept the legacy string-key marker.
    let legacy_expr = rmp_serde::to_vec(&direct_expr(QueryValue::Str("add".into()))).unwrap();
    assert!(rmp_serde::from_slice::<NumericFilterNode>(&legacy_expr).is_err());
}

macro_rules! internally_tagged_wire_probe {
    ($source:ident, $wire:ident, $unit:ident = $unit_index:literal,
     $payload_variant:ident = $payload_index:literal) => {
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        struct TaggedProbePayload {
            value: u8,
        }

        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        #[serde(tag = "op", rename_all = "snake_case")]
        enum $source {
            $unit,
            $payload_variant { payload: TaggedProbePayload },
        }

        #[derive(Debug, Clone, PartialEq)]
        enum $wire {
            $unit,
            $payload_variant(TaggedProbePayload),
        }

        impl Serialize for $wire {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                match self {
                    Self::$unit => serializer.serialize_u32($unit_index),
                    Self::$payload_variant(payload) => {
                        let mut map = serializer.serialize_map(Some(1))?;
                        map.serialize_entry(&$payload_index, payload)?;
                        map.end()
                    }
                }
            }
        }

        impl<'de> Deserialize<'de> for $wire {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                struct WireVisitor;

                impl<'de> Visitor<'de> for WireVisitor {
                    type Value = $wire;

                    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                        formatter.write_str("a unit index or single-entry indexed payload map")
                    }

                    fn visit_u64<E: serde::de::Error>(self, index: u64) -> Result<Self::Value, E> {
                        match index {
                            $unit_index => Ok($wire::$unit),
                            _ => Err(E::custom("unexpected unit variant index")),
                        }
                    }

                    fn visit_map<M: MapAccess<'de>>(
                        self,
                        mut map: M,
                    ) -> Result<Self::Value, M::Error> {
                        let index = map
                            .next_key::<u32>()?
                            .ok_or_else(|| M::Error::custom("expected one indexed map entry"))?;
                        let value = match index {
                            $payload_index => {
                                $wire::$payload_variant(map.next_value::<TaggedProbePayload>()?)
                            }
                            _ => return Err(M::Error::custom("unexpected payload variant index")),
                        };
                        if map.next_key::<u32>()?.is_some() {
                            return Err(M::Error::custom("expected exactly one indexed map entry"));
                        }
                        Ok(value)
                    }
                }

                deserializer.deserialize_any(WireVisitor)
            }
        }

        impl From<&$source> for $wire {
            fn from(value: &$source) -> Self {
                match value {
                    $source::$unit => Self::$unit,
                    $source::$payload_variant { payload } => {
                        Self::$payload_variant(payload.clone())
                    }
                }
            }
        }

        impl From<$wire> for $source {
            fn from(value: $wire) -> Self {
                match value {
                    $wire::$unit => Self::$unit,
                    $wire::$payload_variant(payload) => Self::$payload_variant { payload },
                }
            }
        }
    };
}

// Variant declarations and numeric identifiers are supplied together once.
internally_tagged_wire_probe!(TaggedProbe, IndexedTaggedProbe, Empty = 0, WithPayload = 1);

#[test]
fn internally_tagged_enum_has_indexed_external_wire_mirror() {
    let empty = TaggedProbe::Empty;
    let empty_source_bytes = rmp_serde::to_vec(&empty).unwrap();
    assert!(empty_source_bytes
        .windows(3)
        .any(|bytes| bytes == [0xa2, b'o', b'p']));
    assert!(empty_source_bytes
        .windows(6)
        .any(|bytes| bytes == [0xa5, b'e', b'm', b'p', b't', b'y']));

    let empty_wire = IndexedTaggedProbe::from(&empty);
    let empty_bytes = rmp_serde::to_vec(&empty_wire).unwrap();
    assert_eq!(empty_bytes, [0]);
    let decoded_empty = rmp_serde::from_slice::<IndexedTaggedProbe>(&empty_bytes).unwrap();
    assert_eq!(TaggedProbe::from(decoded_empty), empty);

    let payload = TaggedProbe::WithPayload {
        payload: TaggedProbePayload { value: 42 },
    };
    let payload_source_bytes = rmp_serde::to_vec(&payload).unwrap();
    assert!(payload_source_bytes
        .windows(3)
        .any(|bytes| bytes == [0xa2, b'o', b'p']));
    assert!(payload_source_bytes.windows(13).any(|bytes| bytes
        == [0xac, b'w', b'i', b't', b'h', b'_', b'p', b'a', b'y', b'l', b'o', b'a', b'd']));

    let payload_wire = IndexedTaggedProbe::from(&payload);
    let payload_bytes = rmp_serde::to_vec(&payload_wire).unwrap();
    assert_eq!(&payload_bytes[..2], &[0x81, 1]);
    let decoded_payload = rmp_serde::from_slice::<IndexedTaggedProbe>(&payload_bytes).unwrap();
    assert_eq!(TaggedProbe::from(decoded_payload), payload);
}
