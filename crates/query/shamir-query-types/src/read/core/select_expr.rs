//! SelectExpr — simple expressions for computed fields.

use serde::de::{Error as _, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

use crate::read::filter::filter_enum::numeric_serde::{next_numeric_value, NumericKeys};
use crate::read::filter::{FilterExpr, FilterExprOp, FilterValue};
use crate::read::FieldTarget;
use crate::wire::codec::entry::{context_member, context_member_error};
use crate::wire::codec::external_enum::{
    EXTERNAL_ENUM_INVALID_IDENTIFIER, EXTERNAL_ENUM_INVALID_SHAPE, EXTERNAL_ENUM_MULTIPLE_ENTRIES,
};

/// Simple expressions (for future expansion)
#[derive(Debug, Clone, PartialEq)]
pub enum SelectExpr {
    // Arithmetic
    Add {
        left: Box<SelectExpr>,
        right: Box<SelectExpr>,
    },
    Sub {
        left: Box<SelectExpr>,
        right: Box<SelectExpr>,
    },
    Mul {
        left: Box<SelectExpr>,
        right: Box<SelectExpr>,
    },
    Div {
        left: Box<SelectExpr>,
        right: Box<SelectExpr>,
    },

    // Field reference
    Field {
        path: FieldTarget,
    },

    // Literal value
    Literal {
        value: SelectExprValue,
    },
}

struct BinaryFields<'a>(&'a SelectExpr, &'a SelectExpr);

impl Serialize for BinaryFields<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(Some(2))?;
        map.serialize_entry(&0u64, self.0)?;
        map.serialize_entry(&1u64, self.1)?;
        map.end()
    }
}

struct FieldFields<'a>(&'a FieldTarget);

impl Serialize for FieldFields<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(Some(1))?;
        map.serialize_entry(&0u64, self.0)?;
        map.end()
    }
}

struct LiteralFields<'a>(&'a SelectExprValue);

impl Serialize for LiteralFields<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(Some(1))?;
        map.serialize_entry(&0u64, self.0)?;
        map.end()
    }
}

fn serialize_numeric_select_expr_variant<S: Serializer>(
    serializer: S,
    id: u64,
    payload: &impl Serialize,
) -> Result<S::Ok, S::Error> {
    use serde::ser::SerializeMap;
    let mut map = serializer.serialize_map(Some(1))?;
    map.serialize_entry(&id, payload)?;
    map.end()
}

