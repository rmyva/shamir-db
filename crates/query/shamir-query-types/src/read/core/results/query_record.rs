//! Read response row carrier.
//!
//! Untagged generic row payloads retain their named representation; the typed
//! reply arm uses the pinned record-slot envelope in wire mode.

use std::borrow::Cow;
use std::fmt;
use std::str::FromStr;

use num_bigint::BigInt;
use serde::de::{self, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_bytes::ByteBuf;
use shamir_types::types::common::TMap;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;

use crate::read::receipts::TypedReplyDto;
use crate::read::OutputSlot;
use crate::wire::codec::{is_wire_mode, wire_decode, wire_encode};
use crate::write::{DVal, InsertedRecord};

struct TypedReplyPayload<'a>(&'a TypedReplyDto);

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
    TypedReply(Box<TypedReplyDto>),
    /// Numeric full, star, or DML row (tag 22: BIN `DVal` map + id).
    Full(DVal, Option<RecordId>),
    /// Numeric projection or grouped row.
    Projection(TMap<OutputSlot, DVal>, Option<RecordId>),
    /// Numeric non-map result.
    Result(DVal, Option<RecordId>),
}

impl Clone for QueryRecord {
    fn clone(&self) -> Self {
        match self {
            QueryRecord::Direct(v) => Self::Direct(v.clone()),
            QueryRecord::Inserted(rec) => Self::Inserted(rec.clone()),
            QueryRecord::IdBytes(bytes) => Self::IdBytes(bytes.clone()),
            QueryRecord::TypedReply(reply) => Self::TypedReply(reply.clone()),
            QueryRecord::Full(value, id) => Self::Full(value.clone(), *id),
            QueryRecord::Projection(values, id) => Self::Projection(values.clone(), *id),
            QueryRecord::Result(value, id) => Self::Result(value.clone(), *id),
        }
    }
}

impl Serialize for QueryRecord {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            QueryRecord::Direct(_) if is_wire_mode() => Err(serde::ser::Error::custom(
                "Direct rows require numeric row encoding",
            )),
            QueryRecord::Inserted(_) if is_wire_mode() => Err(serde::ser::Error::custom(
                "Inserted rows require numeric row encoding",
            )),
            QueryRecord::IdBytes(_) if is_wire_mode() => Err(serde::ser::Error::custom(
                "opaque id bytes are not numeric row records",
            )),
            QueryRecord::Direct(value) => value.serialize(serializer),
            QueryRecord::Inserted(record) => record.serialize(serializer),
            QueryRecord::IdBytes(bytes) => bytes.serialize(serializer),
            QueryRecord::TypedReply(reply) if is_wire_mode() => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry(&reply.reply_type_id().id(), &TypedReplyPayload(reply))?;
                map.end()
            }
            QueryRecord::TypedReply(reply) => reply.serialize_payload(serializer),
            QueryRecord::Full(value, id) if is_wire_mode() => {
                if !valid_row_dval(value) {
                    return Err(serde::ser::Error::custom(
                        "write operand is not valid in a row value",
                    ));
                }
                if !matches!(value, DVal::Map(_)) {
                    return Err(serde::ser::Error::custom(
                        "tag 22 row must contain a DVal map",
                    ));
                }
                let encoded = BinaryDValMapRef(value);
                serialize_numeric_record(serializer, 22, &encoded, id.as_ref())
            }
            QueryRecord::Projection(values, id) if is_wire_mode() => {
                if values.values().any(|value| !valid_row_dval(value)) {
                    return Err(serde::ser::Error::custom(
                        "write operand is not valid in a row value",
                    ));
                }
                serialize_numeric_projection(serializer, values, id.as_ref())
            }
            QueryRecord::Result(value, id) if is_wire_mode() => {
                if !valid_row_dval(value) {
                    return Err(serde::ser::Error::custom(
                        "write operand is not valid in a row value",
                    ));
                }
                if matches!(value, DVal::Map(_)) {
                    return Err(serde::ser::Error::custom(
                        "tag 24 row must contain a non-map DVal",
                    ));
                }
                serialize_numeric_record(serializer, 24, value, id.as_ref())
            }
            QueryRecord::Full(value, _) | QueryRecord::Result(value, _) => {
                value.serialize(serializer)
            }
            QueryRecord::Projection(values, _) => values.serialize(serializer),
        }
    }
}

