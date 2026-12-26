//! Bounds on a MessagePack value a guest hands to the host, checked before it
//! is decoded into a tree (one byte of input can cost ~60 bytes of host).

use shamir_types::types::value::QueryValue;

/// Maximum container nesting: decoding and dropping descend recursively.
pub(crate) const MAX_GUEST_NESTING: usize = 256;

/// Maximum number of values (scalars, containers and keys) in one payload.
pub(crate) const MAX_GUEST_ELEMENTS: u64 = 1_000_000;

/// Refuse a payload over a bound. Malformed bytes pass: the decoder that
/// follows reports them.
pub(crate) fn check_guest_payload(bytes: &[u8]) -> Result<(), String> {
    let mut open = 0usize;
    let mut stack = [0u64; MAX_GUEST_NESTING];
    let mut elements = 0u64;
    let mut i = 0usize;
    while i < bytes.len() {
        while open > 0 && stack[open - 1] == 0 {
            open -= 1;
        }
        elements += 1;
        if elements > MAX_GUEST_ELEMENTS {
            return Err(format!("value has more than {MAX_GUEST_ELEMENTS} elements"));
        }
        if open > 0 {
            stack[open - 1] -= 1;
        }
        let marker = bytes[i];
        i += 1;
        // (payload bytes to skip, container child count)
        let parsed = match marker {
            0x00..=0x7f | 0xc0 | 0xc2..=0xc3 | 0xe0..=0xff => Some((0, None)),
            0x80..=0x8f => Some((0, Some(u64::from(marker & 0x0f) * 2))),
            0x90..=0x9f => Some((0, Some(u64::from(marker & 0x0f)))),
            0xa0..=0xbf => Some((u64::from(marker & 0x1f), None)),
            0xc4 | 0xd9 => read_len(bytes, &mut i, 1).map(|n| (n, None)),
            0xc5 | 0xda => read_len(bytes, &mut i, 2).map(|n| (n, None)),
            0xc6 | 0xdb => read_len(bytes, &mut i, 4).map(|n| (n, None)),
            // ext payloads carry one extra byte for the ext type tag.
            0xc7 => read_len(bytes, &mut i, 1).map(|n| (n + 1, None)),
            0xc8 => read_len(bytes, &mut i, 2).map(|n| (n + 1, None)),
            0xc9 => read_len(bytes, &mut i, 4).map(|n| (n + 1, None)),
            0xcc | 0xd0 => Some((1, None)),
            0xcd | 0xd1 | 0xd4 => Some((2, None)),
            0xd5 => Some((3, None)),
            0xca | 0xce | 0xd2 => Some((4, None)),
            0xd6 => Some((5, None)),
            0xcb | 0xcf | 0xd3 => Some((8, None)),
            0xd7 => Some((9, None)),
            0xd8 => Some((17, None)),
            0xdc => read_len(bytes, &mut i, 2).map(|n| (0, Some(n))),
            0xdd => read_len(bytes, &mut i, 4).map(|n| (0, Some(n))),
            0xde => read_len(bytes, &mut i, 2).map(|n| (0, Some(n * 2))),
            0xdf => read_len(bytes, &mut i, 4).map(|n| (0, Some(n * 2))),
            0xc1 => None,
        };
        let Some((skip, children)) = parsed else {
            return Ok(());
        };
        match children {
            Some(count) => {
                if open == MAX_GUEST_NESTING {
                    return Err(format!(
                        "nesting depth exceeds the limit {MAX_GUEST_NESTING}"
                    ));
                }
                stack[open] = count;
                open += 1;
            }
            None => {
                let end = usize::try_from(skip).ok().and_then(|s| i.checked_add(s));
                match end {
                    Some(end) if end <= bytes.len() => i = end,
                    _ => return Ok(()),
                }
            }
        }
    }
    Ok(())
}

/// Reads a big-endian `width`-byte length field at `*i`, advancing it.
fn read_len(bytes: &[u8], i: &mut usize, width: usize) -> Option<u64> {
    let end = i.checked_add(width)?;
    let field = bytes.get(*i..end)?;
    *i = end;
    Some(field.iter().fold(0, |v, b| (v << 8) | u64::from(*b)))
}

/// Check the bounds, then decode.
pub(crate) fn decode_guest_value(bytes: &[u8]) -> Result<QueryValue, String> {
    check_guest_payload(bytes)?;
    QueryValue::from_bytes(bytes).map_err(|e| e.to_string())
}
