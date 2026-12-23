//! Root admission of the numeric wire grammar: the root marker, the optional
//! map-length header and the first-key marker decide whether a body may be
//! decoded at all. No value is read and nothing is allocated; a later key of
//! another type is left to the strict decoder.

/// Why a body was refused at its root by [`check_numeric_root`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootRefusal {
    /// The body is completely empty.
    EmptyBody,
    /// The root marker announces a map16/map32 header that is not fully present.
    TruncatedHeader,
    /// The root marker is neither a map nor an unsigned integer.
    NotMapOrUnsigned,
    /// The root map announces zero entries, so there is no first key.
    EmptyMap,
    /// The first key is neither an unsigned integer nor a string.
    UnclassifiableFirstKey,
    /// The root map is keyed by text.
    TextKeys,
}

impl core::fmt::Display for RootRefusal {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let msg = match self {
            RootRefusal::EmptyBody => "empty body",
            RootRefusal::TruncatedHeader => "truncated map length header",
            RootRefusal::NotMapOrUnsigned => "root is neither a map nor an unsigned integer",
            RootRefusal::EmptyMap => "root map has no entries",
            RootRefusal::UnclassifiableFirstKey => "first key type cannot be classified",
            RootRefusal::TextKeys => "root map is keyed by text",
        };
        f.write_str(msg)
    }
}

impl std::error::Error for RootRefusal {}

/// Admit `body` when its root is a bare unsigned integer (positive fixint or
/// uint8/16/32/64) or a non-empty map whose first key is one.
///
/// For map16/map32 the length header must be fully present and a first-key
/// marker must exist; otherwise [`RootRefusal::TruncatedHeader`].
pub fn check_numeric_root(body: &[u8]) -> Result<(), RootRefusal> {
    let first = *body.first().ok_or(RootRefusal::EmptyBody)?;

    match first {
        // Positive fixint or uint8/16/32/64: bare unsigned-integer body.
        0x00..=0x7f | 0xcc..=0xcf => Ok(()),
        // fixmap: entry count encoded in the low five bits.
        0x80..=0x8f => {
            if first & 0x0f == 0 {
                return Err(RootRefusal::EmptyMap);
            }
            check_first_key(body.get(1).copied())
        }
        // map16: two length bytes.
        0xde => {
            let len = body.get(1..3).ok_or(RootRefusal::TruncatedHeader)?;
            let entries = usize::from(u16::from_be_bytes([len[0], len[1]]));
            if entries == 0 {
                return Err(RootRefusal::EmptyMap);
            }
            check_first_key(body.get(3).copied())
        }
        // map32: four length bytes.
        0xdf => {
            let len = body.get(1..5).ok_or(RootRefusal::TruncatedHeader)?;
            let entries = usize::try_from(u32::from_be_bytes([len[0], len[1], len[2], len[3]]))
                .unwrap_or(usize::MAX);
            if entries == 0 {
                return Err(RootRefusal::EmptyMap);
            }
            check_first_key(body.get(5).copied())
        }
        _ => Err(RootRefusal::NotMapOrUnsigned),
    }
}

/// Check the first key of a map from its single marker byte, which must exist.
fn check_first_key(key: Option<u8>) -> Result<(), RootRefusal> {
    match key.ok_or(RootRefusal::TruncatedHeader)? {
        // positive fixint or uint8/16/32/64.
        0x00..=0x7f | 0xcc..=0xcf => Ok(()),
        // fixstr or str8/str16/str32.
        0xa0..=0xbf | 0xd9..=0xdb => Err(RootRefusal::TextKeys),
        _ => Err(RootRefusal::UnclassifiableFirstKey),
    }
}