fn valid_row_dval(value: &DVal) -> bool {
    match value {
        DVal::Executable(_) => false,
        DVal::Array(values) => values.iter().all(valid_row_dval),
        DVal::Map(values) => values.values().all(valid_row_dval),
        _ => true,
    }
}

struct BinaryDValMapOwned(DVal);

struct BinaryDValMapRef<'a>(&'a DVal);

impl Serialize for BinaryDValMapRef<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let bytes = wire_encode(self.0).map_err(serde::ser::Error::custom)?;
        serializer.serialize_bytes(&bytes)
    }
}

impl<'de> Deserialize<'de> for BinaryDValMapOwned {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct BinaryVisitor;
        impl<'de> Visitor<'de> for BinaryVisitor {
            type Value = BinaryDValMapOwned;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a BIN containing one DVal map")
            }

            fn visit_bytes<E: de::Error>(self, bytes: &[u8]) -> Result<Self::Value, E> {
                decode_binary_dval_map(bytes)
            }

            fn visit_byte_buf<E: de::Error>(self, bytes: Vec<u8>) -> Result<Self::Value, E> {
                decode_binary_dval_map(&bytes)
            }
        }

        deserializer.deserialize_bytes(BinaryVisitor)
    }
}

fn decode_binary_dval_map<E: de::Error>(bytes: &[u8]) -> Result<BinaryDValMapOwned, E> {
    let value: DVal = wire_decode(bytes).map_err(E::custom)?;
    if !matches!(value, DVal::Map(_)) {
        return Err(E::custom("tag 22 BIN must encode a DVal map"));
    }
    Ok(BinaryDValMapOwned(value))
}
fn serialize_numeric_record<S: Serializer, T: Serialize>(
    serializer: S,
    tag: u64,
    value: &T,
    id: Option<&RecordId>,
) -> Result<S::Ok, S::Error> {
    let mut outer = serializer.serialize_map(Some(1))?;
    outer.serialize_entry(&tag, &NumericRecordPayload { value, id })?;
    outer.end()
}

fn serialize_numeric_projection<S: Serializer>(
    serializer: S,
    values: &TMap<OutputSlot, DVal>,
    id: Option<&RecordId>,
) -> Result<S::Ok, S::Error> {
    let mut outer = serializer.serialize_map(Some(1))?;
    outer.serialize_entry(&23u64, &NumericRecordPayload { value: values, id })?;
    outer.end()
}

struct NumericRecordPayload<'a, T> {
    value: &'a T,
    id: Option<&'a RecordId>,
}

impl<T: Serialize> Serialize for NumericRecordPayload<'_, T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(if self.id.is_some() { 2 } else { 1 }))?;
        map.serialize_entry(&0u64, self.value)?;
        if let Some(id) = self.id {
            map.serialize_entry(&1u64, &id.to_string())?;
        }
        map.end()
    }
}

fn numeric_record<'de, A: de::MapAccess<'de>>(
    id: u64,
    mut map: A,
) -> Result<QueryRecord, A::Error> {
    let payload = match id {
        22 => {
            let payload = map.next_value::<NumericPayload<BinaryDValMapOwned>>()?;
            if !valid_row_dval(&payload.value.0) {
                return Err(de::Error::custom(
                    "write operand is not valid in a row value",
                ));
            }
            QueryRecord::Full(payload.value.0, payload.id)
        }
        23 => {
            let payload = map.next_value::<NumericPayload<ProjectionValues>>()?;
            QueryRecord::Projection(payload.value.0, payload.id)
        }
        24 => {
            let payload = map.next_value::<NumericPayload<DVal>>()?;
            if matches!(&payload.value, DVal::Map(_)) {
                return Err(de::Error::custom("tag 24 row must contain a non-map DVal"));
            }
            if !valid_row_dval(&payload.value) {
                return Err(de::Error::custom(
                    "write operand is not valid in a row value",
                ));
            }
            QueryRecord::Result(payload.value, payload.id)
        }
        _ => return Err(de::Error::custom("unknown numeric row tag")),
    };
    if map.next_key::<QueryRecordMapKey>()?.is_some() {
        return Err(de::Error::custom("numeric row envelope has extra entries"));
    }
    Ok(payload)
}

