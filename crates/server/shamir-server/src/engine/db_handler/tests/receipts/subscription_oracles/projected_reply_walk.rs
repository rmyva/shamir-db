//! Raw-walk helpers for the projected numeric `DbResponse::Batch` reply
//! oracle (task #2262): structural slicing of the envelope and the batch
//! body, so the SW1 contextual grant reader can be fed exact value-slot
//! byte slices and the whole frame is proven consumed to its end. The
//! walker validates full extent on every container it opens; it never
//! decodes payload semantics.

use shamir_collections::new_map;
use shamir_query_types::read::OpSlot;
use shamir_query_types::subscription_wire::{CheckedGrant, ExpectedGrant, GrantSlot};

/// Re-key a builder-ordered alias map onto sequential operation slots.
pub(crate) fn remap_slots<V>(
    map: impl IntoIterator<Item = (String, V)>,
) -> shamir_collections::TMap<OpSlot, V> {
    let mut out = new_map();
    for (index, (_alias, value)) in map.into_iter().enumerate() {
        out.insert(OpSlot(index as u64), value);
    }
    out
}

/// Why a raw projected reply could not be walked structurally.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WalkError {
    /// A marker or declared length runs past the end of the frame.
    Truncated,
    /// A marker this walker does not interpret (the projected encoder
    /// never emits ext values).
    Unsupported,
}

/// The byte length of the MessagePack value starting at `bytes[0]`.
pub(crate) fn value_len(bytes: &[u8]) -> Result<usize, WalkError> {
    let marker = *bytes.first().ok_or(WalkError::Truncated)?;
    let sized = |head: usize, n: usize| -> Result<usize, WalkError> {
        if bytes.len() < head + n {
            return Err(WalkError::Truncated);
        }
        let mut len = 0usize;
        for byte in &bytes[head..head + n] {
            len = (len << 8) | usize::from(*byte);
        }
        let total = head
            .checked_add(n)
            .and_then(|t| t.checked_add(len))
            .ok_or(WalkError::Truncated)?;
        if bytes.len() < total {
            return Err(WalkError::Truncated);
        }
        Ok(total)
    };
    match marker {
        0x00..=0x7f | 0xe0..=0xff | 0xc0 | 0xc2..=0xc3 => Ok(1),
        0xcc | 0xd0 => Ok(2),
        0xcd | 0xd1 => Ok(3),
        0xce | 0xd2 => Ok(5),
        0xcf | 0xd3 => Ok(9),
        0xca => Ok(5),
        0xcb => Ok(9),
        0xc4 => sized(1, 1),
        0xc5 => sized(1, 2),
        0xc6 => sized(1, 4),
        0xa0..=0xbf => {
            let len = usize::from(marker & 0x1f);
            if bytes.len() < len + 1 {
                return Err(WalkError::Truncated);
            }
            Ok(len + 1)
        }
        0xd9 => sized(1, 1),
        0xda => sized(1, 2),
        0xdb => sized(1, 4),
        0x90..=0x9f => array_len(bytes, 1, usize::from(marker & 0x0f)),
        0xdc => {
            let len = u16_at(bytes, 1)?;
            array_len(bytes, 3, usize::from(len))
        }
        0xdd => {
            let len = u32_at(bytes, 1)?;
            array_len(bytes, 5, len)
        }
        0x80..=0x8f => map_len(bytes, 1, usize::from(marker & 0x0f)),
        0xde => {
            let len = u16_at(bytes, 1)?;
            map_len(bytes, 3, usize::from(len))
        }
        0xdf => {
            let len = u32_at(bytes, 1)?;
            map_len(bytes, 5, len)
        }
        _ => Err(WalkError::Unsupported),
    }
}

/// A big-endian `u16` header field starting at `bytes[at]`, bounds-checked.
fn u16_at(bytes: &[u8], at: usize) -> Result<u16, WalkError> {
    if bytes.len() < at + 2 {
        return Err(WalkError::Truncated);
    }
    Ok(u16::from_be_bytes([bytes[at], bytes[at + 1]]))
}

/// A big-endian `u32` header field starting at `bytes[at]`, bounds-checked.
fn u32_at(bytes: &[u8], at: usize) -> Result<usize, WalkError> {
    if bytes.len() < at + 4 {
        return Err(WalkError::Truncated);
    }
    Ok(u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]) as usize)
}

fn array_len(bytes: &[u8], head: usize, len: usize) -> Result<usize, WalkError> {
    let mut pos = head;
    for _ in 0..len {
        if pos >= bytes.len() {
            return Err(WalkError::Truncated);
        }
        let step = value_len(&bytes[pos..])?;
        pos += step;
    }
    Ok(pos)
}

fn map_len(bytes: &[u8], head: usize, len: usize) -> Result<usize, WalkError> {
    let mut pos = head;
    for _ in 0..len {
        if pos >= bytes.len() {
            return Err(WalkError::Truncated);
        }
        pos += value_len(&bytes[pos..])?;
        if pos >= bytes.len() {
            return Err(WalkError::Truncated);
        }
        pos += value_len(&bytes[pos..])?;
    }
    Ok(pos)
}

fn read_uint(bytes: &[u8]) -> Result<(u64, usize), WalkError> {
    let marker = *bytes.first().ok_or(WalkError::Truncated)?;
    let sized = |n: usize| -> Result<u64, WalkError> {
        if bytes.len() < n + 1 {
            return Err(WalkError::Truncated);
        }
        let mut value = 0u64;
        for byte in &bytes[1..n + 1] {
            value = (value << 8) | u64::from(*byte);
        }
        Ok(value)
    };
    match marker {
        0x00..=0x7f => Ok((u64::from(marker), 1)),
        0xcc => Ok((sized(1)?, 2)),
        0xcd => Ok((sized(2)?, 3)),
        0xce => Ok((sized(4)?, 5)),
        0xcf => Ok((sized(8)?, 9)),
        _ => Err(WalkError::Unsupported),
    }
}

