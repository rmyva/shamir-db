use std::cell::Cell;
use std::io::Cursor;

use serde::{de::DeserializeOwned, Serialize};

use super::{
    external_enum::{
        EXTERNAL_ENUM_INVALID_IDENTIFIER, EXTERNAL_ENUM_INVALID_SHAPE,
        EXTERNAL_ENUM_MULTIPLE_ENTRIES,
    },
    indexed_keys::IndexedKeys,
    strict_ids::StrictIdsError,
};

thread_local! {
    static WIRE_MODE: Cell<bool> = const { Cell::new(false) };
}

struct WireModeGuard {
    previous: bool,
}

impl WireModeGuard {
    fn install() -> Self {
        let previous = WIRE_MODE.with(|mode| mode.replace(true));
        Self { previous }
    }
}

impl Drop for WireModeGuard {
    fn drop(&mut self) {
        WIRE_MODE.with(|mode| mode.set(self.previous));
    }
}

struct NamedModeGuard {
    previous: bool,
}

impl NamedModeGuard {
    fn install() -> Self {
        let previous = WIRE_MODE.with(|mode| mode.replace(false));
        Self { previous }
    }
}

impl Drop for NamedModeGuard {
    fn drop(&mut self) {
        WIRE_MODE.with(|mode| mode.set(self.previous));
    }
}

pub fn is_wire_mode() -> bool {
    WIRE_MODE.with(Cell::get)
}

/// Run `f` with the wire-mode flag OFF, restoring the previous value after.
///
/// Marker-map conversions (`$fn`/`$expr`/`$cond` write-slot operands) take
/// NAMED-shape data even when they run inside a wire-mode encode/decode;
/// this is the sanctioned way to decode such a tree consistently named
/// without leaking the mode change to the caller's own serialization.
pub fn with_named_mode<R>(f: impl FnOnce() -> R) -> R {
    let _guard = NamedModeGuard::install();
    f()
}

pub fn wire_encode<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>, rmp_serde::encode::Error> {
    let _guard = WireModeGuard::install();
    let mut serializer = rmp_serde::Serializer::new(Vec::new());
    value.serialize(IndexedKeys(&mut serializer))?;
    Ok(serializer.into_inner())
}

pub fn wire_decode<T: DeserializeOwned>(
    bytes: &[u8],
) -> Result<T, StrictIdsError<rmp_serde::decode::Error>> {
    let _guard = WireModeGuard::install();
    // Deterministic depth classification: rmp-serde 1.3.1 starts every decode
    // with a 1024-slot nesting budget and refuses with `DepthLimitExceeded`
    // when it is exhausted, but a typed decode can refuse EARLIER for an
    // unrelated structural cause, so the depth refusal would be ordered
    // nondeterministically against hostile bytes. Mirror the exact budget
    // (root container included; ext values charge a slot too) before any
    // recursion; malformed or truncated bytes keep the typed decoder's own
    // cause.
    if depth_exceeds_msgpack_budget(bytes) {
        return Err(StrictIdsError::Decode(
            rmp_serde::decode::Error::DepthLimitExceeded,
        ));
    }
    let mut deserializer = rmp_serde::Deserializer::new(Cursor::new(bytes));
    let value = T::deserialize(super::strict_ids::StrictIds::new(&mut deserializer))
        .map_err(StrictIdsError::Decode)
        .map_err(map_decode_error)?;
    if deserializer.position() != bytes.len() as u64 {
        return Err(StrictIdsError::Decode(rmp_serde::decode::Error::Syntax(
            "trailing bytes after MessagePack value".to_owned(),
        )));
    }
    Ok(value)
}

/// rmp-serde 1.3.1's nesting budget: `depth_count!` decrements the remaining
/// budget before entering each nested map/array (and ext newtype) and refuses
/// the moment it reaches zero, so the 1024th entered container is the first
/// refusal.
const RMP_SERDE_DEPTH_BUDGET: usize = 1024;

/// Iterative, non-recursive scan of the FIRST MessagePack value in `bytes`:
/// `true` only when a valid prefix enters its 1024th container (the exact
/// rmp-serde `DepthLimitExceeded` boundary). Malformed, truncated, or
/// trailing bytes return `false` — the typed decode then produces its own
/// specific cause. One stack entry per open container; scalar payloads
/// (str/bin/ext data) are skipped by declared length, never interpreted.
fn depth_exceeds_msgpack_budget(bytes: &[u8]) -> bool {
    scan_budget(bytes).unwrap_or(false)
}

