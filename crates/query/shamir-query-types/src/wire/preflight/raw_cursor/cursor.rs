//! Bounds-checked raw MessagePack cursor: marker classification, iterative
//! skipping with the shared physical depth ledger, unsigned id reads and
//! the structural [`walk_raw_body`] entry point. Payload bytes of
//! strings/bins/ext values are skipped by declared length, never decoded
//! or allocated; a declared length running past the frame is a typed
//! [`RawCursorError::Truncated`] *before* any slicing.
use core::fmt;
use std::error::Error;

/// Physical MessagePack container depth bound for raw wire walking: the root
/// container counts as level 1; the level-`MAX_RAW_WIRE_DEPTH+1` container is
/// rejected with [`RawCursorError::DepthExceeded`]. Deliberately **NOT** the
/// logical [`crate::read::filter::MAX_FILTER_DEPTH`] = 64, which bounds filter-tree nesting.
pub const MAX_RAW_WIRE_DEPTH: usize = 256;

/// Most values (scalars, keys and containers) one request body may hold. A
/// one-byte value costs dozens of bytes once decoded, so the frame size alone
/// does not bound memory. A full 16 MiB frame of embeddings holds under 2
/// million floats, so honest bulk inserts stay below this.
pub const MAX_REQUEST_VALUES: usize = 1 << 21;

/// Why a raw MessagePack body could not be structurally walked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawCursorError {
    /// A marker, length header, or declared string/bin/ext payload extends
    /// past the end of the frame.
    Truncated,
    /// A marker byte that is not a valid MessagePack type, or trailing bytes
    /// after the root value.
    Malformed,
    /// Container nesting exceeded [`MAX_RAW_WIRE_DEPTH`].
    DepthExceeded,
}

impl fmt::Display for RawCursorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RawCursorError::Truncated => f.write_str("truncated messagepack frame"),
            RawCursorError::Malformed => {
                f.write_str("malformed messagepack marker or trailing bytes")
            }
            RawCursorError::DepthExceeded => write!(
                f,
                "messagepack nesting exceeds the depth bound ({MAX_RAW_WIRE_DEPTH})"
            ),
        }
    }
}

impl Error for RawCursorError {}

/// Bounds-checked cursor over a MessagePack byte frame.
///
/// Every read performs checked offset/length arithmetic; no read can slice
/// past `data.len()`.
pub(in crate::wire::preflight) struct RawCursor<'a> {
    data: &'a [u8],
    /// Current byte offset within the frame (read by sibling walkers to
    /// enforce exact consumption of a subframe).
    pub(super) pos: usize,
}

/// Classification of one MessagePack value from its marker (and header).
///
/// Scalars are fully consumed by the reader (payload included). Containers
/// carry their child slot counts; the caller walks the children.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::wire::preflight) enum Frame {
    /// A fully consumed scalar value (including str/bin/ext payloads).
    Scalar,
    /// An array with `count` child values.
    Array(usize),
    /// A map with `count` key/value pairs, i.e. `2 * count` child slots.
    Map(usize),
}

impl<'a> RawCursor<'a> {
    pub(in crate::wire::preflight) fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    /// Current byte offset within the frame.
    #[cfg(test)]
    pub(in crate::wire::preflight) fn position(&self) -> usize {
        self.pos
    }

    /// Peek the next marker byte without consuming it.
    pub(in crate::wire::preflight) fn peek_marker(&self) -> Result<u8, RawCursorError> {
        self.data
            .get(self.pos)
            .copied()
            .ok_or(RawCursorError::Truncated)
    }

