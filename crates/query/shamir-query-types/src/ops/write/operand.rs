use std::cell::Cell;

use serde::ser::{SerializeMap, SerializeSeq};
use serde::{Deserialize, Serialize};
use serde_bytes::ByteBuf;
use shamir_types::types::common::TMap;

use crate::filter::FilterValue;
use crate::read::FieldId;
use crate::wire::codec::entry::nests_deeper_than;
use crate::wire::codec::{wire_decode, wire_encode};
use crate::wire::preflight::raw_cursor::MAX_RAW_WIRE_DEPTH;

const OPERAND_EXTENSION_TAG: i8 = 1;
const REFLECTIVE_KEY_EXTENSION_TAG: i8 = 2;
const REGISTERED_EXTENSION_TAGS: [i8; 2] = [OPERAND_EXTENSION_TAG, REFLECTIVE_KEY_EXTENSION_TAG];

#[derive(Debug, Clone, PartialEq)]
pub enum DVal {
    Null,
    Bool(bool),
    Int(i64),
    /// Unsigned integer value; the invariant is `value > i64::MAX`. Values
    /// within the signed range must use `DVal::Int`, because the canonical
    /// wire encoding of smaller unsigned values round-trips to `DVal::Int`
    /// and encode/decode equality would not hold.
    Uint(u64),
    Float(f64),
    Binary(Vec<u8>),
    String(String),
    Array(Vec<DVal>),
    Map(TMap<FieldId, DVal>),
    Executable(FilterValue),
    ReflectiveKey {
        scope: u64,
        field: FieldId,
    },
}

#[derive(Serialize)]
#[serde(rename = "_ExtStruct")]
struct MessagePackExt((i8, ByteBuf));

struct DValRef<'a>(&'a DVal);

impl Serialize for DValRef<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            DVal::Null => serializer.serialize_unit(),
            DVal::Bool(value) => serializer.serialize_bool(*value),
            DVal::Int(value) => serializer.serialize_i64(*value),
            DVal::Uint(value) => {
                if *value <= i64::MAX as u64 {
                    return Err(serde::ser::Error::custom(
                        "DVal::Uint must hold a value greater than i64::MAX; use DVal::Int",
                    ));
                }
                serializer.serialize_u64(*value)
            }
            DVal::Float(value) => serializer.serialize_f64(*value),
            DVal::Binary(value) => serializer.serialize_bytes(value),
            DVal::String(value) => serializer.serialize_str(value),
            DVal::Array(values) => {
                let mut output = serializer.serialize_seq(Some(values.len()))?;
                for value in values {
                    output.serialize_element(&DValRef(value))?;
                }
                output.end()
            }
            DVal::Map(values) => {
                let mut output = serializer.serialize_map(Some(values.len()))?;
                for (key, value) in values {
                    let key = key.on_the_wire().map_err(serde::ser::Error::custom)?;
                    let key = field_key(key);
                    output.serialize_entry(&serde_bytes::Bytes::new(&key), &DValRef(value))?;
                }
                output.end()
            }
            DVal::Executable(value) => {
                if !valid_top_level_operand(value) {
                    return Err(serde::ser::Error::custom(
                        "operand node is not valid in this write-slot context",
                    ));
                }
                if !extension_tag_is_unique() {
                    return Err(serde::ser::Error::custom("operand extension tag collision"));
                }
                let payload = wire_encode(value).map_err(serde::ser::Error::custom)?;
                MessagePackExt((OPERAND_EXTENSION_TAG, ByteBuf::from(payload)))
                    .serialize(serializer)
            }
            DVal::ReflectiveKey { scope, field } => {
                if !extension_tag_is_unique() {
                    return Err(serde::ser::Error::custom("operand extension tag collision"));
                }
                let payload = wire_encode(&(*scope, *field)).map_err(serde::ser::Error::custom)?;
                MessagePackExt((REFLECTIVE_KEY_EXTENSION_TAG, ByteBuf::from(payload)))
                    .serialize(serializer)
            }
        }
    }
}

impl Serialize for DVal {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        DValRef(self).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for DVal {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = rmpv::Value::deserialize(deserializer)?;
        decode_dval(value).map_err(serde::de::Error::custom)
    }
}

fn field_key(field: FieldId) -> Vec<u8> {
    let value = field.get();
    let width = if value <= u8::MAX as u64 {
        1
    } else if value <= u16::MAX as u64 {
        2
    } else if value <= u32::MAX as u64 {
        4
    } else {
        8
    };
    value.to_le_bytes()[..width].to_vec()
}