impl Serialize for SelectExpr {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Add { left, right } => serialize_numeric_select_expr_variant(
                serializer,
                0,
                &BinaryFields(left.as_ref(), right.as_ref()),
            ),
            Self::Sub { left, right } => serialize_numeric_select_expr_variant(
                serializer,
                1,
                &BinaryFields(left.as_ref(), right.as_ref()),
            ),
            Self::Mul { left, right } => serialize_numeric_select_expr_variant(
                serializer,
                2,
                &BinaryFields(left.as_ref(), right.as_ref()),
            ),
            Self::Div { left, right } => serialize_numeric_select_expr_variant(
                serializer,
                3,
                &BinaryFields(left.as_ref(), right.as_ref()),
            ),
            Self::Field { path } => {
                serialize_numeric_select_expr_variant(serializer, 4, &FieldFields(path))
            }
            Self::Literal { value } => {
                serialize_numeric_select_expr_variant(serializer, 5, &LiteralFields(value))
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BinaryPayload {
    left: Box<SelectExpr>,
    right: Box<SelectExpr>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FieldPayload {
    path: FieldTarget,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LiteralPayload {
    value: SelectExprValue,
}
struct SelectExprVariantId(u64);
impl<'de> Deserialize<'de> for SelectExprVariantId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct IdVisitor;
        impl<'de> Visitor<'de> for IdVisitor {
            type Value = SelectExprVariantId;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an unsigned select-expression variant identifier")
            }
            fn visit_u8<E: serde::de::Error>(self, v: u8) -> Result<Self::Value, E> {
                Ok(SelectExprVariantId(u64::from(v)))
            }
            fn visit_u16<E: serde::de::Error>(self, v: u16) -> Result<Self::Value, E> {
                Ok(SelectExprVariantId(u64::from(v)))
            }
            fn visit_u32<E: serde::de::Error>(self, v: u32) -> Result<Self::Value, E> {
                Ok(SelectExprVariantId(u64::from(v)))
            }
            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> {
                Ok(SelectExprVariantId(v))
            }
            fn visit_u128<E: serde::de::Error>(self, v: u128) -> Result<Self::Value, E> {
                u64::try_from(v).map(SelectExprVariantId).map_err(E::custom)
            }
            fn visit_i8<E: serde::de::Error>(self, _: i8) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_i16<E: serde::de::Error>(self, _: i16) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_i32<E: serde::de::Error>(self, _: i32) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_i128<E: serde::de::Error>(self, _: i128) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_borrowed_str<E: serde::de::Error>(
                self,
                _: &'de str,
            ) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_string<E: serde::de::Error>(self, _: String) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_bytes<E: serde::de::Error>(self, _: &[u8]) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_borrowed_bytes<E: serde::de::Error>(
                self,
                _: &'de [u8],
            ) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_byte_buf<E: serde::de::Error>(self, _: Vec<u8>) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
        }
        deserializer.deserialize_identifier(IdVisitor)
    }
}
struct SelectExprVisitor;
impl<'de> Visitor<'de> for SelectExprVisitor {
    type Value = SelectExpr;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a numeric select-expression variant")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<SelectExpr, A::Error> {
        let id = map
            .next_key::<SelectExprVariantId>()?
            .ok_or_else(|| A::Error::custom("empty select expression map"))?
            .0;
        let value = match id {
            0 => {
                let p = next_numeric_value::<BinaryPayload, _>(&mut map)?;
                SelectExpr::Add {
                    left: p.left,
                    right: p.right,
                }
            }
            1 => {
                let p = next_numeric_value::<BinaryPayload, _>(&mut map)?;
                SelectExpr::Sub {
                    left: p.left,
                    right: p.right,
                }
            }
            2 => {
                let p = next_numeric_value::<BinaryPayload, _>(&mut map)?;
                SelectExpr::Mul {
                    left: p.left,
                    right: p.right,
                }
            }
            3 => {
                let p = next_numeric_value::<BinaryPayload, _>(&mut map)?;
                SelectExpr::Div {
                    left: p.left,
                    right: p.right,
                }
            }
            4 => {
                let p = next_numeric_value::<FieldPayload, _>(&mut map)?;
                SelectExpr::Field { path: p.path }
            }
            5 => {
                let p = next_numeric_value::<LiteralPayload, _>(&mut map)?;
                SelectExpr::Literal { value: p.value }
            }
            _ => return Err(A::Error::custom("unknown select expression identifier")),
        };
        if map.next_key::<IgnoredAny>()?.is_some() {
            return Err(A::Error::custom(
                "select expression map must have exactly one entry",
            ));
        }
        Ok(value)
    }
}
impl<'de> Deserialize<'de> for SelectExpr {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        NumericKeys::new(deserializer).deserialize_any(SelectExprVisitor)
    }
}

impl SelectExpr {
    /// Translate this `SelectExpr` tree into the equivalent [`FilterValue`]
    /// shape, so `SelectItem::Expression` can be evaluated through the SAME
    /// `resolve_filter_query` pipeline `SelectItem::Function`'s `args`
    /// already use (`SelectProjection::new`'s `funcs` vec) — see #1024.
    ///
    /// `SelectExpr`'s 6 variants are a strict, narrower duplicate of
    /// `FilterExpr`/`FilterValue`'s already-implemented-and-evaluated shape:
    /// `Add`/`Sub`/`Mul`/`Div` map onto the identical `FilterExprOp`
    /// variants, `Field { path }` maps onto `FilterValue::FieldRef { path }`
    /// (both share the exact same `FieldTarget` type — no lossy conversion
    /// needed), and each `SelectExprValue` literal maps 1:1 onto
    /// its `FilterValue` literal counterpart.
    pub fn to_filter_value(&self) -> FilterValue {
        match self {
            SelectExpr::Add { left, right } => binary_op(FilterExprOp::Add, left, right),
            SelectExpr::Sub { left, right } => binary_op(FilterExprOp::Sub, left, right),
            SelectExpr::Mul { left, right } => binary_op(FilterExprOp::Mul, left, right),
            SelectExpr::Div { left, right } => binary_op(FilterExprOp::Div, left, right),
            SelectExpr::Field { path } => FilterValue::FieldRef { path: path.clone() },
            SelectExpr::Literal { value } => match value {
                SelectExprValue::Null => FilterValue::Null,
                SelectExprValue::Bool(b) => FilterValue::Bool(*b),
                SelectExprValue::Int(i) => FilterValue::Int(*i),
                SelectExprValue::Float(f) => FilterValue::Float(*f),
                SelectExprValue::String(s) => FilterValue::String(s.clone()),
            },
        }
    }
}

