//! The cursor of a numeric page, read without the page: its rows can be many
//! megabytes.

/// The number of `DbResponse::CursorPage`; its member 0 is the id.
const CURSOR_PAGE: u64 = 22;

/// The id in `{22: {0: cursor_id, ...}}`, the start of every page `encode_reply`
/// writes; `None` for any other reply.
pub(in crate::engine::server::jack) fn cursor_of_page(numeric: &[u8]) -> Option<u64> {
    let rest = small_map(numeric)?;
    let (variant, rest) = unsigned(rest)?;
    let (member, rest) = unsigned(small_map(rest)?)?;
    let (id, _) = unsigned(rest)?;
    (variant == CURSOR_PAGE && member == 0).then_some(id)
}

/// What follows the head of a map of at most 15 members that is not empty.
fn small_map(bytes: &[u8]) -> Option<&[u8]> {
    let (head, rest) = bytes.split_first()?;
    matches!(head, 0x81..=0x8f).then_some(rest)
}

/// A MessagePack integer that is not negative, and what follows it.
fn unsigned(bytes: &[u8]) -> Option<(u64, &[u8])> {
    let (head, rest) = bytes.split_first()?;
    let width = match head {
        0x00..=0x7f => return Some((u64::from(*head), rest)),
        0xcc => 1,
        0xcd => 2,
        0xce => 4,
        0xcf => 8,
        _ => return None,
    };
    let (value, rest) = rest.split_at_checked(width)?;
    let value = value
        .iter()
        .fold(0, |value, byte| value << 8 | u64::from(*byte));
    Some((value, rest))
}
