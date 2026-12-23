//! Bounded raw MessagePack scanner for byte-preserving result decoding.
//!
//! Operates directly on the ORIGINAL wire byte slice — no serde, no
//! buffering into `rmpv::Value` — so the exact bytes of a `value` payload
//! (including marker provenance such as a signed-positive `d0 05`) can be
//! handed to the strict typed decoders unchanged. This closes the
//! re-encoding laundering vector that remains when an unresolved value is
//! buffered and later canonically re-encoded (`rmpv::encode::write_value`).
//!
//! Guarantees (all enforced before any decoded structure is constructed):
//! - well-formedness of every scanned item and absence of trailing bytes
//!   after the top-level item (`scan_toplevel`);
//! - a fixed depth cap (1024, matching rmp-serde's default `depth`);
//! - strict wire key mode: map keys must be unsigned-integer, string, or
//!   BIN markers (signed-integer, float, bool, nil, ext, and container
//!   keys are refused), mirroring `RawQueryResultValueVisitor`.
//!
//! Errors are fixed strings — raw/untrusted bytes are never echoed.

/// Maximum container nesting depth (matches rmp-serde's default of 1024).
pub(super) const MAX_DEPTH: usize = 1024;

/// Fixed-shape scanner failure; never carries observed byte content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ScanError(pub(super) String);

impl std::fmt::Display for ScanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

fn err<T>(message: &str) -> Result<T, ScanError> {
    Err(ScanError(message.to_owned()))
}

fn read_len(bytes: &[u8], start: usize, width: usize) -> Result<usize, ScanError> {
    if bytes.len() < start + width {
        return err("truncated MessagePack length header");
    }
    let mut value: usize = 0;
    for byte in &bytes[start..start + width] {
        value = (value << 8) | usize::from(*byte);
    }
    Ok(value)
}

/// Reads one raw MessagePack key value at `start`. Keys are strictly
/// limited to unsigned integers, strings, and BIN — every other marker
/// (including signed integers and floats) is refused. Returns
/// `(key_kind, end)`.
///
/// Reports whether an unsigned-marker key was seen; strings/BIN report
/// only their span (callers decode them through the strict typed decoders
/// if needed).
pub(super) enum RawKey {
    Unsigned,
    Opaque,
}

fn read_key(bytes: &[u8], start: usize) -> Result<(RawKey, usize), ScanError> {
    let Some(&marker) = bytes.get(start) else {
        return err("truncated MessagePack key");
    };
    // Unsigned integer markers.
    if marker <= 0x7f {
        return Ok((RawKey::Unsigned, start + 1));
    }
    match marker {
        0xcc => {
            if bytes.len() < start + 2 {
                return err("truncated MessagePack key");
            }
            Ok((RawKey::Unsigned, start + 2))
        }
        0xcd => {
            if bytes.len() < start + 3 {
                return err("truncated MessagePack key");
            }
            Ok((RawKey::Unsigned, start + 3))
        }
        0xce => {
            if bytes.len() < start + 5 {
                return err("truncated MessagePack key");
            }
            Ok((RawKey::Unsigned, start + 5))
        }
        0xcf => {
            if bytes.len() < start + 9 {
                return err("truncated MessagePack key");
            }
            Ok((RawKey::Unsigned, start + 9))
        }
        // Signed markers are refused in key positions even for nonnegative
        // payloads (§A identifier rule).
        0xe0..=0xff | 0xd0..=0xd3 => err("map key must use an unsigned integer marker"),
        // Strings and BIN are accepted (DVal reflective keys / binary keys).
        0xa0..=0xbf | 0xd9 | 0xda | 0xdb | 0xc4..=0xc6 => {
            let end = scan_item(bytes, start, MAX_DEPTH)?;
            Ok((RawKey::Opaque, end))
        }
        _ => err("map key must be an unsigned integer, string, or BIN"),
    }
}

