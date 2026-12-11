//! Read response row carrier.
//!
//! Untagged generic row payloads retain their named representation; the typed
//! reply arm uses the pinned record-slot envelope in wire mode.

use std::borrow::Cow;
use std::fmt;

use serde::de::{self, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_bytes::ByteBuf;
use shamir_types::types::value::QueryValue;

use num_bigint::BigInt;

use crate::read::receipts::TypedReplyDto;
use crate::wire::codec::is_wire_mode;
use crate::write::InsertedRecord;

/// Read response row.
///
/// `Direct` is the canonical shape for all generic read-path and deserialized
/// rows. `Inserted` carries write-result rows. `IdBytes` carries opaque
/// id-keyed rows. `TypedReply` carries the strict record-slot reply DTO.
#[derive(Debug)]
pub enum QueryRecord {
    /// Projected row produced by the engine read path.
    Direct(QueryValue),
    /// Write-result row carried from a DML operation.
    Inserted(InsertedRecord),
    /// Opaque id-keyed MessagePack bytes for `result_encoding = Id`.
    IdBytes(ByteBuf),
    /// Typed protocol reply DTO, only recognized from the strict numeric envelope.
    TypedReply(TypedReplyDto),
}

impl Clone for QueryRecord {
    fn clone(&self) -> Self {
        match self {
            QueryRecord::Direct(v) => Self::Direct(v.clone()),
            QueryRecord::Inserted(rec) => Self::Inserted(rec.clone()),
            QueryRecord::IdBytes(bytes) => Self::IdBytes(bytes.clone()),
            QueryRecord::TypedReply(reply) => Self::TypedReply(reply.clone()),
        }
    }
}

impl Serialize for QueryRecord {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            QueryRecord::Direct(value) => value.serialize(serializer),
            QueryRecord::Inserted(record) => record.serialize(serializer),
            QueryRecord::IdBytes(bytes) => bytes.serialize(serializer),
            QueryRecord::TypedReply(reply) if is_wire_mode() => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&reply.reply_type_id().id(), &TypedReplyPayload(reply))?;
                map.end()
            }
            QueryRecord::TypedReply(reply) => reply.serialize_payload(serializer),
        }
    }
}

struct TypedReplyPayload<'a>(&'a TypedReplyDto);

impl Serialize for TypedReplyPayload<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize_payload(serializer)
    }
}

struct QueryRecordVisitor {
    wire_mode: bool,
}

impl<'de> Visitor<'de> for QueryRecordVisitor {
    type Value = QueryRecord;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a QueryRecord (map/value or binary bytes)")
    }

    fn visit_bytes<E: de::Error>(self, bytes: &[u8]) -> Result<QueryRecord, E> {
        Ok(QueryRecord::IdBytes(ByteBuf::from(bytes)))
    }

    fn visit_byte_buf<E: de::Error>(self, bytes: Vec<u8>) -> Result<QueryRecord, E> {
        Ok(QueryRecord::IdBytes(ByteBuf::from(bytes)))
    }

    fn visit_bool<E: de::Error>(self, value: bool) -> Result<QueryRecord, E> {
        Ok(QueryRecord::Direct(QueryValue::Bool(value)))
    }

    fn visit_i64<E: de::Error>(self, value: i64) -> Result<QueryRecord, E> {
        Ok(QueryRecord::Direct(QueryValue::Int(value)))
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> Result<QueryRecord, E> {
        if value <= i64::MAX as u64 {
            Ok(QueryRecord::Direct(QueryValue::Int(value as i64)))
        } else {
            Ok(QueryRecord::Direct(QueryValue::Big(BigInt::from(value))))
        }
    }

    fn visit_f64<E: de::Error>(self, value: f64) -> Result<QueryRecord, E> {
        if !value.is_finite() {
            return Err(de::Error::custom("non-finite float in QueryRecord"));
        }
        Ok(QueryRecord::Direct(QueryValue::F64(value)))
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<QueryRecord, E> {
        Ok(QueryRecord::Direct(QueryValue::Str(value.to_owned())))
    }

    fn visit_string<E: de::Error>(self, value: String) -> Result<QueryRecord, E> {
        Ok(QueryRecord::Direct(QueryValue::Str(value)))
    }

    fn visit_unit<E: de::Error>(self) -> Result<QueryRecord, E> {
        Ok(QueryRecord::Direct(QueryValue::Null))
    }

    fn visit_none<E: de::Error>(self) -> Result<QueryRecord, E> {
        Ok(QueryRecord::Direct(QueryValue::Null))
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<QueryRecord, D::Error> {
        Deserialize::deserialize(deserializer)
    }

    fn visit_seq<A: de::SeqAccess<'de>>(self, seq: A) -> Result<QueryRecord, A::Error> {
        let value = QueryValue::deserialize(de::value::SeqAccessDeserializer::new(seq))?;
        Ok(QueryRecord::Direct(value))
    }

    fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        let Some(key) = map.next_key::<QueryRecordMapKey>()? else {
            let value = QueryValue::deserialize(de::value::MapAccessDeserializer::new(map))?;
            return Ok(QueryRecord::Direct(value));
        };
        match key {
            QueryRecordMapKey::Field(first_key) => direct_record_map(first_key, map),
            QueryRecordMapKey::ReplyType(id)
                if self.wire_mode && matches!(id, 3 | 4 | 5 | 6 | 7) =>
            {
                typed_reply_record(id, map)
            }
            QueryRecordMapKey::ReplyType(_) => Err(de::Error::custom(
                crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER,
            )),
        }
    }
}

