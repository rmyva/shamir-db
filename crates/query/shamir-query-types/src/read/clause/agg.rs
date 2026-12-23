//! Aggregation types — AggFunc and AggregateField.

use serde::de::{Error as _, IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

use crate::read::filter::filter_enum::numeric_serde::NumericKeys;
use crate::read::IdPath;
use crate::wire::codec::external_enum::{
    EXTERNAL_ENUM_INVALID_IDENTIFIER, EXTERNAL_ENUM_INVALID_SHAPE, EXTERNAL_ENUM_MULTIPLE_ENTRIES,
};
use crate::wire::codec::serialize_indexed;

/// Aggregation functions
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AggFunc {
    Count,
    Sum,
    Avg,
    Min,
    Max,
}

impl Serialize for AggFunc {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u32(match self {
            Self::Count => 0,
            Self::Sum => 1,
            Self::Avg => 2,
            Self::Min => 3,
            Self::Max => 4,
        })
    }
}

struct AggFuncVisitor;
impl<'de> Visitor<'de> for AggFuncVisitor {
    type Value = AggFunc;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a numeric aggregate function identifier")
    }
    fn visit_u8<E: serde::de::Error>(self, id: u8) -> Result<Self::Value, E> {
        self.visit_u64(u64::from(id))
    }
    fn visit_u16<E: serde::de::Error>(self, id: u16) -> Result<Self::Value, E> {
        self.visit_u64(u64::from(id))
    }
    fn visit_u32<E: serde::de::Error>(self, id: u32) -> Result<Self::Value, E> {
        self.visit_u64(u64::from(id))
    }
    fn visit_u64<E: serde::de::Error>(self, id: u64) -> Result<Self::Value, E> {
        match id {
            0 => Ok(AggFunc::Count),
            1 => Ok(AggFunc::Sum),
            2 => Ok(AggFunc::Avg),
            3 => Ok(AggFunc::Min),
            4 => Ok(AggFunc::Max),
            _ => Err(E::custom("unknown aggregate function identifier")),
        }
    }
    fn visit_u128<E: serde::de::Error>(self, id: u128) -> Result<Self::Value, E> {
        u64::try_from(id)
            .map_err(|_| E::custom("unknown aggregate function identifier"))
            .and_then(|id| self.visit_u64(id))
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
    fn visit_borrowed_str<E: serde::de::Error>(self, _: &'de str) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }
    fn visit_string<E: serde::de::Error>(self, _: String) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }
    fn visit_bytes<E: serde::de::Error>(self, _: &[u8]) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }
    fn visit_borrowed_bytes<E: serde::de::Error>(self, _: &'de [u8]) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }
    fn visit_byte_buf<E: serde::de::Error>(self, _: Vec<u8>) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
    }
}

impl<'de> Deserialize<'de> for AggFunc {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(AggFuncVisitor)
    }
}

/// Field for aggregation
#[derive(Debug, Clone, PartialEq)]
pub enum AggregateField {
    /// Regular field
    Field(IdPath),
    /// All fields (*)
    All,
}

impl Serialize for AggregateField {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        enum Repr<'a> {
            Field(&'a IdPath),
            All,
        }
        let repr = match self {
            Self::Field(path) => Repr::Field(path),
            Self::All => Repr::All,
        };
        serialize_indexed(&repr, serializer)
    }
}

struct VariantId(u64);
impl<'de> Deserialize<'de> for VariantId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct IdVisitor;
        impl Visitor<'_> for IdVisitor {
            type Value = VariantId;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an unsigned aggregate-field variant identifier")
            }
            fn visit_u8<E: serde::de::Error>(self, id: u8) -> Result<Self::Value, E> {
                Ok(VariantId(u64::from(id)))
            }
            fn visit_u16<E: serde::de::Error>(self, id: u16) -> Result<Self::Value, E> {
                Ok(VariantId(u64::from(id)))
            }
            fn visit_u32<E: serde::de::Error>(self, id: u32) -> Result<Self::Value, E> {
                Ok(VariantId(u64::from(id)))
            }
            fn visit_u64<E: serde::de::Error>(self, id: u64) -> Result<Self::Value, E> {
                Ok(VariantId(id))
            }
            fn visit_u128<E: serde::de::Error>(self, id: u128) -> Result<Self::Value, E> {
                u64::try_from(id)
                    .map(VariantId)
                    .map_err(|_| E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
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
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_string<E: serde::de::Error>(self, _: String) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_bytes<E: serde::de::Error>(self, _: &[u8]) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_byte_buf<E: serde::de::Error>(self, _: Vec<u8>) -> Result<Self::Value, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
        }
        deserializer.deserialize_identifier(IdVisitor)
    }
}

struct AggregateFieldVisitor;
impl<'de> Visitor<'de> for AggregateFieldVisitor {
    type Value = AggregateField;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a numeric aggregate-field variant")
    }
    fn visit_u8<E: serde::de::Error>(self, id: u8) -> Result<Self::Value, E> {
        self.visit_u64(u64::from(id))
    }
    fn visit_u16<E: serde::de::Error>(self, id: u16) -> Result<Self::Value, E> {
        self.visit_u64(u64::from(id))
    }
    fn visit_u32<E: serde::de::Error>(self, id: u32) -> Result<Self::Value, E> {
        self.visit_u64(u64::from(id))
    }
    fn visit_u64<E: serde::de::Error>(self, id: u64) -> Result<Self::Value, E> {
        match id {
            1 => Ok(AggregateField::All),
            _ => Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER)),
        }
    }
    fn visit_u128<E: serde::de::Error>(self, id: u128) -> Result<Self::Value, E> {
        match id {
            1 => Ok(AggregateField::All),
            _ => Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER)),
        }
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
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }
    fn visit_string<E: serde::de::Error>(self, _: String) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }
    fn visit_bytes<E: serde::de::Error>(self, _: &[u8]) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }
    fn visit_byte_buf<E: serde::de::Error>(self, _: Vec<u8>) -> Result<Self::Value, E> {
        Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let id = map
            .next_key::<VariantId>()?
            .ok_or_else(|| A::Error::custom(EXTERNAL_ENUM_INVALID_SHAPE))?
            .0;
        let value = match id {
            0 => AggregateField::Field(map.next_value::<IdPath>()?),
            _ => return Err(A::Error::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER)),
        };
        if map.next_key::<IgnoredAny>()?.is_some() {
            return Err(A::Error::custom(EXTERNAL_ENUM_MULTIPLE_ENTRIES));
        }
        Ok(value)
    }
}

impl<'de> Deserialize<'de> for AggregateField {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        NumericKeys::new(deserializer).deserialize_any(AggregateFieldVisitor)
    }
}