    /// Checked take of `n` bytes at the cursor, advancing it: the only
    /// slicing site in the module, bounds-checked before any slice so an
    /// over-long declared length yields [`RawCursorError::Truncated`].
    pub(in crate::wire::preflight) fn take(
        &mut self,
        n: usize,
    ) -> Result<&'a [u8], RawCursorError> {
        let end = self.pos.checked_add(n).ok_or(RawCursorError::Truncated)?;
        let bytes = self
            .data
            .get(self.pos..end)
            .ok_or(RawCursorError::Truncated)?;
        self.pos = end;
        Ok(bytes)
    }

    /// Read a big-endian unsigned integer of `width` bytes as `u64`.
    fn take_uint(&mut self, width: usize) -> Result<u64, RawCursorError> {
        let bytes = self.take(width)?;
        let mut buf = [0u8; 8];
        buf[8 - width..].copy_from_slice(bytes);
        Ok(u64::from_be_bytes(buf))
    }
}

/// Is this marker a MessagePack map header (fixmap / map16 / map32)?
pub(super) fn is_map_marker(marker: u8) -> bool {
    matches!(marker, 0x80..=0x8f | 0xde | 0xdf)
}

/// Read one MessagePack header at the cursor and classify it as a [`Frame`].
/// Scalars (including str/bin/ext payloads) are consumed entirely; container
/// headers carry their declared child count, with child availability checked
/// incrementally at each visited slot (see the numeric walker's note on
/// conservative minimum-bytes estimates preempting caller decisions).
pub(in crate::wire::preflight) fn read_frame(
    cursor: &mut RawCursor<'_>,
) -> Result<Frame, RawCursorError> {
    let marker = cursor.peek_marker()?;
    cursor.take(1)?;

    match marker {
        // positive/negative fixint; nil, false, true (0xc1 unused)
        0x00..=0x7f | 0xe0..=0xff | 0xc0 | 0xc2..=0xc3 => Ok(Frame::Scalar),
        // float 32 / float 64
        0xca | 0xcb => {
            cursor.take(if marker == 0xca { 4 } else { 8 })?;
            Ok(Frame::Scalar)
        }
        // uint 8/16/32/64 and int 8/16/32/64: payload width = 1 << (m & 3)
        0xcc..=0xd3 => {
            cursor.take(1 << (marker & 3))?;
            Ok(Frame::Scalar)
        }
        // fixstr: length in low five bits
        0xa0..=0xbf => {
            cursor.take(usize::from(marker & 0x1f))?;
            Ok(Frame::Scalar)
        }
        // str 8/16/32 and bin 8/16/32: length header of width 1/2/4 bytes
        0xd9 | 0xda | 0xdb | 0xc4 | 0xc5 | 0xc6 => {
            let len = take_len_width(
                cursor,
                if marker == 0xd9 || marker == 0xc4 {
                    1
                } else if marker == 0xda || marker == 0xc5 {
                    2
                } else {
                    4
                },
            )?;
            cursor.take(len)?;
            Ok(Frame::Scalar)
        }
        // ext 8/16/32 and fixext 1/2/4/8/16: the declared length N counts
        // DATA bytes only; the ext-type byte is a separate byte that follows
        // (for ext8/16/32 it sits between the length header and the payload),
        // so ext8/16/32 consume N + 1 bytes past the length header. The type
        // byte and payload are never interpreted.
        0xc7 | 0xc8 | 0xc9 | 0xd4..=0xd8 => {
            let len = if marker >= 0xd4 {
                // fixext d4..d8: fixed payload lengths 1/2/4/8/16.
                usize::from(1u8 << (marker - 0xd4))
            } else {
                take_len_width(
                    cursor,
                    if marker == 0xc7 {
                        1
                    } else if marker == 0xc8 {
                        2
                    } else {
                        4
                    },
                )?
            };
            cursor.take(len.checked_add(1).ok_or(RawCursorError::Truncated)?)?;
            Ok(Frame::Scalar)
        }
        // fixarray: count in low four bits
        0x90..=0x9f => Ok(Frame::Array(usize::from(marker & 0x0f))),
        // array 16 / 32
        0xdc => Ok(Frame::Array(usize::from(u16::from_be_bytes(
            cursor.take(2)?.try_into().expect("2-byte take"),
        )))),
        0xdd => Ok(Frame::Array(declared_len32(cursor)?)),
        // fixmap: entry count in low four bits
        0x80..=0x8f => Ok(Frame::Map(usize::from(marker & 0x0f))),
        // map 16 / 32
        0xde => Ok(Frame::Map(usize::from(u16::from_be_bytes(
            cursor.take(2)?.try_into().expect("2-byte take"),
        )))),
        0xdf => Ok(Frame::Map(declared_len32(cursor)?)),
        // 0xc1 is "never used" in MessagePack; everything else is unknown here.
        _ => Err(RawCursorError::Malformed),
    }
}

