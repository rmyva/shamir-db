//! Canonical MessagePack primitives for the numeric request encoder.

use crate::{NamedError, NamedErrorKind};
use serde_json::Number;

pub(crate) fn write_map_header(out: &mut Vec<u8>, len: usize) {
    if len < 16 {
        out.push(0x80 | len as u8);
    } else if len <= u16::MAX as usize {
        out.push(0xde);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(0xdf);
        out.extend_from_slice(&(len as u32).to_be_bytes());
    }
}
pub(crate) fn write_array_header(out: &mut Vec<u8>, len: usize) {
    if len < 16 {
        out.push(0x90 | len as u8);
    } else if len <= u16::MAX as usize {
        out.push(0xdc);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(0xdd);
        out.extend_from_slice(&(len as u32).to_be_bytes());
    }
}
pub(crate) fn encode_u64(value: u64, out: &mut Vec<u8>) {
    if value < 128 {
        out.push(value as u8)
    } else if value <= u8::MAX as u64 {
        out.extend_from_slice(&[0xcc, value as u8])
    } else if value <= u16::MAX as u64 {
        out.push(0xcd);
        out.extend_from_slice(&(value as u16).to_be_bytes())
    } else if value <= u32::MAX as u64 {
        out.push(0xce);
        out.extend_from_slice(&(value as u32).to_be_bytes())
    } else {
        out.push(0xcf);
        out.extend_from_slice(&value.to_be_bytes())
    }
}
pub(crate) fn encode_i64(value: i64, out: &mut Vec<u8>) {
    if value >= 0 {
        encode_u64(value as u64, out)
    } else if value >= -32 {
        out.push(value as i8 as u8)
    } else if value >= i8::MIN as i64 {
        out.extend_from_slice(&[0xd0, value as i8 as u8])
    } else if value >= i16::MIN as i64 {
        out.push(0xd1);
        out.extend_from_slice(&(value as i16).to_be_bytes())
    } else if value >= i32::MIN as i64 {
        out.push(0xd2);
        out.extend_from_slice(&(value as i32).to_be_bytes())
    } else {
        out.push(0xd3);
        out.extend_from_slice(&value.to_be_bytes())
    }
}
pub(crate) fn encode_str(value: &str, out: &mut Vec<u8>) {
    let b = value.as_bytes();
    if b.len() < 32 {
        out.push(0xa0 | b.len() as u8)
    } else if b.len() <= u8::MAX as usize {
        out.extend_from_slice(&[0xd9, b.len() as u8])
    } else if b.len() <= u16::MAX as usize {
        out.push(0xda);
        out.extend_from_slice(&(b.len() as u16).to_be_bytes())
    } else {
        out.push(0xdb);
        out.extend_from_slice(&(b.len() as u32).to_be_bytes())
    }
    out.extend_from_slice(b)
}
pub(crate) fn encode_number_value(
    n: &Number,
    path: &str,
    out: &mut Vec<u8>,
) -> Result<(), NamedError> {
    if let Some(i) = n.as_i64() {
        encode_i64(i, out);
        return Ok(());
    }
    if let Some(u) = n.as_u64() {
        encode_u64(u, out);
        return Ok(());
    }
    let f = n
        .as_f64()
        .ok_or_else(|| NamedError::at(NamedErrorKind::Shape, path, "invalid numeric value"))?;
    out.push(0xcb);
    out.extend_from_slice(&f.to_bits().to_be_bytes());
    Ok(())
}
