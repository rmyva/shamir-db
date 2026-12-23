//! Bounded raw MessagePack span cursor for the client-side expected-slot
//! grant reader.
//!
//! The reader must find `results[alias].value` spans inside a raw reply
//! body BEFORE any typed deserialization (a generic decoded
//! `BatchResponse` is already too late to enforce the slot contract).
//! This module walks raw bytes structurally, exactly once, with checked
//! arithmetic: strings/bins/ext are skipped by declared length, container
//! nesting is capped at [`MAX_SLOT_SCAN_DEPTH`], and nothing is decoded or
//! allocated — only borrowed spans are returned.
//!
//! Byte shapes verified field by field against the frozen wire vectors:
//! `DbResponse` root `{3|16: {0: BatchResponse}}` (the one-field payload
//! wrapper), `BatchResponse` field ids `{0 id, 1 results, 2 plan, 4 time}` and
//! `QueryResult` field ids `{1 records, 4 value}`.

/// Physical MessagePack container depth bound for slot scanning.
/// Mirrors the shared raw-wire depth bound; deliberately independent of
/// any semantic filter-depth limit.
const MAX_SLOT_SCAN_DEPTH: usize = 256;

/// Why a raw body could not be structurally scanned for slot spans.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SlotScanError {
    /// Truncated marker, length header, or a declared payload running past
    /// the body; nesting past [`MAX_SLOT_SCAN_DEPTH`]; a malformed value
    /// inside a container.
    Malformed,
}

/// Whether a raw root map's first key is numeric (marker-only check).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RootClass {
    /// Nonempty map whose first key marker is an unsigned integer.
    NumericMap,
    /// Any other root (string-keyed map, non-map, empty map).
    NotNumericMap,
}

/// Which member key to look up inside a raw map span.
#[derive(Debug, Clone, Copy)]
pub(crate) enum MemberKey {
    /// An unsigned field id (numeric codec fields, DB root variant ids).
    Id(u64),
}

/// Classify a raw frame root by its first key marker alone. Never decodes:
/// a nonempty map with an unsigned first key is the numeric root family
/// (push roots and DB replies); everything else is left to the decoder to
/// refuse.
pub(crate) fn classify_root(buf: &[u8]) -> RootClass {
    let count_len = match buf.first() {
        Some(0x80..=0x8f) => 1,
        Some(0xde) => 3,
        Some(0xdf) => 5,
        _ => return RootClass::NotNumericMap,
    };
    let Some(marker) = buf.get(count_len) else {
        return RootClass::NotNumericMap;
    };
    match marker {
        0x00..=0x7f | 0xcc..=0xcf => RootClass::NumericMap,
        _ => RootClass::NotNumericMap,
    }
}

/// Look up `key` inside the raw map span `map` and return the value span.
/// The first matching entry wins; every skipped entry is fully walked, so
/// a malformed sibling value is a scan refusal (strict, order-safe).
pub(crate) fn map_member(map: &[u8], key: MemberKey) -> Result<Option<&[u8]>, SlotScanError> {
    let (mut offset, mut remaining) = map_header(map)?;
    while remaining > 0 {
        remaining -= 1;
        let rest = map.get(offset..).ok_or(SlotScanError::Malformed)?;
        let key_len = skip_value(rest, 1)?;
        let key_end = offset
            .checked_add(key_len)
            .ok_or(SlotScanError::Malformed)?;
        let key_bytes = map.get(offset..key_end).ok_or(SlotScanError::Malformed)?;
        if key_matches(key_bytes, key) {
            let value = map.get(key_end..).ok_or(SlotScanError::Malformed)?;
            let value_len = skip_value(value, 1)?;
            return Ok(Some(
                value.get(..value_len).ok_or(SlotScanError::Malformed)?,
            ));
        }
        let rest = map.get(key_end..).ok_or(SlotScanError::Malformed)?;
        let value_len = skip_value(rest, 1)?;
        offset = key_end
            .checked_add(value_len)
            .ok_or(SlotScanError::Malformed)?;
    }
    Ok(None)
}

fn map_header(map: &[u8]) -> Result<(usize, usize), SlotScanError> {
    match map.first() {
        Some(0x80..=0x8f) => Ok((1, usize::from(map[0] & 0x0f))),
        Some(0xde) => {
            let count = read_be_uint(map, 1, 2).ok_or(SlotScanError::Malformed)?;
            let count = usize::try_from(count).map_err(|_| SlotScanError::Malformed)?;
            Ok((3, count))
        }
        Some(0xdf) => {
            let count = read_be_uint(map, 1, 4).ok_or(SlotScanError::Malformed)?;
            let count = usize::try_from(count).map_err(|_| SlotScanError::Malformed)?;
            Ok((5, count))
        }
        _ => Err(SlotScanError::Malformed),
    }
}