/// Read a length header of `width` bytes (1/2/4) as `usize`.
fn take_len_width(cursor: &mut RawCursor<'_>, width: usize) -> Result<usize, RawCursorError> {
    Ok(match width {
        1 => usize::from(cursor.take(1)?[0]),
        2 => usize::from(u16::from_be_bytes(
            cursor.take(2)?.try_into().expect("2-byte take"),
        )),
        _ => declared_len32(cursor)?,
    })
}

/// Read a 32-bit declared length as `usize` (saturating on narrow `usize`;
/// saturation fails as [`RawCursorError::Truncated`] on the first missing child).
fn declared_len32(cursor: &mut RawCursor<'_>) -> Result<usize, RawCursorError> {
    let raw = u32::from_be_bytes(cursor.take(4)?.try_into().expect("4-byte take"));
    Ok(usize::try_from(raw).unwrap_or(usize::MAX))
}

/// Enter one more container level, enforcing [`MAX_RAW_WIRE_DEPTH`].
pub(super) fn enter_level(parent_depth: usize) -> Result<usize, RawCursorError> {
    let level = parent_depth
        .checked_add(1)
        .ok_or(RawCursorError::DepthExceeded)?;
    if level > MAX_RAW_WIRE_DEPTH {
        return Err(RawCursorError::DepthExceeded);
    }
    Ok(level)
}

/// Skip one complete arbitrary MessagePack value iteratively (no recursion)
/// as the root of its own subtree at depth level 1 — e.g. to step over a
/// parameter value without decoding it.
pub(in crate::wire::preflight) fn skip_value(
    cursor: &mut RawCursor<'_>,
) -> Result<(), RawCursorError> {
    skip_value_at_depth(cursor, 0)
}

/// Skip one complete arbitrary MessagePack value iteratively (no recursion)
/// against a caller-supplied base depth: `parent_depth` is the level of the
/// owning schema container, the first inner container occupies
/// `parent_depth + 1`, and containers past [`MAX_RAW_WIRE_DEPTH`] yield
/// [`RawCursorError::DepthExceeded`]. Scalars never add depth, so skips
/// share one physical depth ledger with the schema walk.
pub(in crate::wire::preflight) fn skip_value_at_depth(
    cursor: &mut RawCursor<'_>,
    parent_depth: usize,
) -> Result<(), RawCursorError> {
    let mut unlimited = usize::MAX;
    skip_value_counted(cursor, parent_depth, &mut unlimited).map(|_| ())
}

/// [`skip_value_at_depth`] that reads at most `remaining` values; `false`
/// when the value holds more.
fn skip_value_counted(
    cursor: &mut RawCursor<'_>,
    parent_depth: usize,
    remaining: &mut usize,
) -> Result<bool, RawCursorError> {
    if *remaining == 0 {
        return Ok(false);
    }
    *remaining -= 1;
    let frame = read_frame(cursor)?;
    let mut stack: Vec<(bool, usize)> = Vec::new();
    push_frame(&mut stack, frame, parent_depth)?;
    loop {
        let next = match stack.last_mut() {
            // Everything under the root value has been visited.
            None => return Ok(true),
            Some(top) if top.1 == 0 => {
                stack.pop();
                continue;
            }
            Some(top) => {
                if *remaining == 0 {
                    return Ok(false);
                }
                *remaining -= 1;
                top.1 -= 1;
                read_frame(cursor)?
            }
        };
        push_frame(&mut stack, next, parent_depth)?;
    }
}

