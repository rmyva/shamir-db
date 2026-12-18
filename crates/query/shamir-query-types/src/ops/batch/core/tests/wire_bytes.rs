//! Structural MessagePack byte machinery shared by the preflight fixtures:
//! header parsing, structure-aware skipping, path lookup and declared-count /
//! declared-length inflation. Pure parsing; no typed decoding.

pub(crate) fn u16_at(bytes: &[u8], pos: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*bytes.get(pos)?, *bytes.get(pos + 1)?]))
}

pub(crate) fn u32_at(bytes: &[u8], pos: usize) -> Option<u32> {
    Some(u32::from_be_bytes([
        *bytes.get(pos)?,
        *bytes.get(pos + 1)?,
        *bytes.get(pos + 2)?,
        *bytes.get(pos + 3)?,
    ]))
}

/// `u32` → `usize` for length fields. `usize::from(u32)` does not exist in
/// std, so every conversion goes through the checked form; on this crate's
/// 64-bit test targets a u32 length always fits, and on a hypothetical
/// 16-bit target the conversion fails cleanly (`None`) instead of
/// truncating.
pub(crate) fn usize_of_u32(value: u32) -> Option<usize> {
    usize::try_from(value).ok()
}

/// One parsed MessagePack map/array header.
pub(crate) struct Header {
    pub is_map: bool,
    pub declared: u64,
    /// Byte offset of the first header byte.
    pub pos: usize,
    /// Header length in bytes.
    pub len: usize,
}

/// Parse the map/array header at `pos` (fix, 16 and 32 forms).
pub(crate) fn read_header(bytes: &[u8], pos: usize) -> Option<Header> {
    let marker = *bytes.get(pos)?;
    match marker {
        0x80..=0x8f => Some(Header {
            is_map: true,
            declared: u64::from(marker & 0x0f),
            pos,
            len: 1,
        }),
        0xde => Some(Header {
            is_map: true,
            declared: u64::from(u16_at(bytes, pos + 1)?),
            pos,
            len: 3,
        }),
        0xdf => Some(Header {
            is_map: true,
            declared: u64::from(u32_at(bytes, pos + 1)?),
            pos,
            len: 5,
        }),
        0x90..=0x9f => Some(Header {
            is_map: false,
            declared: u64::from(marker & 0x0f),
            pos,
            len: 1,
        }),
        0xdc => Some(Header {
            is_map: false,
            declared: u64::from(u16_at(bytes, pos + 1)?),
            pos,
            len: 3,
        }),
        0xdd => Some(Header {
            is_map: false,
            declared: u64::from(u32_at(bytes, pos + 1)?),
            pos,
            len: 5,
        }),
        _ => None,
    }
}

/// Structural MessagePack walker: returns the byte offset just past the
/// value starting at `pos`. Containers parse their DECLARED count of
/// members — a map skips BOTH the key and the associated value of each
/// pair, an array skips each item — with checked arithmetic and bounds
/// checks at every step; a declared member count larger than the actual
/// body yields `None` once the bytes run out.
pub(crate) fn skip_value(bytes: &[u8], pos: usize) -> Option<usize> {
    if pos >= bytes.len() {
        return None;
    }
    if let Some(header) = read_header(bytes, pos) {
        let mut end = pos.checked_add(header.len)?;
        for _ in 0..header.declared {
            end = skip_value(bytes, end)?; // key
            if header.is_map {
                end = skip_value(bytes, end)?; // associated value
            }
        }
        return (end <= bytes.len()).then_some(end);
    }
    let marker = *bytes.get(pos)?;
    let mut end = pos.checked_add(1)?;
    end = match marker {
        // fixstr / str8 / str16 / str32
        0xa0..=0xbf => end.checked_add(usize::from(marker & 0x1f))?,
        0xd9 => end.checked_add(usize::from(*bytes.get(pos + 1)?))?,
        0xda => end.checked_add(usize::from(u16_at(bytes, pos + 1)?))?,
        0xdb => end.checked_add(usize_of_u32(u32_at(bytes, pos + 1)?)?)?,
        // bin8 / bin16 / bin32
        0xc4 => end.checked_add(usize::from(*bytes.get(pos + 1)?))?,
        0xc5 => end.checked_add(usize::from(u16_at(bytes, pos + 1)?))?,
        0xc6 => end.checked_add(usize_of_u32(u32_at(bytes, pos + 1)?)?)?,
        // ext8 / ext16 / ext32: type byte + data
        0xc7 => end.checked_add(2usize.checked_add(usize::from(*bytes.get(pos + 1)?))?)?,
        0xc8 => end.checked_add(3usize.checked_add(usize::from(u16_at(bytes, pos + 1)?))?)?,
        0xc9 => end.checked_add(5usize.checked_add(usize_of_u32(u32_at(bytes, pos + 1)?)?)?)?,
        // fixext1/2/4/8/16: type byte + data
        0xd4 => end.checked_add(2)?,
        0xd5 => end.checked_add(3)?,
        0xd6 => end.checked_add(5)?,
        0xd7 => end.checked_add(9)?,
        0xd8 => end.checked_add(17)?,
        // float32 / float64
        0xca => end.checked_add(4)?,
        0xcb => end.checked_add(8)?,
        // uint8/16/32/64
        0xcc => end.checked_add(1)?,
        0xcd => end.checked_add(2)?,
        0xce => end.checked_add(4)?,
        0xcf => end.checked_add(8)?,
        // int8/16/32/64
        0xd0 => end.checked_add(1)?,
        0xd1 => end.checked_add(2)?,
        0xd2 => end.checked_add(4)?,
        0xd3 => end.checked_add(8)?,
        // positive fixint, nil, false, true, negative fixint
        0x00..=0x7f | 0xc0 | 0xc2 | 0xc3 | 0xe0..=0xff => end,
        // 0xc1 (never-used code) and any other marker: not a value.
        _ => return None,
    };
    (end <= bytes.len()).then_some(end)
}