#[derive(Debug)]
enum QueryRecordMapKey {
    Field(String),
    ReplyType(u64),
}

impl<'de> Deserialize<'de> for QueryRecordMapKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(QueryRecordMapKeyVisitor)
    }
}

struct QueryRecordMapKeyVisitor;

impl<'de> Visitor<'de> for QueryRecordMapKeyVisitor {
    type Value = QueryRecordMapKey;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a string data key or unsigned reply identifier")
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
        Ok(QueryRecordMapKey::Field(value.to_owned()))
    }

    fn visit_borrowed_str<E: de::Error>(self, value: &'de str) -> Result<Self::Value, E> {
        Ok(QueryRecordMapKey::Field(value.to_owned()))
    }

    fn visit_string<E: de::Error>(self, value: String) -> Result<Self::Value, E> {
        Ok(QueryRecordMapKey::Field(value))
    }

    fn visit_u8<E: de::Error>(self, value: u8) -> Result<Self::Value, E> {
        Ok(QueryRecordMapKey::ReplyType(u64::from(value)))
    }

    fn visit_u16<E: de::Error>(self, value: u16) -> Result<Self::Value, E> {
        Ok(QueryRecordMapKey::ReplyType(u64::from(value)))
    }

    fn visit_u32<E: de::Error>(self, value: u32) -> Result<Self::Value, E> {
        Ok(QueryRecordMapKey::ReplyType(u64::from(value)))
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
        Ok(QueryRecordMapKey::ReplyType(value))
    }

    fn visit_i8<E: de::Error>(self, _: i8) -> Result<Self::Value, E> {
        Err(E::custom(
            crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER,
        ))
    }

    fn visit_i16<E: de::Error>(self, _: i16) -> Result<Self::Value, E> {
        Err(E::custom(
            crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER,
        ))
    }

    fn visit_i32<E: de::Error>(self, _: i32) -> Result<Self::Value, E> {
        Err(E::custom(
            crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER,
        ))
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
        Err(E::custom(
            crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER,
        ))
    }

    fn visit_i128<E: de::Error>(self, _: i128) -> Result<Self::Value, E> {
        Err(E::custom(
            crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER,
        ))
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
        Err(E::custom(
            crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
        ))
    }

    fn visit_f32<E: de::Error>(self, _: f32) -> Result<Self::Value, E> {
        Err(E::custom(
            crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
        ))
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
        Err(E::custom(
            crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
        ))
    }

    fn visit_char<E: de::Error>(self, _: char) -> Result<Self::Value, E> {
        Err(E::custom(
            crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
        ))
    }

    fn visit_bytes<E: de::Error>(self, _: &[u8]) -> Result<Self::Value, E> {
        Err(E::custom(
            crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
        ))
    }

    fn visit_borrowed_bytes<E: de::Error>(self, _: &'de [u8]) -> Result<Self::Value, E> {
        Err(E::custom(
            crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
        ))
    }

    fn visit_byte_buf<E: de::Error>(self, _: Vec<u8>) -> Result<Self::Value, E> {
        Err(E::custom(
            crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
        ))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
        Err(E::custom(
            crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
        ))
    }

    fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
        Err(E::custom(
            crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_SHAPE,
        ))
    }
}

fn direct_record_map<'de, A: de::MapAccess<'de>>(
    first_key: String,
    mut map: A,
) -> Result<QueryRecord, A::Error> {
    let mut fields = shamir_types::types::common::new_map_wc(map.size_hint().unwrap_or(0));
    let first_value = map.next_value::<QueryValue>()?;
    fields.insert(first_key, first_value);
    while let Some((key, value)) = map.next_entry::<String, QueryValue>()? {
        if fields.contains_key(&key) {
            return Err(de::Error::custom(format!("duplicate map key: {key:?}")));
        }
        fields.insert(key, value);
    }
    Ok(QueryRecord::Direct(QueryValue::Map(fields)))
}

fn typed_reply_record<'de, A: de::MapAccess<'de>>(
    id: u64,
    map: A,
) -> Result<QueryRecord, A::Error> {
    let prefixed = ReplyTypeMapAccess { id: Some(id), map };
    TypedReplyDto::deserialize(de::value::MapAccessDeserializer::new(prefixed))
        .map(QueryRecord::TypedReply)
}

