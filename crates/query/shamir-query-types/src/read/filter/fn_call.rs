//! System function call ($fn).

use serde::de::{Error, MapAccess, SeqAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

use super::FilterValue;
use crate::read::filter::filter_enum::numeric_serde::next_numeric_value;
use crate::wire::codec::entry::{context_member, context_member_error};
use crate::wire::codec::external_enum::{
    EXTERNAL_ENUM_INVALID_IDENTIFIER, EXTERNAL_ENUM_INVALID_SHAPE, EXTERNAL_ENUM_MULTIPLE_ENTRIES,
};

/// System function call ($fn).
///
/// Supports both simple (no args) and complex (with args) forms.
///
/// # Examples
///
/// ```text
/// // Simple (no args)
/// { "$fn": "NOW" }
/// { "$fn": "UUID" }
///
/// // With args
/// { "$fn": { "name": "COALESCE", "args": [null, "default"] } }
/// { "$fn": { "name": "SUBSTRING", "args": [{ "$ref": "name" }, 0, 10] } }
/// ```
#[derive(Debug, Clone, PartialEq)]
pub enum FnCall {
    /// Simple form: just function name (no arguments)
    Simple(String),
    /// Complex form: name + arguments
    Complex {
        name: String,
        args: Vec<FilterValue>,
    },
}

/// Numeric payload mirror of [`FnCall::Complex`] (context parity with the
/// former generated codec).
#[derive(Deserialize)]
struct __WireCodecFnCallComplexPayload {
    name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    args: Vec<FilterValue>,
}

struct __WireCodecFnCallComplexRef<'a> {
    name: &'a String,
    args: &'a Vec<FilterValue>,
}

impl Serialize for __WireCodecFnCallComplexRef<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let len = 1 + usize::from(!self.args.is_empty());
        let mut map = serializer.serialize_map(Some(len))?;
        map.serialize_entry(&0u64, self.name)?;
        if !self.args.is_empty() {
            map.serialize_entry(&1u64, self.args)?;
        }
        map.end()
    }
}

fn write_variant<S: Serializer>(
    serializer: S,
    id: u64,
    payload: &impl Serialize,
) -> Result<S::Ok, S::Error> {
    let mut map = serializer.serialize_map(Some(1))?;
    map.serialize_entry(&id, payload)?;
    map.end()
}

impl Serialize for FnCall {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            // Simple emits the string payload directly: {0: name}.
            FnCall::Simple(name) => write_variant(serializer, 0, name),
            FnCall::Complex { name, args } => {
                write_variant(serializer, 1, &__WireCodecFnCallComplexRef { name, args })
            }
        }
    }
}

struct Id(u64);

impl<'de> Deserialize<'de> for Id {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct IdVisitor;
        impl<'de> Visitor<'de> for IdVisitor {
            type Value = Id;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("unsigned enum identifier")
            }
            fn visit_u8<E: Error>(self, id: u8) -> Result<Id, E> {
                Ok(Id(u64::from(id)))
            }
            fn visit_u16<E: Error>(self, id: u16) -> Result<Id, E> {
                Ok(Id(u64::from(id)))
            }
            fn visit_u32<E: Error>(self, id: u32) -> Result<Id, E> {
                Ok(Id(u64::from(id)))
            }
            fn visit_u64<E: Error>(self, id: u64) -> Result<Id, E> {
                Ok(Id(id))
            }
            fn visit_i8<E: Error>(self, _: i8) -> Result<Id, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_i16<E: Error>(self, _: i16) -> Result<Id, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_i32<E: Error>(self, _: i32) -> Result<Id, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_i64<E: Error>(self, _: i64) -> Result<Id, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_i128<E: Error>(self, _: i128) -> Result<Id, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_str<E: Error>(self, _: &str) -> Result<Id, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_borrowed_str<E: Error>(self, _: &'de str) -> Result<Id, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_string<E: Error>(self, _: String) -> Result<Id, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_bytes<E: Error>(self, _: &[u8]) -> Result<Id, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_borrowed_bytes<E: Error>(self, _: &'de [u8]) -> Result<Id, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_byte_buf<E: Error>(self, _: Vec<u8>) -> Result<Id, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
        }
        Deserializer::deserialize_identifier(d, IdVisitor)
    }
}

