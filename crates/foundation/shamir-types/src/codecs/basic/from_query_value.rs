//! Direct serde deserialization from a [`QueryValue`] tree, with no byte round
//! trip.

use serde::de::value::{Error, MapAccessDeserializer, MapDeserializer, SeqDeserializer};
use serde::de::{DeserializeOwned, Deserializer, IntoDeserializer, Visitor};

use crate::types::value::QueryValue;

/// Deserialize `T` directly from a [`QueryValue`].
pub fn from_query_value<T: DeserializeOwned>(value: &QueryValue) -> Result<T, Error> {
    T::deserialize(QueryValueDeserializer(value))
}

/// The [`Deserializer`] over one [`QueryValue`] tree; not human readable, like
/// the MessagePack decoder.
pub struct QueryValueDeserializer<'a>(pub &'a QueryValue);

impl<'de> IntoDeserializer<'de, Error> for QueryValueDeserializer<'de> {
    type Deserializer = Self;

    fn into_deserializer(self) -> Self {
        self
    }
}

impl<'de> Deserializer<'de> for QueryValueDeserializer<'de> {
    type Error = Error;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match self.0 {
            QueryValue::Null => visitor.visit_unit(),
            QueryValue::Bool(v) => visitor.visit_bool(*v),
            QueryValue::Int(v) => visitor.visit_i64(*v),
            QueryValue::F64(v) => visitor.visit_f64(*v),
            QueryValue::Dec(v) => visitor.visit_string(v.to_string()),
            QueryValue::Big(v) => visitor.visit_string(v.to_string()),
            QueryValue::Str(v) => visitor.visit_borrowed_str(v),
            QueryValue::Bin(v) => visitor.visit_borrowed_bytes(v),
            QueryValue::List(v) => {
                let mut seq =
                    SeqDeserializer::<_, Error>::new(v.iter().map(QueryValueDeserializer));
                let result = visitor.visit_seq(&mut seq)?;
                seq.end()?;
                Ok(result)
            }
            QueryValue::Set(v) => {
                let mut seq =
                    SeqDeserializer::<_, Error>::new(v.iter().map(QueryValueDeserializer));
                let result = visitor.visit_seq(&mut seq)?;
                seq.end()?;
                Ok(result)
            }
            QueryValue::Map(v) => {
                let mut map = MapDeserializer::<_, Error>::new(
                    v.iter()
                        .map(|(k, v)| (k.as_str(), QueryValueDeserializer(v))),
                );
                let result = visitor.visit_map(&mut map)?;
                map.end()?;
                Ok(result)
            }
        }
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match self.0 {
            QueryValue::Null => visitor.visit_none(),
            _ => visitor.visit_some(self),
        }
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        visitor: V,
    ) -> Result<V::Value, Error> {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _: &'static str,
        _: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        match self.0 {
            QueryValue::Str(value) => visitor.visit_enum(value.as_str().into_deserializer()),
            QueryValue::Int(value) => visitor.visit_enum(
                u32::try_from(*value)
                    .map_err(serde::de::Error::custom)?
                    .into_deserializer(),
            ),
            QueryValue::Map(value) if value.len() == 1 => visitor.visit_enum(
                MapAccessDeserializer::new(MapDeserializer::<_, Error>::new(
                    value
                        .iter()
                        .map(|(k, v)| (k.as_str(), QueryValueDeserializer(v))),
                )),
            ),
            _ => Err(serde::de::Error::custom(
                "expected enum identifier or single-entry map",
            )),
        }
    }

    fn is_human_readable(&self) -> bool {
        false
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf unit unit_struct seq tuple tuple_struct map struct identifier ignored_any
    }
}
