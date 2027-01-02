//! Storage-value and INSERT-template walkers: canonical `K(F)` map keys
//! with per-map duplicate rejection, and the single template extension —
//! EXT+1 executable operands (`field-id-wire.md` §9) at any value position.
use super::cursor::{
    enter_level, is_map_marker, read_frame, read_unsigned_id, Frame, RawCursor, RawCursorError,
    MAX_RAW_WIRE_DEPTH,
};
use super::filter_value::walk_filter_value_payload;
use shamir_collections::{TFxSet, THasher};
#[cfg(test)]
use std::cell::Cell;

/// Read a storage value frame, rejecting MessagePack extension markers.
fn read_storage_frame(cursor: &mut RawCursor<'_>) -> Result<Frame, RawCursorError> {
    if matches!(cursor.peek_marker()?, 0xc7..=0xc9 | 0xd4..=0xd8) {
        return Err(RawCursorError::Malformed);
    }
    read_frame(cursor)
}

/// Walk one storage MessagePack value, requiring every map key at every
/// nesting level to be a canonical BIN-encoded little-endian field id and
/// rejecting duplicate decoded field ids within the same map; scalars and
/// arrays are permitted at the root, trailing bytes and over-deep nesting
/// are rejected.
pub(crate) fn walk_storage_value(body: &[u8]) -> Result<(), RawCursorError> {
    let mut cursor = RawCursor::new(body);
    let first = read_storage_frame(&mut cursor)?;
    let mut stack: Vec<StorageFrame> = Vec::new();
    push_storage_frame(&mut stack, first)?;
    loop {
        let Some(frame) = stack.last_mut() else {
            return if cursor.pos == body.len() {
                Ok(())
            } else {
                Err(RawCursorError::Malformed)
            };
        };
        if frame.remaining == 0 {
            stack.pop();
            continue;
        }
        if let (Some(seen), true) = (frame.seen.as_mut(), frame.remaining % 2 == 0) {
            let field_id = read_storage_key(&mut cursor)?;
            if !seen.insert(field_id) {
                return Err(RawCursorError::Malformed);
            }
            frame.remaining -= 1;
            continue;
        }
        frame.remaining -= 1;
        let next = read_storage_frame(&mut cursor)?;
        push_storage_frame(&mut stack, next)?;
    }
}

/// Maps up to this many fields check a repeated id with a linear scan;
/// larger maps switch to a hash set so the check stays linear.
const SMALL_SEEN_LIMIT: usize = 32;

/// Decoded field ids of one open storage map, rejecting a repeated id.
enum SeenFields {
    Small(Vec<u64>),
    Large(TFxSet<u64>),
}

impl SeenFields {
    /// Record `id`; `false` when it was already seen in this map.
    fn insert(&mut self, id: u64) -> bool {
        match self {
            SeenFields::Small(ids) => {
                count_linear_scan(ids.len());
                if ids.contains(&id) {
                    return false;
                }
                if ids.len() >= SMALL_SEEN_LIMIT {
                    let mut set =
                        TFxSet::with_capacity_and_hasher(ids.len() + 1, THasher::default());
                    set.extend(ids.iter().copied());
                    set.insert(id);
                    *self = SeenFields::Large(set);
                } else {
                    ids.push(id);
                }
                true
            }
            SeenFields::Large(set) => set.insert(id),
        }
    }
}

/// Count the comparisons of one small-path linear scan.
#[cfg(test)]
fn count_linear_scan(len: usize) {
    SEEN_LINEAR_SCANS.with(|cell| cell.set(cell.get() + len as u64));
}

/// No counter outside tests.
#[cfg(not(test))]
fn count_linear_scan(_len: usize) {}

#[cfg(test)]
thread_local! {
    /// Linear comparisons the small-path duplicate scan made on this thread.
    static SEEN_LINEAR_SCANS: Cell<u64> = const { Cell::new(0) };
}

/// Reset the small-path scan counter for the calling thread.
#[cfg(test)]
pub(in crate::wire::preflight) fn reset_seen_linear_scans() {
    SEEN_LINEAR_SCANS.with(|cell| cell.set(0));
}

