//! Values of a type that is written as one MessagePack value. The type comes
//! from the table; a tag is taken where it says the same more exactly.

use serde_json::Value;
use shamir_query_types::wire::record_id_string;

use crate::json::{clip, tagged, Json, Place, Tagged};
use crate::request::Wire;
use crate::NamedError;

fn expected(what: &str, json: &Json, at: &Place<'_>) -> NamedError {
    at.refuse(format!("expected {what}, found {}", json.kind()))
}

pub(in crate::lower) fn text<'j>(json: &'j Json, at: &Place<'_>) -> Result<&'j str, NamedError> {
    json.as_str().ok_or_else(|| expected("a string", json, at))
}

/// A record id: the text the decoder takes for one.
pub(super) fn record_id<'j>(json: &'j Json, at: &Place<'_>) -> Result<&'j str, NamedError> {
    let id = text(json, at)?;
    match record_id_string::deserialize(&Value::String(id.to_owned())) {
        Ok(_) => Ok(id),
        Err(error) => Err(at.refuse(format!("{:?} is not a record id: {error}", clip(id)))),
    }
}

pub(super) fn boolean(json: &Json, at: &Place<'_>) -> Result<bool, NamedError> {
    match json {
        Json::Bool(value) => Ok(*value),
        _ => Err(expected("true or false", json, at)),
    }
}

/// An unsigned integer up to `max`: a number, or `$i64` / `$u64`.
pub(in crate::lower) fn unsigned(json: &Json, max: u64, at: &Place<'_>) -> Result<u64, NamedError> {
    let value = match (json, tagged(json, at)?) {
        (Json::Int(value), _) => u64::try_from(*value).ok(),
        (_, Some(Tagged::Int(value))) => u64::try_from(value).ok(),
        (_, Some(Tagged::Uint(value))) => Some(value),
        (Json::Fraction(_) | Json::Whole(_), _) => {
            return Err(at.refuse("expected an integer, found a number with a fraction or exponent"))
        }
        _ => return Err(expected("an integer", json, at)),
    };
    value
        .filter(|value| *value <= max)
        .ok_or_else(|| at.refuse(format!("expected an integer from 0 to {max}")))
}

/// A signed 64-bit integer.
pub(super) fn signed(json: &Json, at: &Place<'_>) -> Result<i64, NamedError> {
    match (json, tagged(json, at)?) {
        (Json::Int(value), _) => Ok(*value),
        (_, Some(Tagged::Int(value))) => Ok(value),
        (_, Some(Tagged::Uint(_))) => Err(at.refuse("the integer is beyond the range of i64")),
        _ => Err(expected("an integer", json, at)),
    }
}

/// A finite float. Every form of a number is one: the type is the table's.
pub(super) fn float(json: &Json, at: &Place<'_>) -> Result<f64, NamedError> {
    match (json, tagged(json, at)?) {
        (Json::Int(value), _) => Ok(*value as f64),
        (Json::Fraction(value) | Json::Whole(value), _) => Ok(*value),
        (_, Some(Tagged::Float(value))) if value.is_finite() => Ok(value),
        (_, Some(Tagged::Float(_))) => Err(at.refuse("expected a finite number")),
        _ => Err(expected("a number", json, at)),
    }
}

/// A finite 32-bit float: the nearest one to the given number.
pub(super) fn float32(json: &Json, at: &Place<'_>) -> Result<f32, NamedError> {
    let value = float(json, at)? as f32;
    if value.is_finite() {
        Ok(value)
    } else {
        Err(at.refuse("the number is beyond the range of a 32-bit float"))
    }
}

/// Bytes, as `$bin`.
pub(super) fn bytes(json: &Json, at: &Place<'_>) -> Result<Vec<u8>, NamedError> {
    match tagged(json, at)? {
        Some(Tagged::Bin(bytes)) => Ok(bytes),
        _ => Err(expected("bytes as {\"$bin\": \"...\"}", json, at)),
    }
}

/// Exactly `len` bytes.
pub(super) fn fixed_bytes(json: &Json, len: usize, at: &Place<'_>) -> Result<Vec<u8>, NamedError> {
    let bytes = bytes(json, at)?;
    if bytes.len() == len {
        Ok(bytes)
    } else {
        Err(at.refuse(format!("expected {len} bytes, found {}", bytes.len())))
    }
}

/// Exactly `len` bytes sent as an array of integers: `$bin`, or the array.
pub(super) fn byte_array<'j>(
    json: &Json,
    len: usize,
    at: &Place<'_>,
) -> Result<Wire<'j>, NamedError> {
    let bytes = match json {
        Json::Array(items) if items.len() != len => {
            return Err(at.refuse(format!("expected {len} bytes, found {}", items.len())));
        }
        Json::Array(items) => items
            .iter()
            .enumerate()
            .map(|(index, item)| unsigned(item, u8::MAX.into(), &at.index(index)?))
            .collect::<Result<Vec<_>, _>>()?,
        _ => fixed_bytes(json, len, at)?
            .into_iter()
            .map(u64::from)
            .collect(),
    };
    Ok(Wire::Array(bytes.into_iter().map(Wire::U64).collect()))
}