/// Build a `FilterValue::Expr` node for a binary arithmetic `SelectExpr`
/// variant — shared by the `Add`/`Sub`/`Mul`/`Div` arms of
/// [`SelectExpr::to_filter_value`].
fn binary_op(op: FilterExprOp, left: &SelectExpr, right: &SelectExpr) -> FilterValue {
    FilterValue::Expr {
        expr: FilterExpr::new(op, vec![left.to_filter_value(), right.to_filter_value()]),
    }
}

/// Expression values
#[derive(Debug, Clone, PartialEq)]
pub enum SelectExprValue {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
}

/// Fixed typed refusal for a bare unsigned id of a payload variant.
fn select_expr_value_payload_id_error<E: serde::de::Error>(id: u64, variant: &'static str) -> E {
    crate::wire::codec::entry::context_member_error(
        "SelectExprValue",
        id,
        Some(variant),
        crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
    )
}

impl Serialize for SelectExprValue {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        match self {
            Self::Null => serializer.serialize_u64(0),
            Self::Bool(value) => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&1u64, value)?;
                map.end()
            }
            Self::Int(value) => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&2u64, value)?;
                map.end()
            }
            Self::Float(value) => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&3u64, value)?;
                map.end()
            }
            Self::String(value) => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&4u64, value)?;
                map.end()
            }
        }
    }
}

struct SelectExprValueId(u64);

impl<'de> Deserialize<'de> for SelectExprValueId {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct IdVisitor;
        impl<'de> Visitor<'de> for IdVisitor {
            type Value = SelectExprValueId;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("unsigned enum identifier")
            }
            fn visit_u8<E: serde::de::Error>(self, id: u8) -> Result<Self::Value, E> {
                Ok(SelectExprValueId(u64::from(id)))
            }
            fn visit_u16<E: serde::de::Error>(self, id: u16) -> Result<Self::Value, E> {
                Ok(SelectExprValueId(u64::from(id)))
            }
            fn visit_u32<E: serde::de::Error>(self, id: u32) -> Result<Self::Value, E> {
                Ok(SelectExprValueId(u64::from(id)))
            }
            fn visit_u64<E: serde::de::Error>(self, id: u64) -> Result<Self::Value, E> {
                Ok(SelectExprValueId(id))
            }
            fn visit_i8<E: serde::de::Error>(self, _: i8) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_i16<E: serde::de::Error>(self, _: i16) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_i32<E: serde::de::Error>(self, _: i32) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_i128<E: serde::de::Error>(self, _: i128) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_borrowed_str<E: serde::de::Error>(
                self,
                _: &'de str,
            ) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_string<E: serde::de::Error>(self, _: String) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_bytes<E: serde::de::Error>(self, _: &[u8]) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_borrowed_bytes<E: serde::de::Error>(
                self,
                _: &'de [u8],
            ) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_byte_buf<E: serde::de::Error>(self, _: Vec<u8>) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
        }
        d.deserialize_identifier(IdVisitor)
    }
}