/// Push a frame onto the traversal stack, enforcing [`MAX_RAW_WIRE_DEPTH`]
/// against the shared depth ledger (`parent_depth + stack.len() + 1`);
/// scalars take no level and are never checked.
fn push_frame(
    stack: &mut Vec<(bool, usize)>,
    frame: Frame,
    parent_depth: usize,
) -> Result<(), RawCursorError> {
    let (is_map, slots) = match frame {
        Frame::Scalar => return Ok(()),
        Frame::Array(n) => (false, n),
        // Checked arithmetic: a map count that would overflow the slot count
        // cannot fit in the frame and is rejected as truncated.
        Frame::Map(n) => (true, n.checked_mul(2).ok_or(RawCursorError::Truncated)?),
    };
    let level = parent_depth
        .checked_add(stack.len())
        .and_then(|depth| depth.checked_add(1))
        .ok_or(RawCursorError::DepthExceeded)?;
    if level > MAX_RAW_WIRE_DEPTH {
        return Err(RawCursorError::DepthExceeded);
    }
    stack.push((is_map, slots));
    Ok(())
}

/// Read an unsigned integer identifier at the cursor.
///
/// Accepts only positive fixint (`0x00..=0x7f`) and uint8/16/32/64
/// (`0xcc..=0xcf`); any other marker — including negative fixint and the int
/// family — is [`RawCursorError::Malformed`], as is a truncated width payload.
pub(in crate::wire::preflight) fn read_unsigned_id(
    cursor: &mut RawCursor<'_>,
) -> Result<u64, RawCursorError> {
    let marker = cursor.peek_marker()?;
    match marker {
        0x00..=0x7f => {
            cursor.take(1)?;
            Ok(u64::from(marker))
        }
        0xcc => {
            cursor.take(1)?;
            cursor.take_uint(1)
        }
        0xcd => {
            cursor.take(1)?;
            cursor.take_uint(2)
        }
        0xce => {
            cursor.take(1)?;
            cursor.take_uint(4)
        }
        0xcf => {
            cursor.take(1)?;
            cursor.take_uint(8)
        }
        _ => Err(RawCursorError::Malformed),
    }
}

/// Structurally walk one complete raw MessagePack body without decoding or
/// allocating any payload:
///
/// - The root container counts as depth level 1; the 257th nested container
///   is rejected with [`RawCursorError::DepthExceeded`]. Scalars never add
///   depth.
/// - Traversal is bounded by the body length (the cursor can never read past
///   it) and the stack is bounded by [`MAX_RAW_WIRE_DEPTH`] entries; there is
///   no attacker-controlled recursion or allocation.
/// - Trailing bytes after the root value, and any malformed marker (including
///   `0xc1`), are rejected with [`RawCursorError::Malformed`].
/// - Payload bytes of strings, bins, and ext values are skipped by declared
///   length without allocation or interpretation.
pub fn walk_raw_body(body: &[u8]) -> Result<(), RawCursorError> {
    let mut cursor = RawCursor::new(body);
    skip_value(&mut cursor)?;
    if cursor.pos != body.len() {
        return Err(RawCursorError::Malformed);
    }
    Ok(())
}

/// [`walk_raw_body`] for a request: `Ok(false)` when the body holds more than
/// [`MAX_REQUEST_VALUES`] values (the walk stops there).
pub fn walk_raw_request_body(body: &[u8]) -> Result<bool, RawCursorError> {
    let mut cursor = RawCursor::new(body);
    let mut remaining = MAX_REQUEST_VALUES;
    if !skip_value_counted(&mut cursor, 0, &mut remaining)? {
        return Ok(false);
    }
    if cursor.pos != body.len() {
        return Err(RawCursorError::Malformed);
    }
    Ok(true)
}
