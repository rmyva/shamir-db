//! Private helpers shared by the positional session frame codecs.

use crate::common::error::{Error, Result};
use crate::common::msgpack_extent;
use crate::common::msgpack_reader::MsgpackReader;
use crate::common::wire::RepoDictionarySnapshot;

/// Encode one positional array frame.
pub(super) fn encode_fields(fields: &[rmpv::Value]) -> Result<Vec<u8>> {
    rmp_serde::to_vec(&rmpv::Value::Array(fields.to_vec()))
        .map_err(|e| Error::Encoding(format!("session frame encode: {e}")))
}

/// Split a full buffer into exactly `expected_len` borrowed array elements.
///
/// Requires one complete MessagePack value with no trailing bytes. An
/// element costs nothing until a field reader decodes it.
pub(super) fn decode_fields<'a>(
    buf: &'a [u8],
    context: &str,
    expected_len: usize,
) -> Result<Vec<&'a [u8]>> {
    let malformed = || {
        Error::Encoding(format!(
            "{context}: malformed, truncated, oversized or over-deep msgpack"
        ))
    };
    match msgpack_extent::scan(buf) {
        Some(len) if len == buf.len() => {}
        Some(_) => {
            return Err(Error::Encoding(format!(
                "{context}: trailing bytes after the frame value"
            )))
        }
        None => return Err(malformed()),
    }
    let mut reader = MsgpackReader::new(buf);
    let len = reader
        .array_len()
        .ok_or_else(|| Error::Encoding(format!("{context}: expected a positional array")))?;
    if len != expected_len {
        return Err(Error::Encoding(format!(
            "{context}: expected {expected_len} elements, found {len}"
        )));
    }
    (0..expected_len)
        .map(|_| reader.value().ok_or_else(malformed))
        .collect()
}

/// Check that the first element is exactly `tag`.
pub(super) fn expect_tag(fields: &[&[u8]], tag: u8, context: &str) -> Result<()> {
    let found = fields
        .first()
        .and_then(|field| MsgpackReader::new(field).uint());
    if found == Some(u64::from(tag)) {
        Ok(())
    } else {
        Err(Error::Encoding(format!("{context}: wrong frame tag")))
    }
}

/// Read one unsigned integer fitting `u8`.
pub(super) fn field_u8(value: &[u8], context: &str, field: &str) -> Result<u8> {
    let raw = field_u64(value, context, field)?;
    u8::try_from(raw).map_err(|_| Error::Encoding(format!("{context}: {field} out of u8 range")))
}

/// Read one unsigned 64-bit integer (negative values are rejected).
pub(super) fn field_u64(value: &[u8], context: &str, field: &str) -> Result<u64> {
    MsgpackReader::new(value).uint().ok_or_else(|| {
        Error::Encoding(format!("{context}: {field} must be a non-negative integer"))
    })
}

/// Read one string field.
pub(super) fn field_str(value: &[u8], context: &str, field: &str) -> Result<String> {
    MsgpackReader::new(value)
        .str()
        .map(str::to_owned)
        .ok_or_else(|| Error::Encoding(format!("{context}: {field} must be a string")))
}

/// Read one optional string field (`nil` or a string).
pub(super) fn field_opt_str(value: &[u8], context: &str, field: &str) -> Result<Option<String>> {
    if MsgpackReader::new(value).nil() {
        return Ok(None);
    }
    field_str(value, context, field).map(Some)
}

/// Read one MessagePack bin field.
pub(super) fn field_bin(value: &[u8], context: &str, field: &str) -> Result<Vec<u8>> {
    MsgpackReader::new(value)
        .bin()
        .map(<[u8]>::to_vec)
        .ok_or_else(|| Error::Encoding(format!("{context}: {field} must be bin")))
}

/// Read one optional bin field (`nil` or a bin), borrowed.
pub(super) fn field_opt_bin<'a>(
    value: &'a [u8],
    context: &str,
    field: &str,
) -> Result<Option<&'a [u8]>> {
    if MsgpackReader::new(value).nil() {
        return Ok(None);
    }
    MsgpackReader::new(value)
        .bin()
        .map(Some)
        .ok_or_else(|| Error::Encoding(format!("{context}: {field} must be nil or bin")))
}

/// Read one bin field of exactly `N` bytes.
pub(super) fn field_bin_exact<const N: usize>(
    value: &[u8],
    context: &str,
    field: &str,
) -> Result<[u8; N]> {
    let bytes = MsgpackReader::new(value)
        .bin()
        .ok_or_else(|| Error::Encoding(format!("{context}: {field} must be bin")))?;
    bytes
        .try_into()
        .map_err(|_| Error::Encoding(format!("{context}: {field} must be {N} bytes")))
}

/// Encode a dictionary-snapshot list as one positional array value.
pub(super) fn dictionaries_to_value(
    snaps: &[RepoDictionarySnapshot],
    context: &str,
) -> Result<rmpv::Value> {
    let mut items = Vec::with_capacity(snaps.len());
    for snap in snaps {
        items.push(
            rmpv::ext::to_value(snap)
                .map_err(|e| Error::Encoding(format!("{context}: dictionary encode: {e}")))?,
        );
    }
    Ok(rmpv::Value::Array(items))
}

/// Decode a dictionary-snapshot list from one positional array value.
pub(super) fn parse_dictionaries(
    value: &[u8],
    context: &str,
) -> Result<Vec<RepoDictionarySnapshot>> {
    let mut reader = MsgpackReader::new(value);
    let len = reader
        .array_len()
        .ok_or_else(|| Error::Encoding(format!("{context}: dictionaries must be an array")))?;
    // Grown per decoded snapshot: the peer's count never sizes an allocation.
    let mut snaps = Vec::new();
    for _ in 0..len {
        if !reader.is_map() {
            return Err(Error::Encoding(format!(
                "{context}: dictionary snapshot must be a map"
            )));
        }
        let item = reader.value().ok_or_else(|| {
            Error::Encoding(format!("{context}: dictionary snapshot is truncated"))
        })?;
        snaps.push(
            rmp_serde::from_slice::<RepoDictionarySnapshot>(item)
                .map_err(|e| Error::Encoding(format!("{context}: dictionary decode: {e}")))?,
        );
    }
    Ok(snaps)
}