impl<'de> Deserialize<'de> for FnCall {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct V;
        impl V {
            fn payload_variant<E: Error>(id: u64) -> Result<FnCall, E> {
                let name = if id == 0 { "Simple" } else { "Complex" };
                Err(context_member_error(
                    "FnCall",
                    id,
                    Some(name),
                    EXTERNAL_ENUM_INVALID_SHAPE,
                ))
            }
        }
        impl<'de> Visitor<'de> for V {
            type Value = FnCall;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("unsigned enum id or one-entry map")
            }
            fn visit_u8<E: Error>(self, id: u8) -> Result<FnCall, E> {
                self.visit_u64(u64::from(id))
            }
            fn visit_u16<E: Error>(self, id: u16) -> Result<FnCall, E> {
                self.visit_u64(u64::from(id))
            }
            fn visit_u32<E: Error>(self, id: u32) -> Result<FnCall, E> {
                self.visit_u64(u64::from(id))
            }
            fn visit_u64<E: Error>(self, id: u64) -> Result<FnCall, E> {
                match id {
                    0 | 1 => Self::payload_variant(id),
                    _ => Err(context_member_error(
                        "FnCall",
                        id,
                        None,
                        EXTERNAL_ENUM_INVALID_IDENTIFIER,
                    )),
                }
            }
            fn visit_i8<E: Error>(self, _: i8) -> Result<FnCall, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_i16<E: Error>(self, _: i16) -> Result<FnCall, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_i32<E: Error>(self, _: i32) -> Result<FnCall, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_i64<E: Error>(self, _: i64) -> Result<FnCall, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_i128<E: Error>(self, _: i128) -> Result<FnCall, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_IDENTIFIER))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<FnCall, A::Error> {
                let id = map
                    .next_key::<Id>()?
                    .ok_or_else(|| A::Error::custom(EXTERNAL_ENUM_INVALID_SHAPE))?
                    .0;
                let value = match id {
                    0 => map
                        .next_value::<String>()
                        .map(FnCall::Simple)
                        .map_err(|error| context_member("FnCall", 0, Some("Simple"), error)),
                    1 => next_numeric_value::<__WireCodecFnCallComplexPayload, _>(&mut map)
                        .map(|payload| FnCall::Complex {
                            name: payload.name,
                            args: payload.args,
                        })
                        .map_err(|error| context_member("FnCall", 1, Some("Complex"), error)),
                    _ => Err(context_member_error(
                        "FnCall",
                        id,
                        None,
                        EXTERNAL_ENUM_INVALID_IDENTIFIER,
                    )),
                }?;
                if map.next_key::<serde::de::IgnoredAny>()?.is_some() {
                    return Err(context_member_error(
                        "FnCall",
                        id,
                        None,
                        EXTERNAL_ENUM_MULTIPLE_ENTRIES,
                    ));
                }
                Ok(value)
            }
            fn visit_seq<A: SeqAccess<'de>>(self, _: A) -> Result<FnCall, A::Error> {
                Err(A::Error::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_bool<E: Error>(self, _: bool) -> Result<FnCall, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_f32<E: Error>(self, _: f32) -> Result<FnCall, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_f64<E: Error>(self, _: f64) -> Result<FnCall, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_char<E: Error>(self, _: char) -> Result<FnCall, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_str<E: Error>(self, _: &str) -> Result<FnCall, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_borrowed_str<E: Error>(self, _: &'de str) -> Result<FnCall, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_string<E: Error>(self, _: String) -> Result<FnCall, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_bytes<E: Error>(self, _: &[u8]) -> Result<FnCall, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_borrowed_bytes<E: Error>(self, _: &'de [u8]) -> Result<FnCall, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_byte_buf<E: Error>(self, _: Vec<u8>) -> Result<FnCall, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_unit<E: Error>(self) -> Result<FnCall, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
            fn visit_none<E: Error>(self) -> Result<FnCall, E> {
                Err(E::custom(EXTERNAL_ENUM_INVALID_SHAPE))
            }
        }
        Deserializer::deserialize_any(deserializer, V)
    }
}

impl FnCall {
    /// Create a simple function call (no args)
    pub fn simple(name: impl Into<String>) -> Self {
        FnCall::Simple(name.into())
    }

    /// Create a complex function call with args
    pub fn complex(name: impl Into<String>, args: Vec<FilterValue>) -> Self {
        FnCall::Complex {
            name: name.into(),
            args,
        }
    }

    /// Get the function name
    pub fn name(&self) -> &str {
        match self {
            FnCall::Simple(name) => name,
            FnCall::Complex { name, .. } => name,
        }
    }

    /// Get the arguments (empty for simple form)
    pub fn args(&self) -> &[FilterValue] {
        match self {
            FnCall::Simple(_) => &[],
            FnCall::Complex { args, .. } => args,
        }
    }

    /// Row-10 closed argument shapes: pick/omit/object take exactly one array
    /// of literal keys; has_key exactly one literal key; value_nav/exists one
    /// navigation operand; get_path a key array or one navigation operand.
    pub(crate) fn validate_arguments(&self) -> Result<(), &'static str> {
        let (name, args) = match self {
            Self::Simple(name) => (name.as_str(), &[][..]),
            Self::Complex { name, args } => (name.as_str(), args.as_slice()),
        };
        match name.to_ascii_lowercase().as_str() {
            "pick" | "omit" | "object" if args.len() != 1 || !is_key_array(&args[0]) => {
                return Err("function requires one array of literal keys");
            }
            "has_key" if args.len() != 1 || !is_key(&args[0]) => {
                return Err("function requires exactly one literal key");
            }
            "value_nav" | "exists" if args.len() != 1 || !is_navigation(&args[0]) => {
                return Err("function requires one navigation operand");
            }
            "get_path"
                if args.len() != 1 || !(is_key_array(&args[0]) || is_navigation(&args[0])) =>
            {
                return Err("function requires a key array or one navigation operand");
            }
            _ => {}
        }
        Ok(())
    }
}

fn is_key(value: &FilterValue) -> bool {
    matches!(value, FilterValue::LiteralKey { .. })
}

fn is_key_array(value: &FilterValue) -> bool {
    matches!(value, FilterValue::Array(keys) if keys.iter().all(is_key))
}

fn is_navigation(value: &FilterValue) -> bool {
    matches!(value, FilterValue::Navigation { .. })
}
