//! Allocation-free, iterative MessagePack structural scanner.
//!
//! Returns the byte length of exactly the first MessagePack value in a
//! buffer. Fixed stack array, no recursion, no heap allocation, no
//! out-of-bounds reads. Trailing bytes after the first value are neither
//! counted nor read.

use core::fmt;

/// Maximum number of bytes the first value may consume (64 MiB).
pub(crate) const MAX_FIRST_VALUE_BYTES: usize = 64 * 1024 * 1024;

/// Maximum nesting depth of containers (arrays/maps) inside the first value.
pub(crate) const MAX_CONTAINER_DEPTH: usize = 128;

/// Typed errors for the scanner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScanError {
    /// The buffer ends in the middle of a value or header.
    Truncated,
    /// The byte is not a valid MessagePack marker (includes reserved `0xC1`).
    InvalidMarker(u8),
    /// Nesting exceeded [`MAX_CONTAINER_DEPTH`].
    DepthLimit,
    /// The first value would exceed [`MAX_FIRST_VALUE_BYTES`] bytes.
    SizeLimit,
}

impl fmt::Display for ScanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ScanError::Truncated => write!(f, "messagepack data truncated"),
            ScanError::InvalidMarker(b) => write!(f, "invalid messagepack marker 0x{b:02X}"),
            ScanError::DepthLimit => write!(f, "container nesting exceeds depth limit"),
            ScanError::SizeLimit => write!(f, "first value exceeds size limit"),
        }
    }
}

impl core::error::Error for ScanError {}

/// One open container: child *values* (not pairs) still expected inside it.
/// For maps the pair count is doubled on push, so every key and every value
/// consumes one child slot.
#[derive(Clone, Copy)]
struct Frame {
    remaining_children: usize,
}

/// Byte length of exactly the first MessagePack value in `data`.
pub(crate) fn scan_first_value(data: &[u8]) -> Result<usize, ScanError> {
    let mut frames = [Frame {
        remaining_children: 0,
    }; MAX_CONTAINER_DEPTH];
    let mut depth: usize = 0;
    let mut pos: usize = 0;

    loop {
        let marker = *data.get(pos).ok_or(ScanError::Truncated)?;
        pos += 1;

        if is_container_marker(marker) {
            if depth >= MAX_CONTAINER_DEPTH {
                return Err(ScanError::DepthLimit);
            }
            let mut children = container_child_count(data, marker, &mut pos)?;
            if is_map_marker(marker) {
                // A map with n entries holds 2n child values (n keys + n values).
                children = children.checked_mul(2).ok_or(ScanError::SizeLimit)?;
            }
            frames[depth] = Frame {
                remaining_children: children,
            };
            depth += 1;
            // Header bytes (marker plus any 16/32-bit count) count toward
            // the limit; check before any early return so a first value
            // made of many empty children cannot advance `pos` past the
            // cap without a typed refusal.
            if pos > MAX_FIRST_VALUE_BYTES {
                return Err(ScanError::SizeLimit);
            }
            if frames[depth - 1].remaining_children == 0 {
                // Empty container: it closes immediately and, unless it is the
                // outermost value, counts as one child of its parent.
                depth -= 1;
                if depth > 0 {
                    complete_child(&mut frames, &mut depth);
                }
                if depth == 0 {
                    return Ok(pos);
                }
            }
        } else {
            scan_value(data, marker, &mut pos)?;
            if pos > MAX_FIRST_VALUE_BYTES {
                return Err(ScanError::SizeLimit);
            }
            if depth == 0 {
                return Ok(pos);
            }
            // The completed scalar is one child of the innermost open
            // container; closing exhausted containers cascades upward.
            complete_child(&mut frames, &mut depth);
            if depth == 0 {
                return Ok(pos);
            }
        }
    }
}

/// Account for one completed child value of the innermost open container.
/// When that container's children are exhausted it closes, and closing it
/// completes one child of *its* parent; this cascades until either a
/// container still has children left or the first value is fully consumed
/// (`depth == 0`).
fn complete_child(frames: &mut [Frame; MAX_CONTAINER_DEPTH], depth: &mut usize) {
    loop {
        let top = *depth - 1;
        frames[top].remaining_children -= 1;
        if frames[top].remaining_children > 0 {
            return;
        }
        // Container at `top` is fully scanned: close it.
        *depth = top;
        if *depth == 0 {
            return;
        }
    }
}

/// True for fixmap/fixarray/array16/array32/map16/map32 markers.
fn is_container_marker(marker: u8) -> bool {
    matches!(marker, 0x80..=0x8F | 0x90..=0x9F | 0xDC | 0xDD | 0xDE | 0xDF)
}

/// True for fixmap/map16/map32 markers.
fn is_map_marker(marker: u8) -> bool {
    matches!(marker, 0x80..=0x8F | 0xDE | 0xDF)
}