impl<'de> Deserialize<'de> for SelectExprValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = SelectExprValue;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("unsigned enum id or one-entry map")
            }
            fn visit_u8<E: serde::de::Error>(self, id: u8) -> Result<SelectExprValue, E> {
                self.visit_u64(u64::from(id))
            }
            fn visit_u16<E: serde::de::Error>(self, id: u16) -> Result<SelectExprValue, E> {
                self.visit_u64(u64::from(id))
            }
            fn visit_u32<E: serde::de::Error>(self, id: u32) -> Result<SelectExprValue, E> {
                self.visit_u64(u64::from(id))
            }
            fn visit_u64<E: serde::de::Error>(self, id: u64) -> Result<SelectExprValue, E> {
                match id {
                    0 => Ok(SelectExprValue::Null),
                    1 => Err(select_expr_value_payload_id_error::<E>(id, "Bool")),
                    2 => Err(select_expr_value_payload_id_error::<E>(id, "Int")),
                    3 => Err(select_expr_value_payload_id_error::<E>(id, "Float")),
                    4 => Err(select_expr_value_payload_id_error::<E>(id, "String")),
                    _ => Err(context_member_error(
                        "SelectExprValue",
                        id,
                        None,
                        EXTERNAL_ENUM_INVALID_IDENTIFIER,
                    )),
                }
            }
            fn visit_i8<E: serde::de::Error>(self, _: i8) -> Result<SelectExprValue, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_i16<E: serde::de::Error>(self, _: i16) -> Result<SelectExprValue, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_i32<E: serde::de::Error>(self, _: i32) -> Result<SelectExprValue, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<SelectExprValue, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_i128<E: serde::de::Error>(self, _: i128) -> Result<SelectExprValue, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<SelectExprValue, A::Error> {
                let id = map
                    .next_key::<SelectExprValueId>()?
                    .ok_or_else(|| A::Error::custom(EXTERNAL_ENUM_INVALID_SHAPE))?
                    .0;
                let value = match id {
                    0 => map
                        .next_value::<()>()
                        .map(|()| SelectExprValue::Null)
                        .map_err(|error| context_member("SelectExprValue", 0, Some("Null"), error)),
                    1 => map
                        .next_value::<bool>()
                        .map(SelectExprValue::Bool)
                        .map_err(|error| context_member("SelectExprValue", 1, Some("Bool"), error)),
                    2 => map
                        .next_value::<i64>()
                        .map(SelectExprValue::Int)
                        .map_err(|error| context_member("SelectExprValue", 2, Some("Int"), error)),
                    3 => map
                        .next_value::<f64>()
                        .map(SelectExprValue::Float)
                        .map_err(|error| {
                            context_member("SelectExprValue", 3, Some("Float"), error)
                        }),
                    4 => map
                        .next_value::<String>()
                        .map(SelectExprValue::String)
                        .map_err(|error| {
                            context_member("SelectExprValue", 4, Some("String"), error)
                        }),
                    _ => Err(context_member_error(
                        "SelectExprValue",
                        id,
                        None,
                        EXTERNAL_ENUM_INVALID_IDENTIFIER,
                    )),
                }?;
                if map.next_key::<IgnoredAny>()?.is_some() {
                    return Err(context_member_error(
                        "SelectExprValue",
                        id,
                        None,
                        EXTERNAL_ENUM_MULTIPLE_ENTRIES,
                    ));
                }
                Ok(value)
            }
            fn visit_seq<A: SeqAccess<'de>>(self, _: A) -> Result<SelectExprValue, A::Error> {
                Err(A::Error::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<SelectExprValue, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_f32<E: serde::de::Error>(self, _: f32) -> Result<SelectExprValue, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<SelectExprValue, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_char<E: serde::de::Error>(self, _: char) -> Result<SelectExprValue, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<SelectExprValue, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_borrowed_str<E: serde::de::Error>(
                self,
                _: &'de str,
            ) -> Result<SelectExprValue, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_string<E: serde::de::Error>(self, _: String) -> Result<SelectExprValue, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_bytes<E: serde::de::Error>(self, _: &[u8]) -> Result<SelectExprValue, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_borrowed_bytes<E: serde::de::Error>(
                self,
                _: &'de [u8],
            ) -> Result<SelectExprValue, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_byte_buf<E: serde::de::Error>(self, _: Vec<u8>) -> Result<SelectExprValue, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_unit<E: serde::de::Error>(self) -> Result<SelectExprValue, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_none<E: serde::de::Error>(self) -> Result<SelectExprValue, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
        }
        deserializer.deserialize_any(V)
    }
}