pub(crate) fn string_at(bytes: &[u8], pos: usize) -> Option<String> {
    let marker = *bytes.get(pos)?;
    let (len, hdr) = match marker {
        0xa0..=0xbf => (usize::from(marker & 0x1f), 1),
        0xd9 => (usize::from(*bytes.get(pos + 1)?), 2),
        0xda => (usize::from(u16_at(bytes, pos + 1)?), 3),
        0xdb => (usize_of_u32(u32_at(bytes, pos + 1)?)?, 5),
        _ => return None,
    };
    let start = pos.checked_add(hdr)?;
    let slice = bytes.get(start..start.checked_add(len)?)?;
    String::from_utf8(slice.to_vec()).ok()
}

/// Walk a map at `pos` along `path` of string keys; returns the byte offset
/// of the VALUE under the full path. Non-string keys are skipped as values,
/// not fatal.
pub(crate) fn find_in_map(bytes: &[u8], path: &[&str], pos: usize) -> Option<usize> {
    let header = read_header(bytes, pos)?;
    if !header.is_map {
        return None;
    }
    let mut cursor = pos.checked_add(header.len)?;
    for _ in 0..header.declared {
        let key_end = skip_value(bytes, cursor)?;
        if let Some(key) = string_at(bytes, cursor) {
            if key == path[0] {
                return if path.len() == 1 {
                    Some(key_end)
                } else {
                    find_in_map(bytes, &path[1..], key_end)
                };
            }
        }
        cursor = skip_value(bytes, key_end)?;
    }
    None
}

/// Byte offset of the value selected by `path` of map keys.
pub(crate) fn find_value_pos(bytes: &[u8], path: &[&str]) -> Option<usize> {
    find_in_map(bytes, path, 0)
}

/// Parse an unsigned integer member ID from its MessagePack key value.
pub(crate) fn uint_at(bytes: &[u8], pos: usize) -> Option<u64> {
    let marker = *bytes.get(pos)?;
    match marker {
        0x00..=0x7f => Some(u64::from(marker)),
        0xcc => Some(u64::from(*bytes.get(pos + 1)?)),
        0xcd => Some(u64::from(u16_at(bytes, pos + 1)?)),
        0xce => Some(u64::from(u32_at(bytes, pos + 1)?)),
        0xcf => Some(u64::from_be_bytes([
            *bytes.get(pos + 1)?,
            *bytes.get(pos + 2)?,
            *bytes.get(pos + 3)?,
            *bytes.get(pos + 4)?,
            *bytes.get(pos + 5)?,
            *bytes.get(pos + 6)?,
            *bytes.get(pos + 7)?,
            *bytes.get(pos + 8)?,
        ])),
        _ => None,
    }
}

