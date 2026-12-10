use serde::ser::{SerializeMap, SerializeSeq};
use serde::{Deserialize, Serialize};
use serde_bytes::ByteBuf;
use shamir_types::types::common::TMap;
use shamir_types::types::value::{QueryValue, Value};

use crate::filter::FilterValue;
use crate::wire::codec::{is_wire_mode, wire_decode, wire_encode};

const OPERAND_EXTENSION_TAG: i8 = 1;
const REGISTERED_EXTENSION_TAGS: [i8; 1] = [OPERAND_EXTENSION_TAG];
const EXECUTABLE_KEYS: [&str; 5] = ["$fn", "$param", "$query", "$cond", "$expr"];
const RESERVED_KEYS: [&str; 6] = ["$ref", "$fn", "$param", "$query", "$cond", "$expr"];

#[derive(Debug, thiserror::Error)]
pub(super) enum OperandCodecError {
    #[error("operand extension encode failed: {0}")]
    Encode(String),
    #[error("operand extension decode failed: {0}")]
    Decode(String),
    #[error("unexpected operand extension tag {0}")]
    WrongTag(i8),
    #[error("operand node is not valid in this write-slot context")]
    WrongPosition,
}

#[derive(Serialize, Deserialize)]
#[serde(rename = "_ExtStruct")]
struct MessagePackExt((i8, ByteBuf));

struct OperandValue<'a>(&'a QueryValue);

impl Serialize for OperandValue<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !is_wire_mode() {
            return self.0.serialize(serializer);
        }
        match self.0 {
            Value::Map(map) => {
                if let Some(operand) = executable_map(map).map_err(serde::ser::Error::custom)? {
                    if !extension_tag_is_unique() {
                        return Err(serde::ser::Error::custom(OperandCodecError::Encode(
                            "operand extension tag collision".to_owned(),
                        )));
                    }
                    let payload = wire_encode(&operand).map_err(serde::ser::Error::custom)?;
                    return MessagePackExt((OPERAND_EXTENSION_TAG, ByteBuf::from(payload)))
                        .serialize(serializer);
                }
                let mut output = serializer.serialize_map(Some(map.len()))?;
                for (key, value) in map {
                    output.serialize_entry(key, &OperandValue(value))?;
                }
                output.end()
            }
            Value::List(values) => {
                let mut output = serializer.serialize_seq(Some(values.len()))?;
                for value in values {
                    output.serialize_element(&OperandValue(value))?;
                }
                output.end()
            }
            Value::Set(values) => {
                let mut output = serializer.serialize_seq(Some(values.len()))?;
                for value in values {
                    output.serialize_element(&OperandValue(value))?;
                }
                output.end()
            }
            value => value.serialize(serializer),
        }
    }
}

struct DecodedValue(QueryValue);

impl<'de> Deserialize<'de> for DecodedValue {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = rmpv::Value::deserialize(deserializer)?;
        decode_value(value)
            .map(DecodedValue)
            .map_err(serde::de::Error::custom)
    }
}

fn executable_map(map: &TMap<String, QueryValue>) -> Result<Option<FilterValue>, String> {
    if !map.keys().any(|key| RESERVED_KEYS.contains(&key.as_str())) {
        return Ok(None);
    }
    if map.contains_key("$ref")
        && !map
            .keys()
            .any(|key| EXECUTABLE_KEYS.contains(&key.as_str()))
    {
        return Ok(None);
    }
    if map
        .keys()
        .filter(|key| EXECUTABLE_KEYS.contains(&key.as_str()))
        .count()
        != 1
    {
        return Err("reserved operand map has conflicting marker keys".to_owned());
    }
    let operand = FilterValue::try_from_query_value_ref(&Value::Map(map.clone()))
        .map_err(|error| error.to_string())?;
    if !valid_write_operand(&operand, false) {
        return Err(OperandCodecError::WrongPosition.to_string());
    }
    Ok(Some(operand))
}

fn valid_write_operand(value: &FilterValue, allow_ref: bool) -> bool {
    match value {
        FilterValue::FieldRef { .. } => allow_ref,
        FilterValue::FnCall { call } => {
            call.args().iter().all(|arg| valid_write_operand(arg, true))
        }
        FilterValue::Array(values) => values.iter().all(|value| valid_write_operand(value, false)),
        FilterValue::Expr { expr } => expr
            .args
            .iter()
            .all(|value| valid_write_operand(value, false)),
        FilterValue::Cond { cond } => {
            valid_write_operand(&cond.then, false) && valid_write_operand(&cond.or_else, false)
        }
        _ => true,
    }
}