fn read_be_uint(data: &[u8], start: usize, width: usize) -> Option<u64> {
    let end = start.checked_add(width)?;
    let bytes = data.get(start..end)?;
    let mut value = 0u64;
    for byte in bytes {
        value = (value << 8) | u64::from(*byte);
    }
    Some(value)
}

/// Decode a raw map KEY span: `true` when it equals `key`. Non-string /
/// non-unsigned keys never match and are simply skipped by the caller.
fn key_matches(key: &[u8], wanted: MemberKey) -> bool {
    match wanted {
        MemberKey::Id(wanted) => key_uint(key) == Some(wanted),
    }
}

fn key_uint(key: &[u8]) -> Option<u64> {
    match key.first() {
        Some(0x00..=0x7f) => Some(u64::from(key[0])),
        Some(0xcc) => key.get(1).copied().map(u64::from),
        Some(0xcd) => read_be_uint(key, 1, 2),
        Some(0xce) => read_be_uint(key, 1, 4),
        Some(0xcf) => read_be_uint(key, 1, 8),
        _ => None,
    }
}

/// Total encoded length of the MessagePack value at the start of `data`.
/// Depth `level` is the current container level; the root value is
/// scanned at level 1. Refuses malformed/truncated/over-deep input.
pub(crate) fn skip_value(data: &[u8], level: usize) -> Result<usize, SlotScanError> {
    if level > MAX_SLOT_SCAN_DEPTH {
        return Err(SlotScanError::Malformed);
    }
    let marker = *data.first().ok_or(SlotScanError::Malformed)?;
    let sized = |head: usize, n: usize| -> Option<usize> {
        let len = usize::try_from(read_be_uint(data, head, n)?).ok()?;
        let total = head.checked_add(n)?.checked_add(len)?;
        (data.len() >= total).then_some(total)
    };
    let ext = |head: usize, n: usize, tail: usize| -> Option<usize> {
        let len = usize::try_from(read_be_uint(data, head, n)?).ok()?;
        let total = head.checked_add(n)?.checked_add(tail)?.checked_add(len)?;
        (data.len() >= total).then_some(total)
    };
    let total =
        match marker {
            0x00..=0x7f | 0xe0..=0xff | 0xc0 | 0xc2..=0xc3 => Some(1),
            0xcc | 0xd0 => data.get(1).map(|_| 2),
            0xcd | 0xd1 => data.get(2).map(|_| 3),
            0xce | 0xd2 => data.get(4).map(|_| 5),
            0xcf | 0xd3 => data.get(8).map(|_| 9),
            0xc4 => sized(1, 1),
            0xc5 => sized(1, 2),
            0xc6 => sized(1, 4),
            0xa0..=0xbf => {
                let len = usize::from(marker & 0x1f);
                data.get(len).map(|_| len + 1)
            }
            0xd9 => sized(1, 1),
            0xda => sized(1, 2),
            0xdb => sized(1, 4),
            0xd4..=0xd8 => {
                let body = 1usize << usize::from(marker - 0xd4);
                body.checked_add(2).filter(|total| data.len() >= *total)
            }
            0xc7 => ext(1, 1, 1),
            0xc8 => ext(1, 2, 1),
            0xc9 => ext(1, 4, 1),
            0x90..=0x9f => scan_container(data, 1, u64::from(marker & 0x0f), level, false),
            0x80..=0x8f => scan_container(data, 1, u64::from(marker & 0x0f), level, true),
            0xca => data.get(4).map(|_| 5),
            0xcb => data.get(8).map(|_| 9),
            0xdc => read_be_uint(data, 1, 2)
                .and_then(|count| scan_container(data, 3, count, level, false)),
            0xdd => read_be_uint(data, 1, 4)
                .and_then(|count| scan_container(data, 5, count, level, false)),
            0xde => read_be_uint(data, 1, 2)
                .and_then(|count| scan_container(data, 3, count, level, true)),
            0xdf => read_be_uint(data, 1, 4)
                .and_then(|count| scan_container(data, 5, count, level, true)),
            _ => None,
        };
    total.ok_or(SlotScanError::Malformed)
}

fn scan_container(
    data: &[u8],
    head: usize,
    count: u64,
    level: usize,
    paired: bool,
) -> Option<usize> {
    if data.len() < head {
        return None;
    }
    let mut remaining = usize::try_from(count).ok()?;
    if paired {
        remaining = remaining.checked_mul(2)?;
    }
    let mut offset = head;
    while remaining > 0 {
        let rest = data.get(offset..)?;
        let consumed = skip_value(rest, level + 1).ok()?;
        if consumed == 0 {
            return None;
        }
        offset = offset.checked_add(consumed)?;
        remaining -= 1;
    }
    Some(offset)
}