/// Linear comparisons the small-path duplicate scan made on this thread.
#[cfg(test)]
pub(in crate::wire::preflight) fn seen_linear_scans() -> u64 {
    SEEN_LINEAR_SCANS.with(Cell::get)
}

/// One open storage container: the remaining child slots plus, for maps, the
/// decoded field ids seen so far (the per-map duplicate rejection set).
struct StorageFrame {
    remaining: usize,
    seen: Option<SeenFields>,
}

/// Push a storage container onto the walk stack with the same depth ledger
/// as the raw skip walk at base depth 0 (the root value is level 1).
fn push_storage_frame(stack: &mut Vec<StorageFrame>, frame: Frame) -> Result<(), RawCursorError> {
    let (seen, slots) = match frame {
        Frame::Scalar => return Ok(()),
        Frame::Array(count) => (None, count),
        // Checked arithmetic: a map count that would overflow the slot count
        // cannot fit in the frame and is rejected as truncated.
        Frame::Map(count) => (
            Some(SeenFields::Small(Vec::new())),
            count.checked_mul(2).ok_or(RawCursorError::Truncated)?,
        ),
    };
    if stack.len() + 1 > MAX_RAW_WIRE_DEPTH {
        return Err(RawCursorError::DepthExceeded);
    }
    stack.push(StorageFrame {
        remaining: slots,
        seen,
    });
    Ok(())
}

/// Consume a canonical BIN storage field key: 1/2/4/8 little-endian bytes,
/// nonzero and encoded at its shortest supported width. Returns the decoded
/// field id.
fn read_storage_key(cursor: &mut RawCursor<'_>) -> Result<u64, RawCursorError> {
    let marker = cursor.peek_marker()?;
    cursor.take(1)?;
    let len = match marker {
        0xc4 => usize::from(cursor.take(1)?[0]),
        0xc5 => usize::from(u16::from_be_bytes(
            cursor.take(2)?.try_into().expect("2-byte take"),
        )),
        0xc6 => declared_len32(cursor)?,
        _ => return Err(RawCursorError::Malformed),
    };
    if !matches!(len, 1 | 2 | 4 | 8) {
        return Err(RawCursorError::Malformed);
    }
    let bytes = cursor.take(len)?;
    let mut field_id = 0u64;
    for (shift, byte) in bytes.iter().enumerate() {
        field_id |= u64::from(*byte) << (shift * 8);
    }
    let canonical = match len {
        1 => field_id != 0,
        2 => field_id > u8::MAX.into(),
        4 => field_id > u16::MAX.into(),
        8 => field_id > u32::MAX.into(),
        _ => false,
    };
    if canonical {
        Ok(field_id)
    } else {
        Err(RawCursorError::Malformed)
    }
}

/// Read a 32-bit declared length as `usize` (saturating on narrow `usize`).
fn declared_len32(cursor: &mut RawCursor<'_>) -> Result<usize, RawCursorError> {
    let raw = u32::from_be_bytes(cursor.take(4)?.try_into().expect("4-byte take"));
    Ok(usize::try_from(raw).unwrap_or(usize::MAX))
}

/// Walk one EXT+1 executable operand at the cursor: the header may be ext
/// 8/16/32 or any fixext width (d4–d8, payload lengths 1/2/4/8/16 — the
/// encoder's MessagePack EXT serializer picks the smallest header that
/// fits), the ext-type byte must be exactly `+1`, and the payload must be
/// exactly one numeric executable `FilterValue` (top-level tag 8..=12 or
/// 16; `$ref` tag 7 is legal only in an admitted nested context), parsed via a
/// subcursor that must consume the payload exactly; container levels ledger
/// from the shared `parent_depth`.
fn walk_ext_operand(cursor: &mut RawCursor<'_>, parent_depth: usize) -> Result<(), RawCursorError> {
    let marker = cursor.peek_marker()?;
    cursor.take(1)?;
    let len = match marker {
        0xc7 => usize::from(cursor.take(1)?[0]),
        0xc8 => usize::from(u16::from_be_bytes(
            cursor.take(2)?.try_into().expect("2-byte take"),
        )),
        0xc9 => declared_len32(cursor)?,
        // fixext d4..d8: payload lengths 1/2/4/8/16 (type byte follows).
        0xd4..=0xd8 => usize::from(1u8 << (marker - 0xd4)),
        _ => return Err(RawCursorError::Malformed),
    };
    let type_byte = cursor.take(1)?[0];
    if type_byte != 1 {
        return Err(RawCursorError::Malformed);
    }
    let payload = cursor.take(len)?;
    let mut sub = RawCursor::new(payload);
    walk_executable_filter_value(&mut sub, parent_depth, 1)?;
    if sub.pos != len {
        // Trailing bytes inside the declared operand payload.
        return Err(RawCursorError::Malformed);
    }
    Ok(())
}