fn decode_value(value: rmpv::Value) -> Result<QueryValue, String> {
    match value {
        rmpv::Value::Nil => Ok(Value::Null),
        rmpv::Value::Boolean(value) => Ok(Value::Bool(value)),
        rmpv::Value::Integer(value) => {
            if let Some(value) = value.as_i64() {
                Ok(Value::Int(value))
            } else if let Some(value) = value.as_u64() {
                if value <= i64::MAX as u64 {
                    Ok(Value::Int(value as i64))
                } else {
                    Ok(Value::Big(num_bigint::BigInt::from(value)))
                }
            } else {
                Err("MessagePack integer is outside the supported range".to_owned())
            }
        }
        rmpv::Value::F32(value) => Ok(Value::F64(f64::from(value))),
        rmpv::Value::F64(value) => Ok(Value::F64(value)),
        rmpv::Value::String(value) => value
            .as_str()
            .map(|value| Value::Str(value.to_owned()))
            .ok_or_else(|| "MessagePack string is not valid UTF-8".to_owned()),
        rmpv::Value::Binary(value) => Ok(Value::Bin(value)),
        rmpv::Value::Array(values) => values
            .into_iter()
            .map(decode_value)
            .collect::<Result<Vec<_>, _>>()
            .map(Value::List),
        rmpv::Value::Map(values) => {
            let mut output = TMap::default();
            for (key, value) in values {
                let key = key
                    .as_str()
                    .ok_or_else(|| "write-slot map key is not a string".to_owned())?
                    .to_owned();
                if output.contains_key(&key) {
                    return Err(format!("duplicate write-slot map key: {key}"));
                }
                if EXECUTABLE_KEYS.contains(&key.as_str()) {
                    return Err(
                        "numeric executable slot contains an unencoded operand map".to_owned()
                    );
                }
                output.insert(key, decode_value(value)?);
            }
            Ok(Value::Map(output))
        }
        rmpv::Value::Ext(tag, payload) => {
            if !extension_tag_is_unique() {
                return Err(OperandCodecError::Decode(
                    "operand extension tag collision".to_owned(),
                )
                .to_string());
            }
            if tag != OPERAND_EXTENSION_TAG {
                return Err(OperandCodecError::WrongTag(tag).to_string());
            }
            let operand: FilterValue = wire_decode(&payload).map_err(|error| error.to_string())?;
            if !valid_write_operand(&operand, false) {
                return Err(OperandCodecError::WrongPosition.to_string());
            }
            let named = rmp_serde::to_vec_named(&operand).map_err(|error| error.to_string())?;
            rmp_serde::from_slice(&named).map_err(|error| error.to_string())
        }
    }
}

pub(super) fn serialize_value<S: serde::Serializer>(
    value: &QueryValue,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    OperandValue(value).serialize(serializer)
}

pub(super) fn deserialize_value<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<QueryValue, D::Error> {
    if !is_wire_mode() {
        return QueryValue::deserialize(deserializer);
    }
    DecodedValue::deserialize(deserializer).map(|value| value.0)
}

pub(super) fn serialize_values<S: serde::Serializer>(
    values: &[QueryValue],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let mut output = serializer.serialize_seq(Some(values.len()))?;
    for value in values {
        output.serialize_element(&OperandValue(value))?;
    }
    output.end()
}

pub(super) fn deserialize_values<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<QueryValue>, D::Error> {
    if !is_wire_mode() {
        return Vec::<QueryValue>::deserialize(deserializer);
    }
    Vec::<DecodedValue>::deserialize(deserializer)
        .map(|values| values.into_iter().map(|value| value.0).collect())
}

/// Whole-extension encode/decode used by the oracles only.
#[cfg(test)]
pub(super) struct OperandCodec;

#[cfg(test)]
impl OperandCodec {
    pub(super) fn encode(operand: &FilterValue) -> Result<Vec<u8>, OperandCodecError> {
        if !extension_tag_is_unique() {
            return Err(OperandCodecError::Encode(
                "operand extension tag collision".to_owned(),
            ));
        }
        if !valid_write_operand(operand, false) {
            return Err(OperandCodecError::WrongPosition);
        }
        let payload =
            wire_encode(operand).map_err(|error| OperandCodecError::Encode(error.to_string()))?;
        rmp_serde::to_vec(&MessagePackExt((
            OPERAND_EXTENSION_TAG,
            ByteBuf::from(payload),
        )))
        .map_err(|error| OperandCodecError::Encode(error.to_string()))
    }

    pub(super) fn decode(bytes: &[u8]) -> Result<FilterValue, OperandCodecError> {
        if !extension_tag_is_unique() {
            return Err(OperandCodecError::Decode(
                "operand extension tag collision".to_owned(),
            ));
        }
        let mut deserializer = rmp_serde::Deserializer::new(std::io::Cursor::new(bytes));
        let MessagePackExt((tag, payload)) = MessagePackExt::deserialize(&mut deserializer)
            .map_err(|error| OperandCodecError::Decode(error.to_string()))?;
        if deserializer.position() != bytes.len() as u64 {
            return Err(OperandCodecError::Decode(
                "trailing bytes after operand extension".to_owned(),
            ));
        }
        if tag != OPERAND_EXTENSION_TAG {
            return Err(OperandCodecError::WrongTag(tag));
        }
        let operand: FilterValue = wire_decode(payload.as_ref())
            .map_err(|error| OperandCodecError::Decode(error.to_string()))?;
        if !valid_write_operand(&operand, false) {
            return Err(OperandCodecError::WrongPosition);
        }
        Ok(operand)
    }
}

fn extension_tag_is_unique() -> bool {
    !REGISTERED_EXTENSION_TAGS
        .iter()
        .enumerate()
        .any(|(index, tag)| REGISTERED_EXTENSION_TAGS[..index].contains(tag))
}
