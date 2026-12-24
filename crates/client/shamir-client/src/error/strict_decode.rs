//! Strict MessagePack decode of peer bytes.

use serde::de::DeserializeOwned;

use shamir_query_types::wire::preflight::ReplyDecodeError;

use super::ClientError;

/// Maximum scanner depth for generic peer protocols.
const MAX_SCAN_DEPTH: usize = shamir_query_types::wire::preflight::raw_cursor::MAX_RAW_WIRE_DEPTH;

/// Big-endian `n`-byte integer starting at `skip`, or `None` on truncation.
fn be_int(bytes: &[u8], skip: usize, n: usize) -> Option<u64> {
    if bytes.len() < skip + n {
        return None;
    }
    let mut value = 0u64;
    for byte in &bytes[skip..skip + n] {
        value = (value << 8) | u64::from(*byte);
    }
    Some(value)
}

/// Bytes consumed by the ONE leading MessagePack value in `bytes`, or `None`
/// when the bytes are malformed or truncated. Checked lengths and bounded
/// nesting; `0xc1` is never accepted. Lengths convert through `usize` so a
/// 32-bit target rejects overlong declared sizes instead of wrapping.
fn scan_value(bytes: &[u8], parent_depth: usize) -> Option<usize> {
    let marker = bytes.first().copied()?;
    let sized = |head: usize, n: usize| -> Option<usize> {
        let len = usize::try_from(be_int(bytes, head, n)?).ok()?;
        let total = head.checked_add(n)?.checked_add(len)?;
        (bytes.len() >= total).then_some(total)
    };
    match marker {
        0x00..=0x7f | 0xe0..=0xff | 0xc0 | 0xc2 | 0xc3 => Some(1),
        0xcc | 0xd0 => bytes.get(1).map(|_| 2),
        0xcd | 0xd1 => bytes.get(2).map(|_| 3),
        0xce | 0xd2 => bytes.get(4).map(|_| 5),
        0xcf | 0xd3 => bytes.get(8).map(|_| 9),
        0xc4 => sized(1, 1),
        0xc5 => sized(1, 2),
        0xc6 => sized(1, 4),
        0xa0..=0xbf => {
            let len = usize::from(marker & 0x1f);
            bytes.get(len).map(|_| len + 1)
        }
        0xd9 => sized(1, 1),
        0xda => sized(1, 2),
        0xdb => sized(1, 4),
        0xd4..=0xd8 => {
            let body = 1usize << usize::from(marker - 0xd4);
            let total = body.checked_add(2)?;
            (bytes.len() >= total).then_some(total)
        }
        0xc7 => {
            let len = usize::try_from(be_int(bytes, 1, 1)?).ok()?;
            let total = len.checked_add(3)?;
            (bytes.len() >= total).then_some(total)
        }
        0xc8 => {
            let len = usize::try_from(be_int(bytes, 1, 2)?).ok()?;
            let total = len.checked_add(4)?;
            (bytes.len() >= total).then_some(total)
        }
        0xc9 => {
            let len = usize::try_from(be_int(bytes, 1, 4)?).ok()?;
            let total = len.checked_add(6)?;
            (bytes.len() >= total).then_some(total)
        }
        0x90..=0x9f => scan_container(bytes, 1, u64::from(marker & 0x0f), parent_depth, false),
        0x80..=0x8f => scan_container(bytes, 1, u64::from(marker & 0x0f), parent_depth, true),
        0xca => bytes.get(4).map(|_| 5),
        0xcb => bytes.get(8).map(|_| 9),
        0xdc => scan_container(bytes, 3, be_int(bytes, 1, 2)?, parent_depth, false),
        0xdd => scan_container(bytes, 5, be_int(bytes, 1, 4)?, parent_depth, false),
        0xde => scan_container(bytes, 3, be_int(bytes, 1, 2)?, parent_depth, true),
        0xdf => scan_container(bytes, 5, be_int(bytes, 1, 4)?, parent_depth, true),
        0xc1 => None,
    }
}

