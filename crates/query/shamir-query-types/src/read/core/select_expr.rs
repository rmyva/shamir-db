//! SelectExpr — simple expressions for computed fields.

use serde::de::{Error as _, IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

use crate::read::filter::{FilterExpr, FilterExprOp, FilterValue};
use crate::read::FieldTarget;
use crate::wire::codec::{is_wire_mode, serialize_indexed, WireCodec};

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

impl Serialize for SelectExpr {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !is_wire_mode() {
            return Err(serde::ser::Error::custom(
                "SelectExpr requires numeric wire encoding",
            ));
        }
        #[derive(Serialize)]
        enum Repr<'a> {
            Add {
                left: &'a SelectExpr,
                right: &'a SelectExpr,
            },
            Sub {
                left: &'a SelectExpr,
                right: &'a SelectExpr,
            },
            Mul {
                left: &'a SelectExpr,
                right: &'a SelectExpr,
            },
            Div {
                left: &'a SelectExpr,
                right: &'a SelectExpr,
            },
            Field {
                path: &'a FieldTarget,
            },
            Literal {
                value: &'a SelectExprValue,
            },
        }
        let repr = match self {
            Self::Add { left, right } => Repr::Add {
                left: left.as_ref(),
                right: right.as_ref(),
            },
            Self::Sub { left, right } => Repr::Sub {
                left: left.as_ref(),
                right: right.as_ref(),
            },
            Self::Mul { left, right } => Repr::Mul {
                left: left.as_ref(),
                right: right.as_ref(),
            },
            Self::Div { left, right } => Repr::Div {
                left: left.as_ref(),
                right: right.as_ref(),
            },
            Self::Field { path } => Repr::Field { path },
            Self::Literal { value } => Repr::Literal { value },
        };
        serialize_indexed(&repr, serializer)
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
                let p = map.next_value::<BinaryPayload>()?;
                SelectExpr::Add {
                    left: p.left,
                    right: p.right,
                }
            }
            1 => {
                let p = map.next_value::<BinaryPayload>()?;
                SelectExpr::Sub {
                    left: p.left,
                    right: p.right,
                }
            }
            2 => {
                let p = map.next_value::<BinaryPayload>()?;
                SelectExpr::Mul {
                    left: p.left,
                    right: p.right,
                }
            }
            3 => {
                let p = map.next_value::<BinaryPayload>()?;
                SelectExpr::Div {
                    left: p.left,
                    right: p.right,
                }
            }
            4 => {
                let p = map.next_value::<FieldPayload>()?;
                SelectExpr::Field { path: p.path }
            }
            5 => {
                let p = map.next_value::<LiteralPayload>()?;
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
        deserializer.deserialize_any(SelectExprVisitor)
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
#[derive(Debug, Clone, PartialEq, WireCodec)]
#[serde(remote = "Self", untagged)]
#[wire_codec(crate = "crate")]
pub enum SelectExprValue {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
}
