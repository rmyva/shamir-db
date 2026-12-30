//! Numeric MessagePack encoder; no dictionary lookup or network activity.

use super::lower::codec;
use super::lower::{self, lower_request_payload};
use super::model::{NamedRequest, Names};
use crate::{NamedError, NamedErrorKind};
use serde_json::Value;

pub(crate) const BIN_SENTINEL: &str = "\0shamir-query-named:bin:v1";
pub(crate) const FLOAT_SENTINEL: &str = "\0shamir-query-named:f64:v1";
pub(crate) const DATA_MAP_SENTINEL: &str = "\0shamir-query-named:map:v1";

pub fn encode(request: &NamedRequest, names: &Names) -> Result<Vec<u8>, NamedError> {
    let value = request
        .body
        .as_object()
        .ok_or_else(|| NamedError::at(NamedErrorKind::Shape, "$", "expected request object"))?;
    let root = crate::tables::generated::ty("DbRequest").ok_or_else(|| {
        NamedError::at(NamedErrorKind::Dictionary, "$", "DbRequest table missing")
    })?;
    let variant = root
        .variants
        .iter()
        .find(|v| v.name == request.op)
        .ok_or_else(|| NamedError::at(NamedErrorKind::Shape, "$.op", "unknown DbRequest op"))?;
    let payload = if variant.shape == "unit" {
        Value::Null
    } else {
        Value::Object(
            value
                .iter()
                .filter(|(k, _)| k.as_str() != "op")
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        )
    };
    let lowered = lower_request_payload(&request.op, &payload, names)?;
    if variant.shape == "unit" {
        let mut out = Vec::with_capacity(2);
        codec::encode_u64(u64::from(variant.id), &mut out);
        return Ok(out);
    }
    let mut out = Vec::with_capacity(128);
    codec::write_map_header(&mut out, 1);
    codec::encode_u64(u64::from(variant.id), &mut out);
    lower::encode_tree(&lowered, "$", 0, &mut out)?;
    Ok(out)
}

pub(crate) fn bin_value(bytes: Vec<u8>) -> Value {
    Value::Object(serde_json::Map::from_iter([(
        BIN_SENTINEL.to_owned(),
        Value::Array(bytes.into_iter().map(Value::from).collect()),
    )]))
}

pub(crate) fn is_bin(value: &Value) -> Option<&[Value]> {
    sentinel_array(value, BIN_SENTINEL)
}
fn sentinel_array(value: &Value, key: &str) -> Option<&[Value]> {
    let object = value.as_object()?;
    if object.len() != 1 {
        return None;
    }
    object.get(key)?.as_array().map(Vec::as_slice)
}
fn sentinel(value: &Value, key: &str) -> Option<&str> {
    let object = value.as_object()?;
    if object.len() != 1 {
        return None;
    }
    object.get(key)?.as_str()
}
fn sentinel_map(value: &Value, key: &str) -> Option<&serde_json::Map<String, Value>> {
    let object = value.as_object()?;
    if object.len() != 1 {
        return None;
    }
    object.get(key)?.as_object()
}
