//! MessagePack from the typed tree, in the forms the Rust codec writes.

use rmp::encode;
use shamir_query_types::wire::preflight::raw_cursor::MAX_RAW_WIRE_DEPTH;

use super::{Key, Wire};
use crate::{NamedError, NamedErrorKind};

/// Extension tag of a write operand (`ops/write/operand.rs`).
pub(crate) const OPERAND_TAG: i8 = 1;

/// Encode one request.
pub(crate) fn encode(wire: &Wire<'_>) -> Result<Vec<u8>, NamedError> {
    let mut out = Vec::new();
    write(wire, 0, &mut out)?;
    Ok(out)
}

fn write(wire: &Wire<'_>, depth: usize, out: &mut Vec<u8>) -> Result<(), NamedError> {
    if depth > MAX_RAW_WIRE_DEPTH {
        return Err(NamedError::new(
            NamedErrorKind::Limit,
            "$",
            format!("the request nests deeper than {MAX_RAW_WIRE_DEPTH} levels on the wire"),
        ));
    }
    match wire {
        Wire::Nil => encode::write_nil(out).map_err(internal)?,
        Wire::Bool(value) => encode::write_bool(out, *value).map_err(internal)?,
        Wire::U64(value) => {
            encode::write_uint(out, *value).map_err(internal)?;
        }
        Wire::I64(value) => {
            encode::write_sint(out, *value).map_err(internal)?;
        }
        Wire::F32(value) => encode::write_f32(out, *value).map_err(internal)?,
        Wire::F64(value) => encode::write_f64(out, *value).map_err(internal)?,
        Wire::Str(text) => encode::write_str(out, text).map_err(internal)?,
        Wire::Decimal(value) => encode::write_str(out, &value.to_string()).map_err(internal)?,
        Wire::Bin(bytes) => encode::write_bin(out, bytes).map_err(internal)?,
        Wire::Array(items) => {
            encode::write_array_len(out, length(items.len())?).map_err(internal)?;
            for item in items {
                write(item, depth + 1, out)?;
            }
        }
        Wire::Map(entries) => {
            encode::write_map_len(out, length(entries.len())?).map_err(internal)?;
            for (key, value) in entries {
                write_key(*key, out)?;
                write(value, depth + 1, out)?;
            }
        }
        Wire::Record(value) => {
            let mut row = Vec::new();
            write(value, depth + 1, &mut row)?;
            encode::write_bin(out, &row).map_err(internal)?;
        }
        Wire::Operand(value) => {
            let mut frame = Vec::new();
            write(value, depth + 1, &mut frame)?;
            encode::write_ext_meta(out, length(frame.len())?, OPERAND_TAG).map_err(internal)?;
            out.extend_from_slice(&frame);
        }
    }
    Ok(())
}

fn write_key(key: Key, out: &mut Vec<u8>) -> Result<(), NamedError> {
    match key {
        Key::Id(id) => {
            encode::write_uint(out, id).map_err(internal)?;
        }
        // The storage key: the fewest of 1, 2, 4 or 8 bytes, little-endian.
        Key::Field(id) => {
            let width = match id {
                0..=0xff => 1,
                0x100..=0xffff => 2,
                0x1_0000..=0xffff_ffff => 4,
                _ => 8,
            };
            encode::write_bin(out, &id.to_le_bytes()[..width]).map_err(internal)?;
        }
    }
    Ok(())
}

fn length(len: usize) -> Result<u32, NamedError> {
    u32::try_from(len).map_err(internal)
}

/// Writing to memory does not fail and no length passes the size limit.
fn internal(error: impl std::error::Error) -> NamedError {
    NamedError::new(NamedErrorKind::Internal, "$", error.to_string())
}
