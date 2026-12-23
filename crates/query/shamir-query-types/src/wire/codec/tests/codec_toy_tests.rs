use serde::de::{MapAccess, Visitor};
use serde::ser::{SerializeMap, SerializeTupleVariant};
use serde::{Deserialize, Serialize};
use std::fmt;

use crate::wire::codec::strict_ids::StrictIdsError;
use crate::wire::codec::{wire_decode, wire_encode};

struct Index(u64);
impl<'de> Deserialize<'de> for Index {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct IndexVisitor;
        impl<'de> Visitor<'de> for IndexVisitor {
            type Value = Index;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an unsigned index")
            }
            fn visit_u8<E: serde::de::Error>(self, value: u8) -> Result<Index, E> {
                Ok(Index(u64::from(value)))
            }
            fn visit_u16<E: serde::de::Error>(self, value: u16) -> Result<Index, E> {
                Ok(Index(u64::from(value)))
            }
            fn visit_u32<E: serde::de::Error>(self, value: u32) -> Result<Index, E> {
                Ok(Index(u64::from(value)))
            }
            fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<Index, E> {
                Ok(Index(value))
            }
        }
        deserializer.deserialize_identifier(IndexVisitor)
    }
}

fn serialize_payload<S: serde::Serializer, T: Serialize + ?Sized>(
    serializer: S,
    id: u64,
    payload: &T,
) -> Result<S::Ok, S::Error> {
    let mut map = serializer.serialize_map(Some(1))?;
    map.serialize_entry(&id, payload)?;
    map.end()
}

fn check_one_entry<'de, A: MapAccess<'de>>(map: &mut A) -> Result<(), A::Error> {
    if map.next_key::<serde::de::IgnoredAny>()?.is_some() {
        return Err(serde::de::Error::custom(
            crate::wire::codec::external_enum::EXTERNAL_ENUM_MULTIPLE_ENTRIES,
        ));
    }
    Ok(())
}

fn deserialize_number<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<u8, D::Error> {
    u8::deserialize(deserializer)
}