/// `Some(true)` — the budget boundary was crossed; `Some(false)` — the value
/// finished within budget; `None` — malformed/truncated (no depth verdict).
fn scan_budget(bytes: &[u8]) -> Option<bool> {
    let mut open: Vec<usize> = Vec::new();
    open.push(1usize);
    let mut pos = 0usize;
    let mut containers = 0usize;
    while let Some(top) = open.last_mut() {
        if *top == 0 {
            open.pop();
            continue;
        }
        *top -= 1;
        let marker = *bytes.get(pos)?;
        pos += 1;
        let is_ext = matches!(marker, 0xc7..=0xc9 | 0xd4..=0xd8);
        let count = match marker {
            // fixint, negative fixint, nil, false, true: no payload
            0x00..=0x7f | 0xe0..=0xff | 0xc0 | 0xc2..=0xc3 => None,
            // uint 8/16/32/64, int 8/16/32/64
            0xcc..=0xd3 => {
                let width = 1usize << (marker & 3);
                pos = consume(bytes, pos, width)?;
                None
            }
            // float 32/64
            0xca | 0xcb => {
                pos = consume(bytes, pos, if marker == 0xca { 4 } else { 8 })?;
                None
            }
            // fixstr
            0xa0..=0xbf => {
                pos = consume(bytes, pos, usize::from(marker & 0x1f))?;
                None
            }
            // str 8/16/32, bin 8/16/32
            0xd9..=0xdb | 0xc4..=0xc6 => {
                let width = match marker {
                    0xd9 | 0xc4 => 1,
                    0xda | 0xc5 => 2,
                    _ => 4,
                };
                let len = take_len(bytes, &mut pos, width)?;
                pos = consume(bytes, pos, len)?;
                None
            }
            // ext 8/16/32 and fixext 1/2/4/8/16: length header (data bytes)
            // plus the type byte; charges a nesting slot like rmp-serde's
            // ext newtype but owes no child values.
            0xc7..=0xc9 | 0xd4..=0xd8 => {
                let total = if marker >= 0xd4 {
                    (1usize << (marker - 0xd4)).checked_add(1)?
                } else {
                    let width = 1usize << (marker - 0xc7);
                    take_len(bytes, &mut pos, width)?.checked_add(1)?
                };
                pos = consume(bytes, pos, total)?;
                Some(0usize)
            }
            // fixarray, array 16/32
            0x90..=0x9f => Some(usize::from(marker & 0x0f)),
            0xdc | 0xdd => Some(take_len(
                bytes,
                &mut pos,
                if marker == 0xdc { 2 } else { 4 },
            )?),
            // fixmap, map 16/32: entries count twice (key + value)
            0x80..=0x8f => Some(2usize.checked_mul(usize::from(marker & 0x0f))?),
            0xde | 0xdf => {
                let entries = take_len(bytes, &mut pos, if marker == 0xde { 2 } else { 4 })?;
                Some(entries.checked_mul(2)?)
            }
            // 0xc1 is "never used"; every other marker is unknown here.
            _ => return None,
        };
        if let Some(count) = count {
            containers += 1;
            if containers >= RMP_SERDE_DEPTH_BUDGET {
                return Some(true);
            }
            if !is_ext {
                // Debt guard: each owed child needs at least one marker byte.
                if count > bytes.len() - pos {
                    return None;
                }
                open.push(count);
            }
        }
    }
    Some(false)
}

/// Consume `n` payload bytes at `pos`, bounds-checked.
fn consume(bytes: &[u8], pos: usize, n: usize) -> Option<usize> {
    let end = pos.checked_add(n)?;
    (end <= bytes.len()).then_some(end)
}

/// Read a big-endian length header of `width` bytes at `pos`, advancing it.
fn take_len(bytes: &[u8], pos: &mut usize, width: usize) -> Option<usize> {
    let end = consume(bytes, *pos, width)?;
    let mut n = 0usize;
    for byte in &bytes[*pos..end] {
        n = n.checked_mul(256)?.checked_add(usize::from(*byte))?;
    }
    *pos = end;
    Some(n)
}

fn map_decode_error(
    error: StrictIdsError<rmp_serde::decode::Error>,
) -> StrictIdsError<rmp_serde::decode::Error> {
    match error {
        StrictIdsError::Decode(rmp_serde::decode::Error::Syntax(message))
            if message == EXTERNAL_ENUM_INVALID_IDENTIFIER
                || matches!(
                    message.as_str(),
                    "StrictIds: identifier rejected: signed marker"
                        | "StrictIds: identifier rejected: string"
                        | "StrictIds: identifier rejected: bytes"
                        | "StrictIds: identifier rejected: string enum tag"
                ) =>
        {
            StrictIdsError::InvalidIdentifier
        }
        StrictIdsError::Decode(rmp_serde::decode::Error::Syntax(message))
            if message == "StrictIds: positional struct rejected"
                || message == "StrictIds: positional struct variant rejected" =>
        {
            StrictIdsError::PositionalStruct
        }
        StrictIdsError::Decode(rmp_serde::decode::Error::Syntax(message))
            if message == EXTERNAL_ENUM_MULTIPLE_ENTRIES =>
        {
            StrictIdsError::MultipleEntries
        }
        StrictIdsError::Decode(rmp_serde::decode::Error::Syntax(message))
            if message == EXTERNAL_ENUM_INVALID_SHAPE =>
        {
            StrictIdsError::InvalidShape
        }
        error => error,
    }
}