fn decode_field_key(key: &[u8]) -> Result<FieldId, String> {
    if !matches!(key.len(), 1 | 2 | 4 | 8) {
        return Err("document field key has invalid width".to_owned());
    }
    let mut bytes = [0; 8];
    bytes[..key.len()].copy_from_slice(key);
    let value = u64::from_le_bytes(bytes);
    let field =
        FieldId::new(value).ok_or_else(|| "document field id must be nonzero".to_owned())?;
    if field_key(field) != key {
        return Err("document field key is not canonically encoded".to_owned());
    }
    field.on_the_wire().map_err(str::to_owned)
}

const DVAL_MAX_DECODE_DEPTH: usize = 64;

thread_local! {
    /// Whether this thread is decoding the payload of an executable operand.
    static DECODING_OPERAND: Cell<bool> = const { Cell::new(false) };
}

/// Refuses an operand inside an operand before it is decoded. None is valid
/// there, and each would start the decoder anew, without a common depth bound.
struct OperandDecodeGuard;

impl OperandDecodeGuard {
    fn enter() -> Result<Self, String> {
        if DECODING_OPERAND.replace(true) {
            return Err("an operand cannot contain another operand".to_owned());
        }
        Ok(Self)
    }
}

impl Drop for OperandDecodeGuard {
    fn drop(&mut self) {
        DECODING_OPERAND.set(false);
    }
}

fn decode_dval(value: rmpv::Value) -> Result<DVal, String> {
    decode_dval_at_depth(value, 0)
}

fn decode_dval_at_depth(value: rmpv::Value, depth: usize) -> Result<DVal, String> {
    if depth > DVAL_MAX_DECODE_DEPTH {
        return Err(format!(
            "DVal nesting exceeds maximum decode depth, nesting limit {DVAL_MAX_DECODE_DEPTH}"
        ));
    }

    match value {
        rmpv::Value::Nil => Ok(DVal::Null),
        rmpv::Value::Boolean(value) => Ok(DVal::Bool(value)),
        rmpv::Value::Integer(value) => {
            if let Some(value) = value.as_i64() {
                Ok(DVal::Int(value))
            } else if let Some(value) = value.as_u64().filter(|value| *value <= i64::MAX as u64) {
                Ok(DVal::Int(value as i64))
            } else if let Some(value) = value.as_u64() {
                Ok(DVal::Uint(value))
            } else {
                Err("MessagePack integer is outside the supported range".to_owned())
            }
        }
        rmpv::Value::F32(value) => Ok(DVal::Float(f64::from(value))),
        rmpv::Value::F64(value) => Ok(DVal::Float(value)),
        rmpv::Value::Binary(value) => Ok(DVal::Binary(value)),
        rmpv::Value::String(value) => value
            .as_str()
            .map(|value| DVal::String(value.to_owned()))
            .ok_or_else(|| "MessagePack string is not valid UTF-8".to_owned()),
        rmpv::Value::Array(values) => values
            .into_iter()
            .map(|value| decode_dval_at_depth(value, depth + 1))
            .collect::<Result<Vec<_>, _>>()
            .map(DVal::Array),
        rmpv::Value::Map(values) => {
            let mut output = TMap::default();
            for (key, value) in values {
                let key = match key {
                    rmpv::Value::Binary(key) => decode_field_key(&key)?,
                    _ => return Err("document field key is not a BIN value".to_owned()),
                };
                if output.contains_key(&key) {
                    return Err("duplicate document field id".to_owned());
                }
                output.insert(key, decode_dval_at_depth(value, depth + 1)?);
            }
            Ok(DVal::Map(output))
        }
        rmpv::Value::Ext(tag, payload) => {
            if !extension_tag_is_unique() {
                return Err("operand extension tag collision".to_owned());
            }
            match tag {
                OPERAND_EXTENSION_TAG => {
                    let _decoding = OperandDecodeGuard::enter()?;
                    // The checks of the frame skip what an extension carries.
                    if nests_deeper_than(&payload, MAX_RAW_WIRE_DEPTH) {
                        return Err(format!(
                            "operand nesting exceeds the nesting limit {MAX_RAW_WIRE_DEPTH}"
                        ));
                    }
                    let operand: FilterValue =
                        wire_decode(&payload).map_err(|error| error.to_string())?;
                    if !valid_top_level_operand(&operand) {
                        return Err(
                            "operand node is not valid in this write-slot context".to_owned()
                        );
                    }
                    Ok(DVal::Executable(operand))
                }
                REFLECTIVE_KEY_EXTENSION_TAG => {
                    let (scope, field): (u64, FieldId) =
                        wire_decode(&payload).map_err(|error| error.to_string())?;
                    if wire_encode(&(scope, field)).map_err(|error| error.to_string())? != payload {
                        return Err("reflective key payload is not canonically encoded".to_owned());
                    }
                    Ok(DVal::ReflectiveKey { scope, field })
                }
                _ => Err(format!("unexpected DVal extension tag {tag}")),
            }
        }
    }
}