struct ReplyTypeMapAccess<A> {
    id: Option<u64>,
    map: A,
}

impl<'de, A: de::MapAccess<'de>> de::MapAccess<'de> for ReplyTypeMapAccess<A> {
    type Error = A::Error;

    fn next_key_seed<K: de::DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Self::Error> {
        match self.id.take() {
            Some(id) => seed
                .deserialize(de::value::U64Deserializer::<A::Error>::new(id))
                .map(Some),
            None => self.map.next_key_seed(seed),
        }
    }

    fn next_value_seed<V: de::DeserializeSeed<'de>>(
        &mut self,
        seed: V,
    ) -> Result<V::Value, Self::Error> {
        self.map.next_value_seed(seed)
    }

    fn size_hint(&self) -> Option<usize> {
        self.map
            .size_hint()
            .map(|len| len.saturating_add(usize::from(self.id.is_some())))
    }
}

impl<'de> Deserialize<'de> for QueryRecord {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        d.deserialize_any(QueryRecordVisitor {
            wire_mode: is_wire_mode(),
        })
    }
}

impl From<QueryValue> for QueryRecord {
    fn from(value: QueryValue) -> Self {
        Self::Direct(value)
    }
}

impl From<InsertedRecord> for QueryRecord {
    fn from(record: InsertedRecord) -> Self {
        Self::Inserted(record)
    }
}

impl QueryRecord {
    /// View this row as a `QueryValue`. Typed replies and opaque id bytes
    /// return `Null`, since they have no generic named-field view.
    pub fn as_value(&self) -> Cow<'_, QueryValue> {
        match self {
            QueryRecord::Direct(value) => Cow::Borrowed(value),
            QueryRecord::Inserted(record) => Cow::Owned(record.fields.clone()),
            QueryRecord::IdBytes(_) | QueryRecord::TypedReply(_) => Cow::Owned(QueryValue::Null),
        }
    }

    /// Borrow a named field from a Direct row only.
    pub fn get_value(&self, key: &str) -> Option<&QueryValue> {
        match self {
            QueryRecord::Direct(value) => value.get(key),
            _ => None,
        }
    }

    /// Clone a named field from Direct or Inserted rows.
    pub fn get_value_owned(&self, key: &str) -> Option<QueryValue> {
        match self {
            QueryRecord::Direct(value) => value.get(key).cloned(),
            QueryRecord::Inserted(record) => record.fields.get(key).cloned(),
            QueryRecord::IdBytes(_) | QueryRecord::TypedReply(_) => None,
        }
    }

    /// Borrow a string field from Direct or Inserted rows.
    pub fn get_value_str(&self, key: &str) -> Option<&str> {
        match self {
            QueryRecord::Direct(value) => value.get(key).and_then(QueryValue::as_str),
            QueryRecord::Inserted(record) => record.fields.get(key).and_then(QueryValue::as_str),
            QueryRecord::IdBytes(_) | QueryRecord::TypedReply(_) => None,
        }
    }

    /// Read a signed integer field from Direct or Inserted rows.
    pub fn get_value_i64(&self, key: &str) -> Option<i64> {
        match self {
            QueryRecord::Direct(value) => value.get(key).and_then(QueryValue::as_i64),
            QueryRecord::Inserted(record) => record.fields.get(key).and_then(QueryValue::as_i64),
            QueryRecord::IdBytes(_) | QueryRecord::TypedReply(_) => None,
        }
    }

    /// Read an unsigned integer field from Direct or Inserted rows.
    pub fn get_value_u64(&self, key: &str) -> Option<u64> {
        match self {
            QueryRecord::Direct(value) => value.get(key).and_then(QueryValue::as_u64),
            QueryRecord::Inserted(record) => record.fields.get(key).and_then(QueryValue::as_u64),
            QueryRecord::IdBytes(_) | QueryRecord::TypedReply(_) => None,
        }
    }

    /// Read a boolean field from Direct or Inserted rows.
    pub fn get_value_bool(&self, key: &str) -> Option<bool> {
        match self {
            QueryRecord::Direct(value) => value.get(key).and_then(QueryValue::as_bool),
            QueryRecord::Inserted(record) => record.fields.get(key).and_then(QueryValue::as_bool),
            QueryRecord::IdBytes(_) | QueryRecord::TypedReply(_) => None,
        }
    }
}

impl PartialEq for QueryRecord {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (QueryRecord::IdBytes(left), QueryRecord::IdBytes(right)) => left == right,
            (QueryRecord::IdBytes(_), _) | (_, QueryRecord::IdBytes(_)) => false,
            (QueryRecord::TypedReply(left), QueryRecord::TypedReply(right)) => left == right,
            (QueryRecord::TypedReply(_), _) | (_, QueryRecord::TypedReply(_)) => false,
            _ => self.as_value() == other.as_value(),
        }
    }
}
