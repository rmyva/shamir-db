//! Select types for query projections.

use serde::de::{Error as _, IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

use crate::filter::FilterValue;
use crate::read::filter::filter_enum::numeric_serde::{next_numeric_value, NumericKeys};
use crate::read::{AggFunc, AggregateField, FieldTarget, OutputSlot, SelectExpr};
use crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER;
use crate::wire::codec::serialize_indexed;

/// Called only for a present field; absent input remains None.
/// Deserialize FilterValue directly so JSON null / MessagePack nil become
/// Some(Null), without Option's present-null-to-None normalization.
fn deserialize_aggregate_input<'de, D>(deserializer: D) -> Result<Option<FilterValue>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    FilterValue::deserialize(deserializer).map(Some)
}

impl Serialize for SelectItem {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        enum Repr<'a> {
            All,
            Field {
                path: &'a FieldTarget,
                alias: &'a OutputSlot,
            },
            Aggregate {
                func: &'a AggFunc,
                field: &'a AggregateField,
                #[serde(skip_serializing_if = "Option::is_none")]
                input: &'a Option<FilterValue>,
                alias: &'a OutputSlot,
                distinct: &'a bool,
            },
            CountAll {
                alias: &'a OutputSlot,
            },
            AggregateFn {
                name: &'a String,
                field: &'a AggregateField,
                #[serde(skip_serializing_if = "Option::is_none")]
                input: &'a Option<FilterValue>,
                args: &'a Vec<FilterValue>,
                alias: &'a OutputSlot,
                distinct: &'a bool,
            },
            Function {
                name: &'a String,
                args: &'a Vec<FilterValue>,
                alias: &'a OutputSlot,
            },
            Expression {
                expr: &'a SelectExpr,
                alias: &'a OutputSlot,
            },
        }
        let repr = match self {
            Self::All => Repr::All,
            Self::Field { path, alias } => Repr::Field { path, alias },
            Self::Aggregate {
                func,
                field,
                input,
                alias,
                distinct,
            } => Repr::Aggregate {
                func,
                field,
                input,
                alias,
                distinct,
            },
            Self::CountAll { alias } => Repr::CountAll { alias },
            Self::AggregateFn {
                name,
                field,
                input,
                args,
                alias,
                distinct,
            } => Repr::AggregateFn {
                name,
                field,
                input,
                args,
                alias,
                distinct,
            },
            Self::Function { name, args, alias } => Repr::Function { name, args, alias },
            Self::Expression { expr, alias } => Repr::Expression { expr, alias },
        };
        serialize_indexed(&repr, serializer)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FieldPayload {
    path: FieldTarget,
    alias: OutputSlot,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AggregatePayload {
    func: AggFunc,
    field: AggregateField,
    #[serde(default, deserialize_with = "deserialize_aggregate_input")]
    input: Option<FilterValue>,
    alias: OutputSlot,
    #[serde(default)]
    distinct: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CountPayload {
    alias: OutputSlot,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AggregateFnPayload {
    name: String,
    field: AggregateField,
    #[serde(default, deserialize_with = "deserialize_aggregate_input")]
    input: Option<FilterValue>,
    #[serde(default)]
    args: Vec<FilterValue>,
    alias: OutputSlot,
    #[serde(default)]
    distinct: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FunctionPayload {
    name: String,
    #[serde(default)]
    args: Vec<FilterValue>,
    alias: OutputSlot,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ExpressionPayload {
    expr: SelectExpr,
    alias: OutputSlot,
}

struct SelectItemVariantId(u64);

impl<'de> Deserialize<'de> for SelectItemVariantId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct IdVisitor;
        impl<'de> Visitor<'de> for IdVisitor {
            type Value = SelectItemVariantId;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an unsigned select-item variant identifier")
            }
            fn visit_u8<E: serde::de::Error>(self, v: u8) -> Result<Self::Value, E> {
                Ok(SelectItemVariantId(u64::from(v)))
            }
            fn visit_u16<E: serde::de::Error>(self, v: u16) -> Result<Self::Value, E> {
                Ok(SelectItemVariantId(u64::from(v)))
            }
            fn visit_u32<E: serde::de::Error>(self, v: u32) -> Result<Self::Value, E> {
                Ok(SelectItemVariantId(u64::from(v)))
            }
            fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> {
                Ok(SelectItemVariantId(v))
            }
            fn visit_u128<E: serde::de::Error>(self, v: u128) -> Result<Self::Value, E> {
                u64::try_from(v).map(SelectItemVariantId).map_err(E::custom)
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

struct SelectItemVisitor;
impl<'de> Visitor<'de> for SelectItemVisitor {
    type Value = SelectItem;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a numeric select-item variant")
    }
    fn visit_u8<E: serde::de::Error>(self, id: u8) -> Result<SelectItem, E> {
        self.visit_u64(u64::from(id))
    }
    fn visit_u16<E: serde::de::Error>(self, id: u16) -> Result<SelectItem, E> {
        self.visit_u64(u64::from(id))
    }
    fn visit_u32<E: serde::de::Error>(self, id: u32) -> Result<SelectItem, E> {
        self.visit_u64(u64::from(id))
    }
    fn visit_u64<E: serde::de::Error>(self, id: u64) -> Result<SelectItem, E> {
        if id == 0 {
            Ok(SelectItem::All)
        } else {
            Err(E::custom("select item payload requires map form"))
        }
    }
    fn visit_u128<E: serde::de::Error>(self, id: u128) -> Result<SelectItem, E> {
        u64::try_from(id)
            .map_err(|_| E::custom("unknown select item identifier"))
            .and_then(|id| self.visit_u64(id))
    }
    fn visit_i8<E: serde::de::Error>(self, _: i8) -> Result<SelectItem, E> {
        Err(E::custom("select item identifier must be unsigned"))
    }
    fn visit_i16<E: serde::de::Error>(self, _: i16) -> Result<SelectItem, E> {
        Err(E::custom("select item identifier must be unsigned"))
    }
    fn visit_i32<E: serde::de::Error>(self, _: i32) -> Result<SelectItem, E> {
        Err(E::custom("select item identifier must be unsigned"))
    }
    fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<SelectItem, E> {
        Err(E::custom("select item identifier must be unsigned"))
    }
    fn visit_i128<E: serde::de::Error>(self, _: i128) -> Result<SelectItem, E> {
        Err(E::custom("select item identifier must be unsigned"))
    }
    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, _: A) -> Result<SelectItem, A::Error> {
        Err(A::Error::custom("invalid select item shape"))
    }
    fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<SelectItem, E> {
        Err(E::custom("invalid select item shape"))
    }
    fn visit_f32<E: serde::de::Error>(self, _: f32) -> Result<SelectItem, E> {
        Err(E::custom("invalid select item shape"))
    }
    fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<SelectItem, E> {
        Err(E::custom("invalid select item shape"))
    }
    fn visit_char<E: serde::de::Error>(self, _: char) -> Result<SelectItem, E> {
        Err(E::custom("invalid select item shape"))
    }
    fn visit_str<E: serde::de::Error>(self, _: &str) -> Result<SelectItem, E> {
        Err(E::custom("invalid select item shape"))
    }
    fn visit_borrowed_str<E: serde::de::Error>(self, _: &'de str) -> Result<SelectItem, E> {
        Err(E::custom("invalid select item shape"))
    }
    fn visit_string<E: serde::de::Error>(self, _: String) -> Result<SelectItem, E> {
        Err(E::custom("invalid select item shape"))
    }
    fn visit_bytes<E: serde::de::Error>(self, _: &[u8]) -> Result<SelectItem, E> {
        Err(E::custom("invalid select item shape"))
    }
    fn visit_borrowed_bytes<E: serde::de::Error>(self, _: &'de [u8]) -> Result<SelectItem, E> {
        Err(E::custom("invalid select item shape"))
    }
    fn visit_byte_buf<E: serde::de::Error>(self, _: Vec<u8>) -> Result<SelectItem, E> {
        Err(E::custom("invalid select item shape"))
    }
    fn visit_unit<E: serde::de::Error>(self) -> Result<SelectItem, E> {
        Err(E::custom("invalid select item shape"))
    }
    fn visit_none<E: serde::de::Error>(self) -> Result<SelectItem, E> {
        Err(E::custom("invalid select item shape"))
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<SelectItem, A::Error> {
        let id = map
            .next_key::<SelectItemVariantId>()?
            .ok_or_else(|| A::Error::custom("empty select item map"))?
            .0;
        let value = match id {
            0 => return Err(A::Error::custom("All must use the bare unit tag")),
            1 => {
                let p = next_numeric_value::<FieldPayload, _>(&mut map)?;
                SelectItem::Field {
                    path: p.path,
                    alias: p.alias,
                }
            }
            2 => {
                let p = next_numeric_value::<AggregatePayload, _>(&mut map)?;
                SelectItem::Aggregate {
                    func: p.func,
                    field: p.field,
                    input: p.input,
                    alias: p.alias,
                    distinct: p.distinct,
                }
            }
            3 => {
                let p = next_numeric_value::<CountPayload, _>(&mut map)?;
                SelectItem::CountAll { alias: p.alias }
            }
            4 => {
                let p = next_numeric_value::<AggregateFnPayload, _>(&mut map)?;
                SelectItem::AggregateFn {
                    name: p.name,
                    field: p.field,
                    input: p.input,
                    args: p.args,
                    alias: p.alias,
                    distinct: p.distinct,
                }
            }
            5 => {
                let p = next_numeric_value::<FunctionPayload, _>(&mut map)?;
                SelectItem::Function {
                    name: p.name,
                    args: p.args,
                    alias: p.alias,
                }
            }
            6 => {
                let p = next_numeric_value::<ExpressionPayload, _>(&mut map)?;
                SelectItem::Expression {
                    expr: p.expr,
                    alias: p.alias,
                }
            }
            _ => return Err(A::Error::custom("unknown select item identifier")),
        };
        if map.next_key::<IgnoredAny>()?.is_some() {
            return Err(A::Error::custom(
                "select item map must have exactly one entry",
            ));
        }
        Ok(value)
    }
}
impl<'de> Deserialize<'de> for SelectItem {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        NumericKeys::new(deserializer).deserialize_any(SelectItemVisitor)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Select {
    /// Select items (fields, aggregations, expressions)
    pub items: Vec<SelectItem>,
    /// Return distinct results
    pub distinct: bool,
}

impl Serialize for Select {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        validate_select_items(&self.items).map_err(serde::ser::Error::custom)?;
        #[derive(Serialize)]
        struct Repr<'a> {
            items: &'a [SelectItem],
            #[serde(default)]
            distinct: bool,
        }
        serialize_indexed(
            &Repr {
                items: &self.items,
                distinct: self.distinct,
            },
            serializer,
        )
    }
}

impl<'de> Deserialize<'de> for Select {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Repr {
            items: Vec<SelectItem>,
            #[serde(default)]
            distinct: bool,
        }
        let repr = Repr::deserialize(NumericKeys::new(deserializer))?;
        validate_select_items(&repr.items).map_err(serde::de::Error::custom)?;
        Ok(Select {
            items: repr.items,
            distinct: repr.distinct,
        })
    }
}

impl Select {
    /// Select all fields (SELECT *)
    pub fn all() -> Self {
        Select {
            items: vec![SelectItem::All],
            distinct: false,
        }
    }

    /// Select specific fields
    pub fn fields(fields: impl IntoIterator<Item = FieldTarget>) -> Self {
        Select {
            items: fields
                .into_iter()
                .enumerate()
                .map(|(slot, path)| SelectItem::Field {
                    path,
                    alias: OutputSlot(slot as u64),
                })
                .collect(),
            distinct: false,
        }
    }

    /// Add distinct modifier
    pub fn distinct(mut self) -> Self {
        self.distinct = true;
        self
    }
}

fn validate_select_items(items: &[SelectItem]) -> Result<(), &'static str> {
    if items.iter().any(|item| matches!(item, SelectItem::All)) {
        if items.len() != 1 {
            return Err("All cannot be combined with other select items");
        }
        return Ok(());
    }
    for (ordinal, item) in items.iter().enumerate() {
        let alias = match item {
            SelectItem::All => unreachable!(),
            SelectItem::Field { alias, .. }
            | SelectItem::Aggregate { alias, .. }
            | SelectItem::CountAll { alias }
            | SelectItem::AggregateFn { alias, .. }
            | SelectItem::Function { alias, .. }
            | SelectItem::Expression { alias, .. } => alias,
        };
        if alias.0 != ordinal as u64 {
            return Err("select item alias must equal its declaration-order ordinal");
        }
    }
    Ok(())
}

/// Single select item
#[derive(Debug, Clone, PartialEq)]
pub enum SelectItem {
    /// Select all fields (*)
    All,

    /// Select a field with an output slot
    Field {
        path: FieldTarget,
        alias: OutputSlot,
    },

    /// Aggregation function
    Aggregate {
        func: AggFunc,
        field: AggregateField,
        /// Per-row input; when present, replaces `field` as the value source.
        /// Uses the projection evaluator's FilterValue model to support refs and params.
        /// Missing input uses the legacy field/All source and is omitted on serialization.
        /// Present null is a literal NULL expression, not a missing input.
        input: Option<FilterValue>,
        alias: OutputSlot,
        distinct: bool,
    },

    /// Count all records
    CountAll { alias: OutputSlot },

    /// Library aggregate dispatched by name through the funclib aggregate
    /// registry (`median`, `mode`, `stddev`, `variance`, `percentile`,
    /// `count_distinct`, `string_agg`, `array_agg`, …).
    ///
    /// Distinct from [`SelectItem::Aggregate`], whose `func` is the closed
    /// fast-path set (`Count/Sum/Avg/Min/Max`). This variant carries a plain
    /// (non-folder-qualified) aggregate name resolved at execution time.
    AggregateFn {
        /// Aggregate name (plain, e.g. `"median"`).
        name: String,
        field: AggregateField,
        /// Per-row input; when present, replaces `field` as the value source.
        /// Uses the projection evaluator's FilterValue model to support refs and params.
        /// Missing input uses the legacy field/All source and is omitted on serialization.
        /// Present null is a literal NULL expression, not a missing input.
        input: Option<FilterValue>,
        /// Static parameters for parameterised aggregates (e.g. `percentile`'s
        /// `p`, `string_agg`'s `sep`). Must be literal `FilterValue`s —
        /// dynamic `$ref`/`$fn`/etc. are rejected at execution time. Mirrors
        /// [`SelectItem::Function`]'s `args` field shape.
        args: Vec<FilterValue>,
        alias: OutputSlot,
        distinct: bool,
    },

    /// Scalar (row-level) function call in the projection, dispatched by name
    /// through the funclib scalar registry (`strings/upper`, `math/abs`, …).
    /// `args` reuse the filter value model — `$ref` field references, literals,
    /// and nested `$fn` calls — and are resolved per record against that row.
    Function {
        /// Folder-qualified scalar function name (e.g. `"strings/upper"`).
        name: String,
        args: Vec<FilterValue>,
        alias: OutputSlot,
    },

    /// Expression (computed fields) — a simple arithmetic expression tree
    /// (`SelectExpr`: `Add`/`Sub`/`Mul`/`Div` over field refs and literals)
    /// evaluated in the projection. #1024 (follow-up to F-26 / #819):
    /// evaluated by translating `SelectExpr` into the equivalent
    /// `FilterValue::Expr` shape (`SelectExpr::to_filter_value`) and routing
    /// it through the SAME `resolve_filter_query` pipeline
    /// `SelectItem::Function`'s `args` already use — see
    /// `crates/engine/shamir-engine/src/query/read/select_projection.rs`'s
    /// `SelectProjection::new` and `crates/engine/shamir-engine/src/query/read/
    /// aggregate.rs`'s `build_aggregate_object`.
    Expression { expr: SelectExpr, alias: OutputSlot },
}