/// Scans the single raw MessagePack item starting at `start` and returns the
/// offset just past it. `depth` is the remaining nesting budget. Container
/// contents are fully validated (well-formedness, depth, strict keys) but
/// not materialised.
pub(super) fn scan_item(bytes: &[u8], start: usize, depth: usize) -> Result<usize, ScanError> {
    if depth == 0 {
        return err("MessagePack nesting depth exceeded");
    }
    let Some(&marker) = bytes.get(start) else {
        return err("truncated MessagePack value");
    };
    match marker {
        // nil / booleans
        0xc0 | 0xc2 | 0xc3 => Ok(start + 1),
        // positive / negative fixint
        0x00..=0x7f | 0xe0..=0xff => Ok(start + 1),
        // fixed-width scalars
        0xcc | 0xd0 => Ok(start + 2),
        0xcd | 0xd1 => Ok(start + 3),
        0xce | 0xd2 | 0xca => Ok(start + 5),
        0xcf | 0xd3 | 0xcb => Ok(start + 9),
        // strings
        0xa0..=0xbf => {
            let len = usize::from(marker & 0x1f);
            let end = start + 1 + len;
            if bytes.len() < end {
                return err("truncated MessagePack string");
            }
            Ok(end)
        }
        0xd9 => {
            let len = read_len(bytes, start + 1, 1)?;
            let end = start + 2 + len;
            if bytes.len() < end {
                return err("truncated MessagePack string");
            }
            Ok(end)
        }
        0xda => {
            let len = read_len(bytes, start + 1, 2)?;
            let end = start + 3 + len;
            if bytes.len() < end {
                return err("truncated MessagePack string");
            }
            Ok(end)
        }
        0xdb => {
            let len = read_len(bytes, start + 1, 4)?;
            let end = start + 5 + len;
            if bytes.len() < end {
                return err("truncated MessagePack string");
            }
            Ok(end)
        }
        // BIN
        0xc4..=0xc6 => {
            let width = match marker {
                0xc4 => 1,
                0xc5 => 2,
                _ => 4,
            };
            let len = read_len(bytes, start + 1, width)?;
            let end = start + 1 + width + len;
            if bytes.len() < end {
                return err("truncated MessagePack BIN");
            }
            Ok(end)
        }
        // arrays
        0x90..=0x9f => {
            let count = usize::from(marker & 0x0f);
            scan_seq(bytes, start + 1, count, depth)
        }
        0xdc => {
            let count = read_len(bytes, start + 1, 2)?;
            scan_seq(bytes, start + 3, count, depth)
        }
        0xdd => {
            let count = read_len(bytes, start + 1, 4)?;
            scan_seq(bytes, start + 5, count, depth)
        }
        // maps
        0x80..=0x8f => {
            let count = usize::from(marker & 0x0f);
            scan_map(bytes, start + 1, count, depth)
        }
        0xde => {
            let count = read_len(bytes, start + 1, 2)?;
            scan_map(bytes, start + 3, count, depth)
        }
        0xdf => {
            let count = read_len(bytes, start + 1, 4)?;
            scan_map(bytes, start + 5, count, depth)
        }
        // ext: fixext1/2/4/8/16 and ext8/16/32 → (tag byte, payload)
        0xd4 => Ok(start + 3),
        0xd5 => Ok(start + 4),
        0xd6 => Ok(start + 6),
        0xd7 => Ok(start + 10),
        0xd8 => Ok(start + 18),
        0xc7..=0xc9 => {
            let width = match marker {
                0xc7 => 1,
                0xc8 => 2,
                _ => 4,
            };
            let len = read_len(bytes, start + 1, width)?;
            let end = start + 1 + width + 1 + len; // +1 for the tag byte
            if bytes.len() < end {
                return err("truncated MessagePack Ext");
            }
            Ok(end)
        }
        _ => err("unknown MessagePack marker"),
    }
}

fn scan_seq(bytes: &[u8], mut pos: usize, count: usize, depth: usize) -> Result<usize, ScanError> {
    for _ in 0..count {
        pos = scan_item(bytes, pos, depth - 1)?;
    }
    Ok(pos)
}

fn scan_map(bytes: &[u8], mut pos: usize, count: usize, depth: usize) -> Result<usize, ScanError> {
    for _ in 0..count {
        let (_, key_end) = read_key(bytes, pos)?;
        pos = scan_item(bytes, key_end, depth - 1)?;
    }
    Ok(pos)
}

/// Validates that `bytes` contains EXACTLY one well-formed MessagePack item
/// (strict keys, depth cap) and no trailing bytes.
pub(super) fn scan_toplevel(bytes: &[u8]) -> Result<(), ScanError> {
    let end = scan_item(bytes, 0, MAX_DEPTH)?;
    if end != bytes.len() {
        return err("trailing bytes after MessagePack value");
    }
    Ok(())
}

/// One raw map entry: the byte span of the key (starting at the entry) and
/// of the value payload.
#[derive(Debug, Clone, Copy)]
pub(super) struct RawMapEntry {
    /// Decoded unsigned key value (typed `UnsignedSlot` semantics: any
    /// unsigned marker width is accepted, mirroring `deserialize_u64`).
    pub(super) key_value: u64,
    /// Offset of the value payload.
    pub(super) value_start: usize,
    /// Offset just past the value payload.
    pub(super) value_end: usize,
}