#[derive(Debug, Clone, PartialEq)]
enum Recursive {
    Stop,
    Wrap {
        inner: Box<Recursive>,
    },
    Pair {
        left: Box<Recursive>,
        children: Vec<Recursive>,
        count: u8,
        note: Option<String>,
        amount: u8,
    },
    Node(NodePayload),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PairPayload {
    left: Box<Recursive>,
    children: Vec<Recursive>,
    #[serde(default)]
    count: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
    #[serde(deserialize_with = "deserialize_number")]
    amount: u8,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WrapPayload {
    inner: Box<Recursive>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct NodePayload {
    inner: Box<Recursive>,
}
impl Serialize for Recursive {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Stop => serializer.serialize_u64(0),
            Self::Wrap { inner } => serialize_payload(
                serializer,
                1,
                &WrapPayload {
                    inner: inner.clone(),
                },
            ),
            Self::Pair {
                left,
                children,
                count,
                note,
                amount,
            } => serialize_payload(
                serializer,
                2,
                &PairPayload {
                    left: left.clone(),
                    children: children.clone(),
                    count: *count,
                    note: note.clone(),
                    amount: *amount,
                },
            ),
            Self::Node(payload) => serialize_payload(serializer, 3, payload),
        }
    }
}

impl<'de> Deserialize<'de> for Recursive {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct RecursiveVisitor;
        impl RecursiveVisitor {
            fn construct<'de, A: MapAccess<'de>>(
                id: u64,
                map: &mut A,
            ) -> Result<Recursive, A::Error> {
                match id {
                    0 => map.next_value::<()>().map(|()| Recursive::Stop),
                    1 => map
                        .next_value::<WrapPayload>()
                        .map(|payload| Recursive::Wrap {
                            inner: payload.inner,
                        }),
                    2 => map.next_value::<PairPayload>().map(|p| Recursive::Pair {
                        left: p.left,
                        children: p.children,
                        count: p.count,
                        note: p.note,
                        amount: p.amount,
                    }),
                    3 => map.next_value::<NodePayload>().map(Recursive::Node),
                    _ => Err(serde::de::Error::custom("unknown Recursive variant")),
                }
            }
        }
        impl<'de> Visitor<'de> for RecursiveVisitor {
            type Value = Recursive;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an indexed Recursive enum")
            }
            fn visit_u64<E: serde::de::Error>(self, id: u64) -> Result<Recursive, E> {
                if id == 0 {
                    Ok(Recursive::Stop)
                } else {
                    Err(E::custom("unknown Recursive variant"))
                }
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Recursive, A::Error> {
                let id = map
                    .next_key::<Index>()?
                    .ok_or_else(|| serde::de::Error::custom("missing variant id"))?
                    .0;
                let value = Self::construct(id, &mut map)?;
                check_one_entry(&mut map)?;
                Ok(value)
            }
        }
        deserializer.deserialize_any(RecursiveVisitor)
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Adjacent {
    Unit,
    Value(u8),
    Named { text: String },
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AdjacentNamedPayload {
    text: String,
}

impl Serialize for Adjacent {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Unit => serializer.serialize_u64(0),
            Self::Value(value) => serialize_payload(serializer, 1, value),
            Self::Named { text } => {
                serialize_payload(serializer, 2, &AdjacentNamedPayload { text: text.clone() })
            }
        }
    }
}
impl<'de> Deserialize<'de> for Adjacent {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct AdjacentVisitor;
        impl<'de> Visitor<'de> for AdjacentVisitor {
            type Value = Adjacent;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an indexed Adjacent enum")
            }
            fn visit_u64<E: serde::de::Error>(self, id: u64) -> Result<Adjacent, E> {
                if id == 0 {
                    Ok(Adjacent::Unit)
                } else {
                    Err(E::custom("unknown Adjacent variant"))
                }
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Adjacent, A::Error> {
                let id = map
                    .next_key::<Index>()?
                    .ok_or_else(|| serde::de::Error::custom("missing variant id"))?
                    .0;
                let value = match id {
                    0 => map.next_value::<()>().map(|()| Adjacent::Unit),
                    1 => map.next_value().map(Adjacent::Value),
                    2 => map
                        .next_value::<AdjacentNamedPayload>()
                        .map(|p| Adjacent::Named { text: p.text }),
                    _ => Err(serde::de::Error::custom("unknown Adjacent variant")),
                }?;
                check_one_entry(&mut map)?;
                Ok(value)
            }
        }
        deserializer.deserialize_any(AdjacentVisitor)
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Leaf {
    Number(u8),
    Text(String),
}
impl Serialize for Leaf {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Number(value) => serialize_payload(serializer, 0, value),
            Self::Text(value) => serialize_payload(serializer, 1, value),
        }
    }
}
impl<'de> Deserialize<'de> for Leaf {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct LeafVisitor;
        impl<'de> Visitor<'de> for LeafVisitor {
            type Value = Leaf;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an indexed Leaf enum")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Leaf, A::Error> {
                let id = map
                    .next_key::<Index>()?
                    .ok_or_else(|| serde::de::Error::custom("missing variant id"))?
                    .0;
                let value = match id {
                    0 => map.next_value().map(Leaf::Number),
                    1 => map.next_value().map(Leaf::Text),
                    _ => Err(serde::de::Error::custom("unknown Leaf variant")),
                }?;
                check_one_entry(&mut map)?;
                Ok(value)
            }
        }
        deserializer.deserialize_any(LeafVisitor)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct NestedOption {
    values: Option<Vec<Option<u8>>>,
    maybe: Option<u8>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct NestedOptionTwin {
    values: Option<Vec<Option<u8>>>,
    maybe: Option<u8>,
}

fn assert_decode_error<T: serde::de::DeserializeOwned + fmt::Debug>(
    bytes: &[u8],
    expected: impl FnOnce(&StrictIdsError<rmp_serde::decode::Error>) -> bool,
) {
    let error = wire_decode::<T>(bytes).expect_err("invalid control unexpectedly decoded");
    assert!(expected(&error), "unexpected decode error: {error:?}");
}
fn exact_error(error: &StrictIdsError<rmp_serde::decode::Error>, text: &str) -> bool {
    matches!(error, StrictIdsError::Decode(rmp_serde::decode::Error::Syntax(actual)) if actual == text)
}
fn invalid_id(error: &StrictIdsError<rmp_serde::decode::Error>) -> bool {
    matches!(error, StrictIdsError::InvalidIdentifier)
}
fn invalid_shape(error: &StrictIdsError<rmp_serde::decode::Error>) -> bool {
    matches!(error, StrictIdsError::InvalidShape)
}
fn typed_multiple_entries(error: &StrictIdsError<rmp_serde::decode::Error>) -> bool {
    matches!(error, StrictIdsError::MultipleEntries)
}
fn positional_struct(error: &StrictIdsError<rmp_serde::decode::Error>) -> bool {
    matches!(error, StrictIdsError::PositionalStruct)
}
fn type_mismatch(error: &StrictIdsError<rmp_serde::decode::Error>, marker: rmp::Marker) -> bool {
    matches!(error, StrictIdsError::Decode(rmp_serde::decode::Error::TypeMismatch(actual)) if *actual == marker)
}
fn unknown_recursive(error: &StrictIdsError<rmp_serde::decode::Error>) -> bool {
    exact_error(error, "unknown Recursive variant")
}
fn invalid_wrap(error: &StrictIdsError<rmp_serde::decode::Error>) -> bool {
    exact_error(
        error,
        "invalid type: string \"x\", expected struct WrapPayload",
    )
}
fn unknown_adjacent(error: &StrictIdsError<rmp_serde::decode::Error>) -> bool {
    exact_error(error, "unknown Adjacent variant")
}
fn unknown_leaf(error: &StrictIdsError<rmp_serde::decode::Error>) -> bool {
    exact_error(error, "unknown Leaf variant")
}
fn invalid_recursive_string_id(error: &StrictIdsError<rmp_serde::decode::Error>) -> bool {
    exact_error(
        error,
        "invalid type: string \"x\", expected an indexed Recursive enum",
    )
}
fn invalid_recursive_value(error: &StrictIdsError<rmp_serde::decode::Error>) -> bool {
    exact_error(
        error,
        "invalid type: unit value, expected an indexed Recursive enum",
    )
}
fn invalid_leaf_text(error: &StrictIdsError<rmp_serde::decode::Error>) -> bool {
    exact_error(error, "invalid type: integer `7`, expected a string")
}
fn invalid_capture_value(error: &StrictIdsError<rmp_serde::decode::Error>) -> bool {
    exact_error(
        error,
        "invalid type: unit value, expected an indexed RecursiveCapture enum",
    )
}
fn invalid_capture_payload(error: &StrictIdsError<rmp_serde::decode::Error>) -> bool {
    exact_error(error, "invalid length 1, expected a tuple of size 2")
}

#[derive(Debug, Clone, PartialEq)]
enum ShapeSource {
    Unit,
}
crate::external_enum!(ShapeSource => ShapeWire { Unit = 0 });

fn round_trip<T>(value: T) -> T
where
    T: Serialize + for<'de> Deserialize<'de> + PartialEq + fmt::Debug,
{
    let bytes = wire_encode(&value).unwrap();
    let decoded = wire_decode(&bytes).unwrap();
    assert_eq!(decoded, value);
    decoded
}

#[test]
fn recursive_enum_matches_exact_numeric_oracles() {
    let examples = [
        (Recursive::Stop, vec![0x00]),
        (
            Recursive::Node(NodePayload {
                inner: Box::new(Recursive::Stop),
            }),
            vec![0x81, 0x03, 0x81, 0x00, 0x00],
        ),
        (
            Recursive::Wrap {
                inner: Box::new(Recursive::Stop),
            },
            vec![0x81, 0x01, 0x81, 0x00, 0x00],
        ),
        (
            Recursive::Pair {
                left: Box::new(Recursive::Stop),
                children: vec![Recursive::Wrap {
                    inner: Box::new(Recursive::Stop),
                }],
                count: 3,
                note: None,
                amount: 4,
            },
            vec![
                0x81, 0x02, 0x84, 0x00, 0x00, 0x01, 0x91, 0x81, 0x01, 0x81, 0x00, 0x00, 0x02, 0x03,
                0x04, 0x04,
            ],
        ),
        (
            Recursive::Pair {
                left: Box::new(Recursive::Stop),
                children: vec![Recursive::Wrap {
                    inner: Box::new(Recursive::Stop),
                }],
                count: 3,
                note: Some("x".into()),
                amount: 4,
            },
            vec![
                0x81, 0x02, 0x85, 0x00, 0x00, 0x01, 0x91, 0x81, 0x01, 0x81, 0x00, 0x00, 0x02, 0x03,
                0x03, 0xa1, b'x', 0x04, 0x04,
            ],
        ),
    ];
    for (value, expected) in examples {
        assert_eq!(wire_encode(&value).unwrap(), expected);
        assert_eq!(round_trip(value.clone()), value);
    }
    let box_deep = (0..8).fold(Recursive::Stop, |inner, _| Recursive::Wrap {
        inner: Box::new(inner),
    });
    assert_eq!(round_trip(box_deep.clone()), box_deep);
    let node_deep = (0..8).fold(Recursive::Stop, |inner, _| {
        Recursive::Node(NodePayload {
            inner: Box::new(inner),
        })
    });
    assert_eq!(round_trip(node_deep.clone()), node_deep);
    let children_deep = (0..8).fold(Recursive::Stop, |child, _| Recursive::Pair {
        left: Box::new(Recursive::Stop),
        children: vec![child],
        count: 0,
        note: None,
        amount: 0,
    });
    let vec_deep = Recursive::Pair {
        left: Box::new(Recursive::Stop),
        children: vec![children_deep],
        count: 0,
        note: None,
        amount: 0,
    };
    assert_eq!(round_trip(vec_deep.clone()), vec_deep);
}

#[test]
fn recursive_enum_rejects_invalid_wire_shapes_and_ids() {
    assert_decode_error::<Recursive>(&[0xc0], invalid_recursive_value);
    assert_decode_error::<Recursive>(&[0xa1, b'x'], invalid_recursive_string_id);
    assert_decode_error::<Recursive>(&[0x80], |error| exact_error(error, "missing variant id"));
    assert_decode_error::<Recursive>(&[0x82, 0x00, 0xc0, 0x01, 0xc0], typed_multiple_entries);
    assert_decode_error::<Recursive>(&[0x82, 0x00, 0xc0, 0x00, 0xc0], typed_multiple_entries);
    assert_decode_error::<Recursive>(&[0x81, 0x63, 0xc0], unknown_recursive);
    assert_decode_error::<Recursive>(&[0x81, 0x01, 0xa1, b'x'], invalid_wrap);
    assert_decode_error::<Recursive>(&[0x81, 0x02, 0x81, 0xa1, b'x', 0xc0], invalid_id);
    assert_decode_error::<Recursive>(&[0x81, 0xa1, b'x', 0xc0], invalid_id);
    assert_decode_error::<Recursive>(&[0x81, 0xd0, 0x00, 0xc0], invalid_id);
    assert_decode_error::<Recursive>(&[0x00, 0xff], |error| {
        exact_error(error, "trailing bytes after MessagePack value")
    });
    assert_decode_error::<Recursive>(&[0x05], unknown_recursive); // Bare unknown unit identifier.
    assert_decode_error::<Recursive>(
        &[
            0x81, 0x02, 0x84, 0x00, 0x81, 0x00, 0xc0, 0x01, 0x91, 0x81, 0x63, 0xc0, 0x02, 0x00,
            0x04, 0x00,
        ],
        |error| {
            matches!(
                error,
                StrictIdsError::Decode(rmp_serde::decode::Error::Syntax(ref message))
                    if message.starts_with("PairPayload member 1 (children) at [")
                        && message.ends_with("]: unknown Recursive variant")
            )
        },
    ); // Unknown id nested in Pair.children, with the member/path context chain.
    assert_eq!(
        wire_decode::<Recursive>(&[0x81, 0x00, 0xc0]).unwrap(),
        Recursive::Stop
    ); // {0: nil}.
    let node = [0x81, 0x03, 0x81, 0x00, 0x00];
    assert_eq!(
        wire_decode::<Recursive>(&node).unwrap(),
        Recursive::Node(NodePayload {
            inner: Box::new(Recursive::Stop)
        })
    );
    let defaulted = [0x81, 0x02, 0x83, 0x00, 0x00, 0x01, 0x90, 0x04, 0x04];
    assert_eq!(
        wire_decode::<Recursive>(&defaulted).unwrap(),
        Recursive::Pair {
            left: Box::new(Recursive::Stop),
            children: vec![],
            count: 0,
            note: None,
            amount: 4
        }
    );
    assert_decode_error::<Recursive>(
        &[
            0x81, 0x02, 0x83, 0x00, 0x81, 0x02, 0x85, 0x00, 0x00, 0x01, 0x90, 0x02, 0x00, 0x04,
            0x00, 0x05, 0x00, 0x01, 0x90, 0x04, 0x00,
        ],
        |error| {
            exact_error(
                error,
                "PairPayload member 5 at [0, 5]: invalid value: integer `5`, expected field index 0 <= i < 5",
            )
        },
    );
    let unknown_numeric = [
        0x81, 0x02, 0x85, 0x00, 0x00, 0x01, 0x90, 0x04, 0x04, 0x05, 0xc0,
    ];
    assert_decode_error::<Recursive>(&unknown_numeric, |error| {
        exact_error(
            error,
            "PairPayload member 5 at [5]: invalid value: integer `5`, expected field index 0 <= i < 5",
        )
    });
    let named_unknown =
        rmp_serde::from_slice::<PairPayload>(&[0x81, 0xa1, b'x', 0xc0]).unwrap_err();
    assert!(
        matches!(named_unknown, rmp_serde::decode::Error::Syntax(ref message) if message == "unknown field `x`, expected one of `left`, `children`, `count`, `note`, `amount`")
    );
    assert_decode_error::<Recursive>(&[0x81, 0x02, 0x92, 0x00, 0x90], positional_struct);
}

#[test]
fn generated_enum_rejects_invalid_shapes_with_specific_errors() {
    assert_eq!(wire_encode(&ShapeWire::Unit).unwrap(), [0x00]);
    assert_decode_error::<ShapeWire>(&[0xc0], invalid_shape);
    assert_decode_error::<ShapeWire>(&[0x80], invalid_shape);
    assert_decode_error::<ShapeWire>(&[0x82, 0x00, 0xc0, 0x01, 0xc0], typed_multiple_entries);
    assert_decode_error::<ShapeWire>(&[0x05], invalid_id);
}

#[test]
fn adjacent_enum_matches_exact_numeric_oracles() {
    let examples = [
        (Adjacent::Unit, vec![0x00]),
        (Adjacent::Value(7), vec![0x81, 0x01, 0x07]),
        (
            Adjacent::Named { text: "x".into() },
            vec![0x81, 0x02, 0x81, 0x00, 0xa1, b'x'],
        ),
    ];
    for (value, expected) in examples {
        assert_eq!(wire_encode(&value).unwrap(), expected);
        assert_eq!(round_trip(value.clone()), value);
    }
}

#[test]
fn adjacent_enum_rejects_invalid_wire_shapes_and_ids() {
    assert_decode_error::<Adjacent>(&[0x80], |error| exact_error(error, "missing variant id"));
    assert_decode_error::<Adjacent>(&[0x82, 0x00, 0xc0, 0x01, 0x07], typed_multiple_entries);
    assert_decode_error::<Adjacent>(&[0x81, 0x63, 0xc0], unknown_adjacent);
    assert_decode_error::<Adjacent>(&[0x05], unknown_adjacent);
    assert_decode_error::<Adjacent>(&[0x81, 0x01, 0xa1, b'x'], |error| {
        type_mismatch(error, rmp::Marker::FixStr(1))
    });
    assert_decode_error::<Adjacent>(&[0x81, 0x02, 0x80], |error| {
        exact_error(
            error,
            "AdjacentNamedPayload member 0 (text) at [0]: missing field `text`",
        )
    });
    assert_decode_error::<Adjacent>(&[0x81, 0x02, 0x81, 0xa1, b'x', 0x00], invalid_id);
    assert_decode_error::<Adjacent>(&[0x81, 0x02, 0x81, 0x01, 0xc0], |error| {
        exact_error(
            error,
            "AdjacentNamedPayload member 1 at [1]: invalid value: integer `1`, expected field index 0 <= i < 1",
        )
    });
}

#[test]
fn untagged_leaf_has_explicit_ids_instead_of_shape_retry() {
    let number = Leaf::Number(7);
    let text = Leaf::Text("x".into());
    for (value, expected) in [
        (&number, &[0x81, 0x00, 0x07][..]),
        (&text, &[0x81, 0x01, 0xa1, b'x'][..]),
    ] {
        assert_eq!(wire_encode(value).unwrap(), expected);
        assert_eq!(wire_decode::<Leaf>(expected).unwrap(), value.clone());
    }
    assert_decode_error::<Leaf>(&[0x07], |error| {
        exact_error(
            error,
            "invalid type: integer `7`, expected an indexed Leaf enum",
        )
    });
    assert_decode_error::<Leaf>(&[0x81, 0x63, 0xc0], unknown_leaf);
    assert_decode_error::<Leaf>(
        &[0x82, 0x00, 0x07, 0x01, 0xa1, b'x'],
        typed_multiple_entries,
    );
    assert_decode_error::<Leaf>(&[0x81, 0x00, 0xa1, b'x'], |error| {
        type_mismatch(error, rmp::Marker::FixStr(1))
    });
    assert_decode_error::<Leaf>(&[0x81, 0xd0, 0x00, 0x07], invalid_id);
    assert_decode_error::<Leaf>(&[0x81, 0xa1, b'x', 0x07], invalid_id);
    assert_decode_error::<Leaf>(&[0x81, 0x01, 0x07], invalid_leaf_text);
}

#[test]
fn nested_option_struct_matches_derived_twin_and_exact_bytes() {
    let value = NestedOption {
        values: Some(vec![Some(7), None]),
        maybe: Some(3),
    };
    let twin = NestedOptionTwin {
        values: value.values.clone(),
        maybe: value.maybe,
    };
    assert_eq!(
        rmp_serde::to_vec_named(&value).unwrap(),
        rmp_serde::to_vec_named(&twin).unwrap()
    );
    assert_eq!(
        wire_encode(&value).unwrap(),
        [0x82, 0x00, 0x92, 0x07, 0xc0, 0x01, 0x03]
    );
    assert_eq!(round_trip(value.clone()), value);
    let absent = NestedOption {
        values: None,
        maybe: None,
    };
    let absent_twin = NestedOptionTwin {
        values: None,
        maybe: None,
    };
    assert_eq!(
        rmp_serde::to_vec_named(&absent).unwrap(),
        rmp_serde::to_vec_named(&absent_twin).unwrap()
    );
    assert_eq!(
        wire_encode(&absent).unwrap(),
        [0x82, 0x00, 0xc0, 0x01, 0xc0]
    );
    assert_eq!(round_trip(absent.clone()), absent);
    let permissive_unknown_numeric = [0x83, 0x00, 0xc0, 0x01, 0xc0, 0x09, 0xc0];
    assert_eq!(
        wire_decode::<NestedOption>(&permissive_unknown_numeric).unwrap(),
        NestedOption {
            values: None,
            maybe: None
        }
    );
    assert_decode_error::<NestedOption>(&[0xc0], |error| {
        exact_error(
            error,
            "invalid type: unit value, expected struct NestedOption",
        )
    });
    assert_decode_error::<NestedOption>(&[0x82, 0x00, 0xc0, 0x00, 0xc0], |error| {
        exact_error(
            error,
            "NestedOption member 0 (values) at [0]: duplicate field `values`",
        )
    });
    assert_decode_error::<NestedOption>(&[0x81, 0xd0, 0x00, 0xc0], invalid_id);
    assert_decode_error::<NestedOption>(&[0x81, 0x00, 0x07], |error| {
        exact_error(
            error,
            "NestedOption member 0 (values) at [0]: invalid type: integer `7`, expected a sequence",
        )
    });
    assert_decode_error::<NestedOption>(&[0x81, 0xa1, b'x', 0xc0], invalid_id);
}

#[derive(Debug, Clone, PartialEq)]
enum RecursiveCapture {
    Leaf,
    Branch(Box<RecursiveCapture>, u8),
}
impl Serialize for RecursiveCapture {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Leaf => serializer.serialize_u64(0),
            Self::Branch(child, value) => {
                let mut variant =
                    serializer.serialize_tuple_variant("RecursiveCapture", 1, "Branch", 2)?;
                variant.serialize_field(child.as_ref())?;
                variant.serialize_field(value)?;
                variant.end()
            }
        }
    }
}
impl<'de> Deserialize<'de> for RecursiveCapture {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct CaptureVisitor;
        impl<'de> Visitor<'de> for CaptureVisitor {
            type Value = RecursiveCapture;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an indexed RecursiveCapture enum")
            }
            fn visit_u64<E: serde::de::Error>(self, id: u64) -> Result<Self::Value, E> {
                if id == 0 {
                    Ok(RecursiveCapture::Leaf)
                } else {
                    Err(E::custom("unknown RecursiveCapture variant"))
                }
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let id = map
                    .next_key::<Index>()?
                    .ok_or_else(|| serde::de::Error::custom("missing variant id"))?
                    .0;
                let value = match id {
                    1 => map
                        .next_value::<(RecursiveCapture, u8)>()
                        .map(|(child, value)| RecursiveCapture::Branch(Box::new(child), value)),
                    _ => Err(serde::de::Error::custom("unknown RecursiveCapture variant")),
                }?;
                check_one_entry(&mut map)?;
                Ok(value)
            }
        }
        deserializer.deserialize_any(CaptureVisitor)
    }
}
#[test]
fn nested_variant_capture_restarts_adapter_inside_recursive_wire_call() {
    let shallow = RecursiveCapture::Branch(Box::new(RecursiveCapture::Leaf), 7);
    assert_eq!(
        wire_encode(&shallow).unwrap(),
        [0x81, 0x01, 0x92, 0x00, 0x07]
    );
    let deep = (0..8).fold(RecursiveCapture::Leaf, |child, _| {
        RecursiveCapture::Branch(Box::new(child), 7)
    });
    let bytes = wire_encode(&deep).unwrap();
    assert_eq!(wire_decode::<RecursiveCapture>(&bytes).unwrap(), deep);
    assert_decode_error::<RecursiveCapture>(
        &[0x82, 0x01, 0x92, 0x00, 0x07, 0x01, 0x92, 0x00, 0x07],
        typed_multiple_entries,
    );
    assert_decode_error::<RecursiveCapture>(&[0xc0], invalid_capture_value);
    // An unknown first id is rejected before the entry count is checked.
    assert_decode_error::<RecursiveCapture>(&[0x82, 0x00, 0xc0, 0x00, 0xc0], |error| {
        exact_error(error, "unknown RecursiveCapture variant")
    });
    assert_decode_error::<RecursiveCapture>(&[0x81, 0xd0, 0x01, 0x92, 0x00, 0x07], invalid_id);
    assert_decode_error::<RecursiveCapture>(&[0x81, 0x63, 0xc0], |error| {
        exact_error(error, "unknown RecursiveCapture variant")
    });
    assert_decode_error::<RecursiveCapture>(&[0x81, 0xa1, b'x', 0xc0], invalid_id);
    assert_decode_error::<RecursiveCapture>(&[0x81, 0x01, 0x91, 0x00], invalid_capture_payload);
}