struct ProjectionValues(TMap<OutputSlot, DVal>);

impl<'de> Deserialize<'de> for ProjectionValues {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ProjectionVisitor;

        impl<'de> Visitor<'de> for ProjectionVisitor {
            type Value = ProjectionValues;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a projection map with unique unsigned output slots")
            }

            fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut values = TMap::default();
                while let Some(key) = map.next_key::<QueryRecordMapKey>()? {
                    let slot = match key {
                        QueryRecordMapKey::ReplyType(slot) => OutputSlot(slot),
                        QueryRecordMapKey::Field(_) => {
                            return Err(de::Error::custom("projection slot keys must be unsigned"));
                        }
                    };
                    if values.contains_key(&slot) {
                        return Err(de::Error::custom("duplicate projection output slot"));
                    }
                    let value = map.next_value::<DVal>()?;
                    if !valid_row_dval(&value) {
                        return Err(de::Error::custom(
                            "write operand is not valid in a row value",
                        ));
                    }
                    values.insert(slot, value);
                }
                Ok(ProjectionValues(values))
            }
        }

        deserializer.deserialize_map(ProjectionVisitor)
    }
}

struct NumericPayload<T> {
    value: T,
    id: Option<RecordId>,
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for NumericPayload<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct PayloadVisitor<T>(std::marker::PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for PayloadVisitor<T> {
            type Value = NumericPayload<T>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a numeric row payload map")
            }
            fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut value = None;
                let mut id = None;
                let mut seen_id = false;
                while let Some(key) = map.next_key::<QueryRecordMapKey>()? {
                    let key = match key {
                        QueryRecordMapKey::ReplyType(key) => key,
                        QueryRecordMapKey::Field(_) => {
                            return Err(de::Error::custom(
                                "numeric row member keys must be unsigned",
                            ));
                        }
                    };
                    match key {
                        0 if value.is_none() => value = Some(map.next_value()?),
                        1 if !seen_id => {
                            seen_id = true;
                            id = Some(map.next_value::<CanonicalRecordId>()?.0)
                        }
                        0 | 1 => return Err(de::Error::custom("duplicate numeric row member")),
                        _ => return Err(de::Error::custom("unknown numeric row member")),
                    }
                }
                Ok(NumericPayload {
                    value: value.ok_or_else(|| de::Error::custom("missing numeric row value"))?,
                    id,
                })
            }
        }
        deserializer.deserialize_map(PayloadVisitor(std::marker::PhantomData))
    }
}

struct CanonicalRecordId(RecordId);