fn read_str(bytes: &[u8]) -> Result<(&str, usize), WalkError> {
    let len_bytes = value_len(bytes)?;
    let (head, len) = match bytes[0] {
        0xa0..=0xbf => (1, usize::from(bytes[0] & 0x1f)),
        0xd9 => (2, usize::from(bytes[1])),
        0xda => (3, usize::from(u16::from_be_bytes([bytes[1], bytes[2]]))),
        0xdb => (
            5,
            usize::try_from(u32::from_be_bytes([bytes[1], bytes[2], bytes[3], bytes[4]]))
                .map_err(|_| WalkError::Unsupported)?,
        ),
        _ => return Err(WalkError::Unsupported),
    };
    let text =
        core::str::from_utf8(&bytes[head..head + len]).map_err(|_| WalkError::Unsupported)?;
    debug_assert_eq!(head + len, len_bytes);
    Ok((text, len_bytes))
}

/// One raw map entry: the numeric or string key as it appears on the
/// wire, and the exact byte slice of the value.
pub(crate) struct RawEntry<'a> {
    pub id: Option<u64>,
    pub name: Option<&'a str>,
    pub value: &'a [u8],
}

/// Walk a complete MessagePack map frame into raw entries, consuming it
/// to its end (trailing bytes are `Truncated` by construction).
pub(crate) fn raw_map_entries(bytes: &[u8]) -> Result<Vec<RawEntry<'_>>, WalkError> {
    let marker = *bytes.first().ok_or(WalkError::Truncated)?;
    let (head, len) = match marker {
        0x80..=0x8f => (1, usize::from(marker & 0x0f)),
        0xde => (3, usize::from(u16::from_be_bytes([bytes[1], bytes[2]]))),
        0xdf => (
            5,
            usize::try_from(u32::from_be_bytes([bytes[1], bytes[2], bytes[3], bytes[4]]))
                .map_err(|_| WalkError::Unsupported)?,
        ),
        _ => return Err(WalkError::Unsupported),
    };
    let mut pos = head;
    let mut entries = Vec::with_capacity(len);
    for _ in 0..len {
        let key_len = value_len(&bytes[pos..]).map_err(|_| WalkError::Truncated)?;
        let (id, name) = match bytes[pos] {
            0x00..=0x7f | 0xcc..=0xcf => {
                let (value, _) = read_uint(&bytes[pos..])?;
                (Some(value), None)
            }
            0xa0..=0xbf | 0xd9 | 0xda | 0xdb => {
                let (text, _) = read_str(&bytes[pos..])?;
                (None, Some(text))
            }
            _ => return Err(WalkError::Unsupported),
        };
        pos += key_len;
        let value_len = value_len(&bytes[pos..])?;
        entries.push(RawEntry {
            id,
            name,
            value: &bytes[pos..pos + value_len],
        });
        pos += value_len;
    }
    if pos != bytes.len() {
        return Err(WalkError::Truncated);
    }
    Ok(entries)
}

fn entry_by_id<'b>(entries: &[RawEntry<'b>], id: u64) -> Option<&'b [u8]> {
    entries
        .iter()
        .find(|entry| entry.id == Some(id))
        .map(|entry| entry.value)
}

fn entry_by_name<'b>(entries: &[RawEntry<'b>], name: &str) -> Option<&'b [u8]> {
    entries
        .iter()
        .find(|entry| entry.name == Some(name))
        .map(|entry| entry.value)
}

/// Validate the numeric `DbResponse::Batch` envelope (`81 03 81 00`) and
/// return the exact byte slice of the batch body.
pub(crate) fn projected_envelope_body(bytes: &[u8]) -> Result<&[u8], WalkError> {
    let root = raw_map_entries(bytes)?;
    if root.len() != 1 || root[0].id != Some(3) {
        return Err(WalkError::Unsupported);
    }
    let payload = raw_map_entries(root[0].value)?;
    if payload.len() != 1 || payload[0].id != Some(0) {
        return Err(WalkError::Unsupported);
    }
    Ok(payload[0].value)
}

/// The `results` map slice of a walked batch body (field id 1).
pub(crate) fn results_field(body: &[u8]) -> Result<&[u8], WalkError> {
    let entries = raw_map_entries(body)?;
    entry_by_id(&entries, 1).ok_or(WalkError::Unsupported)
}

/// The raw `QueryResult` map slice of one alias inside `results`.
pub(crate) fn alias_result<'a>(results: &'a [u8], alias: &str) -> Result<&'a [u8], WalkError> {
    let entries = raw_map_entries(results)?;
    entry_by_name(&entries, alias).ok_or(WalkError::Unsupported)
}

/// The raw value-slot bytes (field id 4) of one walked `QueryResult`.
pub(crate) fn value_slot(result: &[u8]) -> Result<&[u8], WalkError> {
    let entries = raw_map_entries(result)?;
    entry_by_id(&entries, 4).ok_or(WalkError::Unsupported)
}

/// Read and check one walked value slot as the expected typed grant.
pub(crate) fn read_slot(
    alias: &str,
    raw: &[u8],
    expected: ExpectedGrant,
) -> Result<CheckedGrant, WalkError> {
    GrantSlot::new(alias, raw, expected)
        .read()
        .map_err(|_| WalkError::Unsupported)
}