/// Splits a well-formed raw map (which must start exactly at `start`) into
/// its entries, decoding unsigned-integer keys. Duplicate keys are refused.
/// Callers must have validated the buffer with [`scan_toplevel`] first.
pub(super) fn map_entries(bytes: &[u8], start: usize) -> Result<Vec<RawMapEntry>, ScanError> {
    let Some(&marker) = bytes.get(start) else {
        return err("truncated MessagePack map");
    };
    let count = match marker {
        0x80..=0x8f => usize::from(marker & 0x0f),
        0xde => read_len(bytes, start + 1, 2)?,
        0xdf => read_len(bytes, start + 1, 4)?,
        _ => return err("expected a MessagePack map"),
    };
    let mut pos = match marker {
        0x80..=0x8f => start + 1,
        0xde => start + 3,
        _ => start + 5,
    };
    let mut entries = Vec::with_capacity(count.min(64));
    for _ in 0..count {
        let (key, key_end) = read_key(bytes, pos)?;
        let RawKey::Unsigned = key else {
            return err("expected an unsigned integer map key");
        };
        let key_value = read_uint_key(bytes, pos)?;
        let value_start = key_end;
        let value_end = scan_item(bytes, key_end, MAX_DEPTH - 1)?;
        if entries
            .iter()
            .any(|entry: &RawMapEntry| entry.key_value == key_value)
        {
            return err("duplicate unsigned integer map key");
        }
        entries.push(RawMapEntry {
            key_value,
            value_start,
            value_end,
        });
        pos = value_end;
    }
    Ok(entries)
}

/// Decodes an unsigned-integer key span into a `u64`. Any unsigned marker
/// width is accepted, mirroring the typed `UnsignedSlot` visitor
/// (`deserialize_u64` via rmp-serde's marker-driven `visit_u*` mapping).
pub(super) fn read_uint_key(bytes: &[u8], start: usize) -> Result<u64, ScanError> {
    let Some(&marker) = bytes.get(start) else {
        return err("truncated MessagePack key");
    };
    let value: u64 = match marker {
        0x00..=0x7f => u64::from(marker),
        0xcc => u64::from(
            *bytes
                .get(start + 1)
                .ok_or_else(|| ScanError("truncated MessagePack key".to_owned()))?,
        ),
        0xcd => {
            let raw: [u8; 2] = bytes
                .get(start + 1..start + 3)
                .ok_or_else(|| ScanError("truncated MessagePack key".to_owned()))?
                .try_into()
                .map_err(|_| ScanError("truncated MessagePack key".to_owned()))?;
            u64::from(u16::from_be_bytes(raw))
        }
        0xce => {
            let raw: [u8; 4] = bytes
                .get(start + 1..start + 5)
                .ok_or_else(|| ScanError("truncated MessagePack key".to_owned()))?
                .try_into()
                .map_err(|_| ScanError("truncated MessagePack key".to_owned()))?;
            u64::from(u32::from_be_bytes(raw))
        }
        0xcf => {
            let raw: [u8; 8] = bytes
                .get(start + 1..start + 9)
                .ok_or_else(|| ScanError("truncated MessagePack key".to_owned()))?
                .try_into()
                .map_err(|_| ScanError("truncated MessagePack key".to_owned()))?;
            u64::from_be_bytes(raw)
        }
        _ => return err("map key must use an unsigned integer marker"),
    };
    Ok(value)
}

/// Splits a well-formed raw array (which must start exactly at `start`) into
/// `(element_start, element_end)` spans. Callers must have validated the
/// buffer with [`scan_toplevel`] first.
pub(super) fn array_elements(bytes: &[u8], start: usize) -> Result<Vec<(usize, usize)>, ScanError> {
    let Some(&marker) = bytes.get(start) else {
        return err("truncated MessagePack array");
    };
    let count = match marker {
        0x90..=0x9f => usize::from(marker & 0x0f),
        0xdc => read_len(bytes, start + 1, 2)?,
        0xdd => read_len(bytes, start + 1, 4)?,
        _ => return err("expected a MessagePack array"),
    };
    let mut pos = match marker {
        0x90..=0x9f => start + 1,
        0xdc => start + 3,
        _ => start + 5,
    };
    let mut spans = Vec::with_capacity(count.min(64));
    for _ in 0..count {
        let element_start = pos;
        let element_end = scan_item(bytes, pos, MAX_DEPTH - 1)?;
        spans.push((element_start, element_end));
        pos = element_end;
    }
    Ok(spans)
}