impl<'de> Deserialize<'de> for CanonicalRecordId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct StrictStringVisitor;

        impl<'de> Visitor<'de> for StrictStringVisitor {
            type Value = String;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a UTF-8 string RecordId")
            }

            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                Ok(value.to_owned())
            }

            fn visit_string<E: de::Error>(self, value: String) -> Result<Self::Value, E> {
                Ok(value)
            }
        }

        let value = deserializer.deserialize_any(StrictStringVisitor)?;
        let id = RecordId::from_str(&value).map_err(de::Error::custom)?;
        if id.to_string() != value {
            return Err(de::Error::custom("non-canonical RecordId"));
        }
        Ok(Self(id))
    }
}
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
        if self.wire_mode {
            return Err(E::custom("binary bytes are not numeric row records"));
        }
        Ok(QueryRecord::IdBytes(ByteBuf::from(bytes)))
    }

    fn visit_byte_buf<E: de::Error>(self, bytes: Vec<u8>) -> Result<QueryRecord, E> {
        if self.wire_mode {
            return Err(E::custom("binary bytes are not numeric row records"));
        }
        Ok(QueryRecord::IdBytes(ByteBuf::from(bytes)))
    }

    fn visit_bool<E: de::Error>(self, value: bool) -> Result<QueryRecord, E> {
        if self.wire_mode {
            return Err(E::custom("scalar is not a numeric row record"));
        }
        Ok(QueryRecord::Direct(QueryValue::Bool(value)))
    }

    fn visit_i64<E: de::Error>(self, value: i64) -> Result<QueryRecord, E> {
        if self.wire_mode {
            return Err(E::custom("scalar is not a numeric row record"));
        }
        Ok(QueryRecord::Direct(QueryValue::Int(value)))
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> Result<QueryRecord, E> {
        if self.wire_mode {
            return Err(E::custom("scalar is not a numeric row record"));
        }
        if value <= i64::MAX as u64 {
            Ok(QueryRecord::Direct(QueryValue::Int(value as i64)))
        } else {
            Ok(QueryRecord::Direct(QueryValue::Big(BigInt::from(value))))
        }
    }

    fn visit_f64<E: de::Error>(self, value: f64) -> Result<QueryRecord, E> {
        if self.wire_mode {
            return Err(E::custom("scalar is not a numeric row record"));
        }
        if !value.is_finite() {
            return Err(de::Error::custom("non-finite float in QueryRecord"));
        }
        Ok(QueryRecord::Direct(QueryValue::F64(value)))
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<QueryRecord, E> {
        if self.wire_mode {
            return Err(E::custom("scalar is not a numeric row record"));
        }
        Ok(QueryRecord::Direct(QueryValue::Str(value.to_owned())))
    }

    fn visit_string<E: de::Error>(self, value: String) -> Result<QueryRecord, E> {
        if self.wire_mode {
            return Err(E::custom("scalar is not a numeric row record"));
        }
        Ok(QueryRecord::Direct(QueryValue::Str(value)))
    }

    fn visit_unit<E: de::Error>(self) -> Result<QueryRecord, E> {
        if self.wire_mode {
            return Err(E::custom("null is not a numeric row record"));
        }
        Ok(QueryRecord::Direct(QueryValue::Null))
    }

    fn visit_none<E: de::Error>(self) -> Result<QueryRecord, E> {
        if self.wire_mode {
            return Err(E::custom("null is not a numeric row record"));
        }
        Ok(QueryRecord::Direct(QueryValue::Null))
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<QueryRecord, D::Error> {
        Deserialize::deserialize(deserializer)
    }

    fn visit_seq<A: de::SeqAccess<'de>>(self, seq: A) -> Result<QueryRecord, A::Error> {
        if self.wire_mode {
            return Err(de::Error::custom("sequence is not a numeric row record"));
        }
        let value = QueryValue::deserialize(de::value::SeqAccessDeserializer::new(seq))?;
        Ok(QueryRecord::Direct(value))
    }

    fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
        if self.wire_mode {
            let Some(QueryRecordMapKey::ReplyType(tag)) = map.next_key::<QueryRecordMapKey>()?
            else {
                return Err(de::Error::custom(
                    "numeric row envelope requires an unsigned tag",
                ));
            };
            return match tag {
                22..=24 => numeric_record(tag, map),
                0..=8 | 13 | 18 | 21 | 25 => typed_reply_record(tag, map),
                _ => Err(de::Error::custom(
                    crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER,
                )),
            };
        }
        let Some(key) = map.next_key::<QueryRecordMapKey>()? else {
            let value = QueryValue::deserialize(de::value::MapAccessDeserializer::new(map))?;
            return Ok(QueryRecord::Direct(value));
        };
        match key {
            QueryRecordMapKey::Field(first_key) => direct_record_map(first_key, map),
            QueryRecordMapKey::ReplyType(id) if self.wire_mode && matches!(id, 22..=24) => {
                numeric_record(id, map)
            }
            QueryRecordMapKey::ReplyType(id)
                if self.wire_mode && matches!(id, 0..=8 | 13 | 18 | 21 | 25) =>
            {
                typed_reply_record(id, map)
            }
            QueryRecordMapKey::ReplyType(_) if self.wire_mode => Err(de::Error::custom(
                crate::wire::codec::external_enum::EXTERNAL_ENUM_INVALID_IDENTIFIER,
            )),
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
        .map(|reply| QueryRecord::TypedReply(Box::new(reply)))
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
    /// Build a numeric DML output row from an ID-keyed `DVal` map and the
    /// original record id, if any.
    ///
    /// The engine producer must convert write results into this ID-keyed
    /// carrier (tag 22 BIN `DVal` map + id on the wire). Name-keyed
    /// `QueryValue` payloads are deliberately not converted here — they lack
    /// a safe id-keyed mapping.
    pub fn dml_output(map: DVal, id: Option<RecordId>) -> Result<Self, String> {
        if !matches!(&map, DVal::Map(_)) {
            return Err("DML output row requires a DVal map".to_owned());
        }
        Ok(Self::Full(map, id))
    }

    /// View this row as a `QueryValue`. Typed replies and opaque id bytes
    /// return `Null`, since they have no generic named-field view.
    pub fn as_value(&self) -> Cow<'_, QueryValue> {
        match self {
            QueryRecord::Direct(value) => Cow::Borrowed(value),
            QueryRecord::Inserted(record) => Cow::Owned(record.fields.clone()),
            QueryRecord::Full(_, _) | QueryRecord::Result(_, _) => Cow::Owned(QueryValue::Null),
            QueryRecord::Projection(_, _)
            | QueryRecord::TypedReply(_)
            | QueryRecord::IdBytes(_) => Cow::Owned(QueryValue::Null),
        }
    }

    /// Borrow a named field from a Direct row only.
    pub fn get_value(&self, key: &str) -> Option<&QueryValue> {
        match self {
            QueryRecord::Direct(value) => value.get(key),
            QueryRecord::Inserted(_)
            | QueryRecord::IdBytes(_)
            | QueryRecord::TypedReply(_)
            | QueryRecord::Full(_, _)
            | QueryRecord::Projection(_, _)
            | QueryRecord::Result(_, _) => None,
        }
    }

    /// Clone a named field from Direct or Inserted rows.
    pub fn get_value_owned(&self, key: &str) -> Option<QueryValue> {
        match self {
            QueryRecord::Direct(value) => value.get(key).cloned(),
            QueryRecord::Inserted(record) => record.fields.get(key).cloned(),
            QueryRecord::IdBytes(_)
            | QueryRecord::TypedReply(_)
            | QueryRecord::Full(_, _)
            | QueryRecord::Projection(_, _)
            | QueryRecord::Result(_, _) => None,
        }
    }

    /// Borrow a string field from Direct or Inserted rows.
    pub fn get_value_str(&self, key: &str) -> Option<&str> {
        match self {
            QueryRecord::Direct(value) => value.get(key).and_then(QueryValue::as_str),
            QueryRecord::Inserted(record) => record.fields.get(key).and_then(QueryValue::as_str),
            QueryRecord::IdBytes(_)
            | QueryRecord::TypedReply(_)
            | QueryRecord::Full(_, _)
            | QueryRecord::Projection(_, _)
            | QueryRecord::Result(_, _) => None,
        }
    }

    /// Read a signed integer field from Direct or Inserted rows.
    pub fn get_value_i64(&self, key: &str) -> Option<i64> {
        match self {
            QueryRecord::Direct(value) => value.get(key).and_then(QueryValue::as_i64),
            QueryRecord::Inserted(record) => record.fields.get(key).and_then(QueryValue::as_i64),
            QueryRecord::IdBytes(_)
            | QueryRecord::TypedReply(_)
            | QueryRecord::Full(_, _)
            | QueryRecord::Projection(_, _)
            | QueryRecord::Result(_, _) => None,
        }
    }

    /// Read an unsigned integer field from Direct or Inserted rows.
    pub fn get_value_u64(&self, key: &str) -> Option<u64> {
        match self {
            QueryRecord::Direct(value) => value.get(key).and_then(QueryValue::as_u64),
            QueryRecord::Inserted(record) => record.fields.get(key).and_then(QueryValue::as_u64),
            QueryRecord::IdBytes(_)
            | QueryRecord::TypedReply(_)
            | QueryRecord::Full(_, _)
            | QueryRecord::Projection(_, _)
            | QueryRecord::Result(_, _) => None,
        }
    }

    /// Read a boolean field from Direct or Inserted rows.
    pub fn get_value_bool(&self, key: &str) -> Option<bool> {
        match self {
            QueryRecord::Direct(value) => value.get(key).and_then(QueryValue::as_bool),
            QueryRecord::Inserted(record) => record.fields.get(key).and_then(QueryValue::as_bool),
            QueryRecord::IdBytes(_)
            | QueryRecord::TypedReply(_)
            | QueryRecord::Full(_, _)
            | QueryRecord::Projection(_, _)
            | QueryRecord::Result(_, _) => None,
        }
    }

    /// Decode a numeric row envelope against the producer-side role that the
    /// row's request context declares.
    ///
    /// Generic `Deserialize` stays context-free (tag 22 yields `Full`, tag 23
    /// `Projection`, tag 24 `Result`); this additive API instead validates the
    /// decoded tag/shape strictly against [`ProducerRole`]. A tag-22 map row
    /// decoded under [`ProducerRole::Dml`] is carried by [`QueryRecord::Full`],
    /// identical on the wire to the full/star row.
    pub fn decode_for_producer(bytes: &[u8], role: ProducerRole) -> Result<Self, String> {
        let record = wire_decode::<QueryRecord>(bytes).map_err(|error| error.to_string())?;
        match (&record, role) {
            (QueryRecord::Full(value, _), ProducerRole::Full) => {
                if matches!(value, DVal::Map(_)) {
                    Ok(record)
                } else {
                    Err("tag 22 row must contain a DVal map".to_owned())
                }
            }
            (QueryRecord::Full(value, _), ProducerRole::Dml) => {
                if matches!(value, DVal::Map(_)) {
                    Ok(record)
                } else {
                    Err("tag 22 row must contain a DVal map".to_owned())
                }
            }
            (QueryRecord::Projection(_, _), ProducerRole::Projection) => Ok(record),
            (QueryRecord::Result(value, _), ProducerRole::Scalar) => {
                if matches!(value, DVal::Map(_)) {
                    Err("tag 24 row must contain a non-map DVal".to_owned())
                } else {
                    Ok(record)
                }
            }
            (QueryRecord::TypedReply(_), ProducerRole::TypedReply) => Ok(record),
            _ => Err(format!(
                "row does not match expected producer role {role:?}"
            )),
        }
    }
}

/// Producer-side decode context for numeric row envelopes.
///
/// The request determines which row shape is valid, so decoding with
/// [`QueryRecord::decode_for_producer`] validates the wire tag strictly
/// against the expected role.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProducerRole {
    /// Tag 22 full row carrying a `DVal` map.
    Full,
    /// Tag 23 projection row.
    Projection,
    /// Tag 24 non-map scalar row.
    Scalar,
    /// Tag 22 row interpreted as a DML output (ID-keyed `DVal` map).
    Dml,
    /// Typed reply envelope (tags 0..=8, 13, 18, 21, 25).
    TypedReply,
}

impl PartialEq for QueryRecord {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (QueryRecord::IdBytes(left), QueryRecord::IdBytes(right)) => left == right,
            (QueryRecord::Result(a, aid), QueryRecord::Result(b, bid)) => a == b && aid == bid,
            (QueryRecord::Full(a, aid), QueryRecord::Full(b, bid)) => a == b && aid == bid,
            (QueryRecord::Projection(a, aid), QueryRecord::Projection(b, bid)) => {
                a == b && aid == bid
            }
            (QueryRecord::IdBytes(_), _) | (_, QueryRecord::IdBytes(_)) => false,
            (QueryRecord::TypedReply(left), QueryRecord::TypedReply(right)) => left == right,
            (QueryRecord::TypedReply(_), _) | (_, QueryRecord::TypedReply(_)) => false,
            (QueryRecord::Full(_, _), _) | (_, QueryRecord::Full(_, _)) => false,
            (QueryRecord::Projection(_, _), _) | (_, QueryRecord::Projection(_, _)) => false,
            (QueryRecord::Result(_, _), _) | (_, QueryRecord::Result(_, _)) => false,
            _ => self.as_value() == other.as_value(),
        }
    }
}