/// Walk numeric map member IDs to a value offset; all keys and values are
/// still parsed and skipped structurally.
pub(crate) fn find_in_numeric_map(bytes: &[u8], path: &[u64], pos: usize) -> Option<usize> {
    let header = read_header(bytes, pos)?;
    if !header.is_map || path.is_empty() {
        return None;
    }
    let mut cursor = pos.checked_add(header.len)?;
    for _ in 0..header.declared {
        let key_end = skip_value(bytes, cursor)?;
        if uint_at(bytes, cursor) == Some(path[0]) {
            return if path.len() == 1 {
                Some(key_end)
            } else {
                find_in_numeric_map(bytes, &path[1..], key_end)
            };
        }
        cursor = skip_value(bytes, key_end)?;
    }
    None
}

pub(crate) fn find_numeric_collection(bytes: &[u8], path: &[u64]) -> Option<Header> {
    let pos = find_in_numeric_map(bytes, path, 0)?;
    read_header(bytes, pos)
}

pub(crate) fn find_numeric_value_pos(bytes: &[u8], path: &[u64]) -> Option<usize> {
    find_in_numeric_map(bytes, path, 0)
}

#[derive(Clone, Copy)]
pub(crate) enum StrBinKind {
    Str8,
    Str16,
    Str32,
    Bin8,
    Bin16,
    Bin32,
}

/// Parse the string/binary header ACTUALLY PRESENT at `pos` from the bytes
/// (real marker parsing, no scanning): `(declared length, header length)`.
/// Covers fixstr (the producers' short fields) and the str8/16/32,
/// bin8/16/32 forms written by [`inflate_string_len`].
pub(crate) fn strbin_header_at(bytes: &[u8], pos: usize) -> Option<(u64, usize)> {
    let marker = *bytes.get(pos)?;
    match marker {
        0xa0..=0xbf => Some((u64::from(marker & 0x1f), 1)),
        0xd9 | 0xc4 => Some((u64::from(*bytes.get(pos + 1)?), 2)),
        0xda | 0xc5 => Some((u64::from(u16_at(bytes, pos + 1)?), 3)),
        0xdb | 0xc6 => Some((u64::from(u32_at(bytes, pos + 1)?), 5)),
        _ => None,
    }
}

pub(crate) fn inflate_numeric_string_len(
    bytes: &[u8],
    path: &[u64],
    kind: StrBinKind,
) -> Option<Vec<u8>> {
    inflate_string_len_at(bytes, find_numeric_value_pos(bytes, path)?, kind)
}

fn inflate_string_len_at(bytes: &[u8], pos: usize, kind: StrBinKind) -> Option<Vec<u8>> {
    let (marker, hdr_len, max_len) = match kind {
        StrBinKind::Str8 => (0xd9, 2usize, u64::from(u8::MAX)),
        StrBinKind::Str16 => (0xda, 3, u64::from(u16::MAX)),
        StrBinKind::Str32 => (0xdb, 5, u64::from(u32::MAX)),
        StrBinKind::Bin8 => (0xc4, 2, u64::from(u8::MAX)),
        StrBinKind::Bin16 => (0xc5, 3, u64::from(u16::MAX)),
        StrBinKind::Bin32 => (0xc6, 5, u64::from(u32::MAX)),
    };
    let (_, old_hdr_len) = strbin_header_at(bytes, pos)?;
    let remaining = bytes.len().checked_sub(pos)?.checked_sub(old_hdr_len)?;
    let declared = u64::from(u32::try_from(remaining.checked_add(1)?).ok()?);
    if declared > max_len {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() + hdr_len - old_hdr_len);
    out.extend_from_slice(bytes.get(..pos)?);
    out.push(marker);
    let width = hdr_len - 1;
    out.extend_from_slice(&declared.to_be_bytes()[8 - width..]);
    out.extend_from_slice(bytes.get(pos.checked_add(old_hdr_len)?..)?);
    Some(out)
}

/// Rewrite the declared count of `header` to `new_count` using the widest
/// (32-bit) header form, keeping the body bytes unchanged.
pub(crate) fn inflate_collection(bytes: &[u8], header: &Header, new_count: u32) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(bytes.len() + 4);
    out.extend_from_slice(bytes.get(..header.pos)?);
    out.push(if header.is_map { 0xdf } else { 0xdd });
    out.extend_from_slice(&new_count.to_be_bytes());
    out.extend_from_slice(bytes.get(header.pos.checked_add(header.len)?..)?);
    Some(out)
}