/// Walk one top-level numeric executable `FilterValue`: a one-entry map
/// envelope whose tag is one of the executable operand tags 8..=12
/// (`$query`/`$fn`/`$expr`/`$cond`/`$param`) or the event tag 16; the
/// literal `$ref` tag 7 is
/// NOT admitted at the top level of an EXT+1 operand. `parent_depth` is the
/// owning parent level; the envelope map occupies `parent_depth + 1`;
/// `fdepth` is the logical depth of this operand value node (root 1).
fn walk_executable_filter_value(
    cursor: &mut RawCursor<'_>,
    parent_depth: usize,
    fdepth: usize,
) -> Result<(), RawCursorError> {
    if !is_map_marker(cursor.peek_marker()?) {
        return Err(RawCursorError::Malformed);
    }
    let level = enter_level(parent_depth)?;
    match read_frame(cursor)? {
        Frame::Map(1) => {}
        _ => return Err(RawCursorError::Malformed),
    }
    let tag = read_unsigned_id(cursor)?;
    if !matches!(tag, 8..=12 | 16) {
        return Err(RawCursorError::Malformed);
    }
    walk_filter_value_payload(cursor, level, tag, fdepth)
}

/// Read one storage/template value frame at a VALUE position of the template
/// walk: non-ext markers classify as usual, and any ext marker (ext 8/16/32
/// or fixext d4–d8) is accepted ONLY as a legal EXT+1 executable operand
/// ([`walk_ext_operand`], which consumes the whole ext value). `parent_depth`
/// is the level of the owner of the value being read, so nested EXT payload
/// containers ledger from that shared base instead of restarting at 0.
fn read_template_storage_frame(
    cursor: &mut RawCursor<'_>,
    parent_depth: usize,
) -> Result<Frame, RawCursorError> {
    match cursor.peek_marker()? {
        0xc7..=0xc9 | 0xd4..=0xd8 => {
            walk_ext_operand(cursor, parent_depth)?;
            Ok(Frame::Scalar)
        }
        _ => read_frame(cursor),
    }
}

/// Walk one template storage value: strict [`walk_storage_value`] semantics
/// with exactly ONE extension — any ext value (ext8/16/32 or fixext d4–d8)
/// at any value position is admitted when and only when it is a legal EXT+1
/// executable operand per `field-id-wire.md` §9. No generic EXT form:
/// other ext-type bytes, malformed operand envelopes, unknown operand tags,
/// trailing operand bytes and illegal nested shapes are all
/// [`RawCursorError::Malformed`].
pub(crate) fn walk_template_storage_value(body: &[u8]) -> Result<(), RawCursorError> {
    let mut cursor = RawCursor::new(body);
    let first = read_template_storage_frame(&mut cursor, 0)?;
    let mut stack: Vec<StorageFrame> = Vec::new();
    push_storage_frame(&mut stack, first)?;
    loop {
        let Some(frame) = stack.last_mut() else {
            return if cursor.pos == body.len() {
                Ok(())
            } else {
                Err(RawCursorError::Malformed)
            };
        };
        if frame.remaining == 0 {
            stack.pop();
            continue;
        }
        if let (Some(seen), true) = (frame.seen.as_mut(), frame.remaining % 2 == 0) {
            let field_id = read_storage_key(&mut cursor)?;
            if !seen.insert(field_id) {
                return Err(RawCursorError::Malformed);
            }
            frame.remaining -= 1;
            continue;
        }
        frame.remaining -= 1;
        let next = read_template_storage_frame(&mut cursor, stack.len())?;
        push_storage_frame(&mut stack, next)?;
    }
}