/// Child-pair count for a container marker, reading the big-endian header
/// for the 16/32 forms and advancing `pos` past it.
fn container_child_count(data: &[u8], marker: u8, pos: &mut usize) -> Result<usize, ScanError> {
    match marker {
        0x80..=0x9F => Ok((marker & 0x0F) as usize),
        0xDC | 0xDE => Ok(read_u16(data, pos)? as usize),
        0xDD | 0xDF => Ok(read_u32(data, pos)? as usize),
        _ => Err(ScanError::InvalidMarker(marker)),
    }
}

/// Scan one non-container value, advancing `pos` past its bytes.
fn scan_value(data: &[u8], marker: u8, pos: &mut usize) -> Result<(), ScanError> {
    match marker {
        // positive fixint / negative fixint / nil / false / true
        0x00..=0x7F | 0xC0 | 0xC2 | 0xC3 | 0xE0..=0xFF => Ok(()),
        // fixstr
        0xA0..=0xBF => {
            let len = (marker & 0x1F) as usize;
            take(data, pos, len)?;
            Ok(())
        }
        // bin 8/16/32
        0xC4 => {
            let len = read_u8(data, pos)? as usize;
            take(data, pos, len)?;
            Ok(())
        }
        0xC5 => {
            let len = read_u16(data, pos)? as usize;
            take(data, pos, len)?;
            Ok(())
        }
        0xC6 => {
            let len = read_u32(data, pos)? as usize;
            take(data, pos, len)?;
            Ok(())
        }
        // ext 8/16/32 (type byte then payload)
        0xC7 => {
            let len = read_u8(data, pos)? as usize;
            let _ty = read_ext_type(data, pos)?;
            take(data, pos, len)?;
            Ok(())
        }
        0xC8 => {
            let len = read_u16(data, pos)? as usize;
            let _ty = read_ext_type(data, pos)?;
            take(data, pos, len)?;
            Ok(())
        }
        0xC9 => {
            let len = read_u32(data, pos)? as usize;
            let _ty = read_ext_type(data, pos)?;
            take(data, pos, len)?;
            Ok(())
        }
        // float 32/64, uint 8/16/32/64, int 8/16/32/64
        0xCA..=0xD3 => {
            let len: usize = match marker {
                0xCC | 0xD0 => 1,
                0xCD | 0xD1 => 2,
                0xCA | 0xCE | 0xD2 => 4,
                0xCB | 0xCF | 0xD3 => 8,
                _ => unreachable!("numeric marker match is exhaustive"),
            };
            take(data, pos, len)?;
            Ok(())
        }
        // fixext 1/2/4/8/16 (type byte then payload)
        0xD4..=0xD8 => {
            let len = 1usize << (marker - 0xD4);
            let _ty = read_ext_type(data, pos)?;
            take(data, pos, len)?;
            Ok(())
        }
        // 0xD9 fixstr prefix; str 8/16/32
        0xD9 => {
            let len = read_u8(data, pos)? as usize;
            take(data, pos, len)?;
            Ok(())
        }
        0xDA => {
            let len = read_u16(data, pos)? as usize;
            take(data, pos, len)?;
            Ok(())
        }
        0xDB => {
            let len = read_u32(data, pos)? as usize;
            take(data, pos, len)?;
            Ok(())
        }
        // 0xC1 is reserved and must be rejected.
        0xC1 => Err(ScanError::InvalidMarker(marker)),
        // array 16/32 and map 16/32 are handled as containers upstream and
        // never reach here.
        _ => Err(ScanError::InvalidMarker(marker)),
    }
}

fn read_u8(data: &[u8], pos: &mut usize) -> Result<u8, ScanError> {
    let b = *data.get(*pos).ok_or(ScanError::Truncated)?;
    *pos += 1;
    Ok(b)
}

fn read_u16(data: &[u8], pos: &mut usize) -> Result<u16, ScanError> {
    let hi = read_u8(data, pos)?;
    let lo = read_u8(data, pos)?;
    Ok(u16::from_be_bytes([hi, lo]))
}

fn read_u32(data: &[u8], pos: &mut usize) -> Result<u32, ScanError> {
    let b0 = read_u8(data, pos)?;
    let b1 = read_u8(data, pos)?;
    let b2 = read_u8(data, pos)?;
    let b3 = read_u8(data, pos)?;
    Ok(u32::from_be_bytes([b0, b1, b2, b3]))
}

fn read_ext_type(data: &[u8], pos: &mut usize) -> Result<i8, ScanError> {
    let b = read_u8(data, pos)?;
    Ok(b as i8)
}

/// Consume exactly `len` bytes at `*pos`, with overflow-safe bounds checks.
fn take<'a>(data: &'a [u8], pos: &mut usize, len: usize) -> Result<&'a [u8], ScanError> {
    let end = (*pos).checked_add(len).ok_or(ScanError::Truncated)?;
    if end > data.len() {
        return Err(ScanError::Truncated);
    }
    let slice = &data[(*pos)..end];
    *pos = end;
    Ok(slice)
}