/// Literal-list serde for declared-repo slots (`ConstraintsDto.one_of`,
/// `CreateIndexOp.functional_args`): executable and reflective DVal values
/// are rejected on both encode and decode.
pub(crate) fn serialize_literal_dvals<S: serde::Serializer>(
    values: &Option<Vec<DVal>>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match values {
        None => serializer.serialize_none(),
        Some(values) => {
            let mut sequence = serializer.serialize_seq(Some(values.len()))?;
            for value in values {
                if contains_nonliteral(value) {
                    return Err(serde::ser::Error::custom(
                        "executable and reflective values are not valid in literal DVal slots",
                    ));
                }
                sequence.serialize_element(&WriteDValRef(value))?;
            }
            sequence.end()
        }
    }
}

pub(crate) fn deserialize_literal_dvals<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Vec<DVal>>, D::Error> {
    let values = Option::<Vec<DVal>>::deserialize(deserializer)?;
    if values
        .as_ref()
        .is_some_and(|values| values.iter().any(contains_nonliteral))
    {
        return Err(serde::de::Error::custom(
            "executable and reflective values are not valid in literal DVal slots",
        ));
    }
    Ok(values)
}

fn contains_nonliteral(value: &DVal) -> bool {
    match value {
        DVal::Executable(_) | DVal::ReflectiveKey { .. } => true,
        DVal::Array(values) => values.iter().any(contains_nonliteral),
        DVal::Map(values) => values.values().any(contains_nonliteral),
        _ => false,
    }
}

pub(crate) struct WriteDValRef<'a>(pub &'a DVal);

impl Serialize for WriteDValRef<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if contains_reflective_key(self.0) {
            return Err(serde::ser::Error::custom(
                "reflective keys are not valid in write-value slots",
            ));
        }
        self.0.serialize(serializer)
    }
}

pub(crate) fn serialize_write_dval<S: serde::Serializer>(
    value: &DVal,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    WriteDValRef(value).serialize(serializer)
}

pub(crate) fn deserialize_write_dval<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<DVal, D::Error> {
    let value = DVal::deserialize(deserializer)?;
    if contains_reflective_key(&value) {
        return Err(serde::de::Error::custom(
            "reflective keys are not valid in write-value slots",
        ));
    }
    Ok(value)
}

fn contains_reflective_key(value: &DVal) -> bool {
    match value {
        DVal::ReflectiveKey { .. } => true,
        DVal::Array(values) => values.iter().any(contains_reflective_key),
        DVal::Map(values) => values.values().any(contains_reflective_key),
        _ => false,
    }
}

fn valid_top_level_operand(value: &FilterValue) -> bool {
    matches!(
        value,
        FilterValue::QueryRef { .. }
            | FilterValue::FnCall { .. }
            | FilterValue::Expr { .. }
            | FilterValue::Cond { .. }
            | FilterValue::Param { .. }
            | FilterValue::Reactive { .. }
    ) && valid_write_operand(value, false)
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
        FilterValue::Null
        | FilterValue::Bool(_)
        | FilterValue::Int(_)
        | FilterValue::Float(_)
        | FilterValue::Binary(_)
        | FilterValue::String(_)
        | FilterValue::QueryRef { .. }
        | FilterValue::Param { .. }
        // The event of a subscription delivery; refused outside one.
        | FilterValue::Reactive { .. }
        | FilterValue::LiteralKey { .. }
        | FilterValue::Navigation { .. }
        | FilterValue::LiteralDocument { .. } => true,
    }
}

fn extension_tag_is_unique() -> bool {
    !REGISTERED_EXTENSION_TAGS
        .iter()
        .enumerate()
        .any(|(index, tag)| REGISTERED_EXTENSION_TAGS[..index].contains(tag))
}
