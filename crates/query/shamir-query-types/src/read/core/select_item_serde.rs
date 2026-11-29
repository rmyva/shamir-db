use serde::{Deserialize, Serialize};

use crate::read::SelectItem;

#[derive(Serialize, Deserialize)]
#[serde(
    remote = "crate::read::SelectItem",
    tag = "type",
    rename_all = "snake_case",
    deny_unknown_fields
)]
enum SelectItemRemote {
    All,
    Field {
        path: crate::filter::FieldPath,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alias: Option<String>,
    },
    Aggregate {
        func: crate::read::AggFunc,
        field: crate::read::AggregateField,
        #[serde(
            default,
            deserialize_with = "deserialize_input",
            skip_serializing_if = "Option::is_none"
        )]
        input: Option<crate::filter::FilterValue>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alias: Option<String>,
        #[serde(default)]
        distinct: bool,
    },
    CountAll {
        alias: Option<String>,
    },
    AggregateFn {
        name: String,
        field: crate::read::AggregateField,
        #[serde(
            default,
            deserialize_with = "deserialize_input",
            skip_serializing_if = "Option::is_none"
        )]
        input: Option<crate::filter::FilterValue>,
        #[serde(default)]
        args: Vec<crate::filter::FilterValue>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alias: Option<String>,
        #[serde(default)]
        distinct: bool,
    },
    Function {
        name: String,
        #[serde(default)]
        args: Vec<crate::filter::FilterValue>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alias: Option<String>,
    },
    Expression {
        expr: crate::read::SelectExpr,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alias: Option<String>,
    },
}

impl Serialize for SelectItem {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if crate::wire::codec::mode::is_wire_mode() {
            return match self {
                Self::All => serializer.serialize_u32(0),
                _ => Err(serde::ser::Error::custom(
                    "only SelectItem::All is supported in wire mode",
                )),
            };
        }
        SelectItemRemote::serialize(self, serializer)
    }
}

impl<'de> Deserialize<'de> for SelectItem {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if !crate::wire::codec::mode::is_wire_mode() {
            return SelectItemRemote::deserialize(deserializer);
        }
        struct IdVisitor;
        impl<'de> serde::de::Visitor<'de> for IdVisitor {
            type Value = SelectItem;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("unsigned SelectItem wire id 0")
            }
            fn visit_u64<E: serde::de::Error>(self, id: u64) -> Result<Self::Value, E> {
                match id {
                    0 => Ok(SelectItem::All),
                    _ => Err(E::custom("unsupported SelectItem wire id")),
                }
            }
            fn visit_i64<E: serde::de::Error>(self, _id: i64) -> Result<Self::Value, E> {
                Err(E::custom("SelectItem wire id must be unsigned"))
            }
            fn visit_i32<E: serde::de::Error>(self, _id: i32) -> Result<Self::Value, E> {
                Err(E::custom("SelectItem wire id must be unsigned"))
            }
            fn visit_str<E: serde::de::Error>(self, _id: &str) -> Result<Self::Value, E> {
                Err(E::custom("SelectItem wire id must be unsigned"))
            }
            fn visit_string<E: serde::de::Error>(self, _id: String) -> Result<Self::Value, E> {
                Err(E::custom("SelectItem wire id must be unsigned"))
            }
            fn visit_u32<E: serde::de::Error>(self, id: u32) -> Result<Self::Value, E> {
                self.visit_u64(u64::from(id))
            }
        }
        deserializer.deserialize_identifier(IdVisitor)
    }
}

fn deserialize_input<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<crate::filter::FilterValue>, D::Error> {
    crate::filter::FilterValue::deserialize(deserializer).map(Some)
}