fn scan_container(
    bytes: &[u8],
    head: usize,
    count: u64,
    parent_depth: usize,
    paired: bool,
) -> Option<usize> {
    let depth = parent_depth.checked_add(1)?;
    if depth > MAX_SCAN_DEPTH {
        return None;
    }
    scan_repeated(bytes, head, count, depth, paired)
}

/// Consume `count` values (twice as many for maps) after a `head`-byte
/// header. Each element consumes at least one byte, so the loop is bounded
/// by the input length regardless of the declared count.
fn scan_repeated(
    bytes: &[u8],
    head: usize,
    count: u64,
    depth: usize,
    paired: bool,
) -> Option<usize> {
    let mut remaining = usize::try_from(count).ok()?;
    if paired {
        remaining = remaining.checked_mul(2)?;
    }
    let mut offset = head;
    while remaining > 0 {
        offset += scan_value(&bytes[offset..], depth)?;
        remaining -= 1;
    }
    Some(offset)
}

fn refuse_decode(reason: &str) -> ClientError {
    <rmp_serde::decode::Error as serde::de::Error>::custom(reason).into()
}

/// Compute the leading value's extent with [`scan_value`] for the generic
/// peer protocols served by [`decode_strict`]. The scan enforces the shared
/// physical MessagePack depth bound before recursive deserialization.
/// (Database replies use the shared `decode_db_response` entry of
/// `shamir-query-types` instead.)
fn strict_scan(bytes: &[u8]) -> Result<usize, ClientError> {
    scan_value(bytes, 0)
        .ok_or_else(|| refuse_decode("strict decode refused: malformed or truncated payload"))
}

/// Deserialize the already-validated complete `bytes` body with a borrowed
/// `rmp_serde::from_slice`; str and bin fields stay borrowed from the original
/// input rather than a decoder scratch buffer.
fn strict_decode_full<T: DeserializeOwned>(bytes: &[u8], end: usize) -> Result<T, ClientError> {
    let value = rmp_serde::from_slice(&bytes[..end])?;
    if end != bytes.len() {
        return Err(refuse_decode(&format!(
            "strict decode refused: consumed {end} of {} bytes (trailing data)",
            bytes.len()
        )));
    }
    Ok(value)
}

/// Shared strict MessagePack decode for every peer-byte surface: one value
/// is decoded and the input MUST be fully consumed, otherwise the payload
/// is refused as a typed decode error. The scanner enforces the shared raw
/// wire-depth bound before recursive deserialization; plain rmp-serde
/// `from_slice` otherwise ignores bytes after its first value.
///
/// The leading value's extent is computed by [`scan_value`] over the input
/// WITHOUT copying it; the value itself is then deserialized by
/// `rmp_serde::from_slice` over that prefix of the ORIGINAL slice, so str
/// and bin fields are borrowed, never staged in a decoder scratch buffer.
/// (The read-based `Deserializer::new` copies strings into a non-zeroizing
/// scratch, which is why the scanner exists.)
///
/// The refusal surfaces through [`ClientError::Decode`] (a synthetic
/// `rmp_serde::decode::Error` built via `serde::de::Error::custom`) so the
/// trailing-byte refusal is indistinguishable, at the typed boundary, from
/// any other malformed-payload refusal.
pub(crate) fn decode_strict<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, ClientError> {
    let end = strict_scan(bytes)?;
    strict_decode_full(bytes, end)
}

pub(crate) fn reply_decode_refusal(error: ReplyDecodeError) -> ClientError {
    match error {
        ReplyDecodeError::Raw(error) => refuse_decode(&format!("strict decode refused: {error}")),
        error @ ReplyDecodeError::NotNumeric => refuse_decode(&error.to_string()),
        ReplyDecodeError::NumericDecode(error) => {
            ClientError::Decode(rmp_serde::decode::Error::Syntax(error.to_string()))
        }
    }
}
