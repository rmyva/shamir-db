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
//! numeric `DbResponse` root `{3|16: {0: BatchResponse}}` (the one-field
//! payload wrapper), numeric `BatchResponse` field ids
//! `{0 id, 1 results, 2 plan, 4 time}`, numeric `QueryResult` field ids
//! `{1 records, 4 value}`, named root `{"kind","response"}`, named
//! `BatchResponse` `{"id","results","execution_plan",…}` and named
//! `QueryResult` `{"records",…,"value"}`; dynamic map keys (the aliases)
//! stay strings under both codecs.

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

/// The codec class of a raw root map's first key (marker-only sniff).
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
/// (push roots and numeric DB replies); everything else is the named
/// family (checked named pushes, ordinary named responses and errors).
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
    let mut offset = match map.first() {
        Some(0x80..=0x8f) => 1usize,
        Some(0xde) => 3,
        Some(0xdf) => 5,
        _ => return Err(SlotScanError::Malformed),
    };
    let mut remaining = read_count(map)?;
    while remaining > 0 {
        remaining -= 1;
        let key_len = skip_value(&map[offset..], 1)?;
        if key_matches(&map[offset..offset + key_len], key) {
            let value = &map[offset + key_len..];
            let value_len = skip_value(value, 1)?;
            return Ok(Some(&value[..value_len]));
        }
        offset += key_len;
        offset += skip_value(&map[offset..], 1)?;
    }
    Ok(None)
}

fn read_count(map: &[u8]) -> Result<usize, SlotScanError> {
    let count = match map.first() {
        Some(0x80..=0x8f) => u64::from(map[0] & 0x0f),
        Some(0xde) => be_uint(map, 1, 2),
        Some(0xdf) => be_uint(map, 1, 4),
        _ => return Err(SlotScanError::Malformed),
    };
    usize::try_from(count).map_err(|_| SlotScanError::Malformed)
}

fn be_uint(bytes: &[u8], skip: usize, width: usize) -> u64 {
    let mut value = 0u64;
    for byte in bytes.iter().skip(skip).take(width) {
        value = (value << 8) | u64::from(*byte);
    }
    value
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
        Some(0xcd) => Some(be_uint(key, 1, 2)),
        Some(0xce) => Some(be_uint(key, 1, 4)),
        Some(0xcf) => Some(be_uint(key, 1, 8)),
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
        let len = usize::try_from(be_uint(data, head, n)).ok()?;
        let total = head.checked_add(n)?.checked_add(len)?;
        (data.len() >= total).then_some(total)
    };
    let total = match marker {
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
            let total = body.checked_add(2).ok_or(SlotScanError::Malformed)?;
            (data.len() >= total).then_some(total)
        }
        0xc7 => {
            let len = usize::try_from(be_uint(data, 1, 1)).map_err(|_| SlotScanError::Malformed)?;
            let total = len.checked_add(3).ok_or(SlotScanError::Malformed)?;
            (data.len() >= total).then_some(total)
        }
        0xc8 => {
            let len = usize::try_from(be_uint(data, 1, 2)).map_err(|_| SlotScanError::Malformed)?;
            let total = len.checked_add(4).ok_or(SlotScanError::Malformed)?;
            (data.len() >= total).then_some(total)
        }
        0xc9 => {
            let len = usize::try_from(be_uint(data, 1, 4)).map_err(|_| SlotScanError::Malformed)?;
            let total = len.checked_add(6).ok_or(SlotScanError::Malformed)?;
            (data.len() >= total).then_some(total)
        }
        0x90..=0x9f => scan_container(data, 1, u64::from(marker & 0x0f), level, false),
        0x80..=0x8f => scan_container(data, 1, u64::from(marker & 0x0f), level, true),
        0xca => data.get(4).map(|_| 5),
        0xcb => data.get(8).map(|_| 9),
        0xdc => scan_container(data, 3, be_uint(data, 1, 2), level, false),
        0xdd => scan_container(data, 5, be_uint(data, 1, 4), level, false),
        0xde => scan_container(data, 3, be_uint(data, 1, 2), level, true),
        0xdf => scan_container(data, 5, be_uint(data, 1, 4), level, true),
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
    let mut remaining = usize::try_from(count).ok()?;
    if paired {
        remaining = remaining.checked_mul(2)?;
    }
    let mut offset = head;
    while remaining > 0 {
        offset += skip_value(&data[offset..], level + 1).ok()?;
        remaining -= 1;
    }
    Some(offset)
}
