//! STRICT-DECODERS (#2203 part a): bounded, iterative MessagePack extent
//! scanner (the base [`scan`] pair is also allocation-free; see the
//! per-variant memory notes below).
//!
//! [`scan`] walks exactly ONE MessagePack value at the start of the input
//! and returns the byte length it occupies, or `None` when the input is
//! malformed, truncated, or violates a bound. It is used ahead of
//! `rmp_serde::from_slice` at the strict peer-decode sites to refuse
//! trailing bytes before any deserialization runs.
//!
//! Properties:
//! - **Non-allocating (base scanner)** — [`scan`]/[`scan_bounded`] are
//!   O(1) memory: a single counter of still-owed values, no stack, no
//!   `Vec`, no `String`.
//! - **Iterative** — neither variant ever recurses: the base pair needs
//!   no stack at all, and the depth-capped variant tracks depth with an
//!   explicit stack, so nesting cannot blow the native call stack. The
//!   base pair imposes NO depth limit: depth limits belong to the typed
//!   decoders that follow (a scanner depth cap would refuse inputs those
//!   decoders accept or refuse with their own typed errors).
//! - **Depth-capped variant** — [`scan_depth`]/
//!   [`scan_depth_bounded`] add an explicit depth counter over an
//!   internal bounded stack (never recursion) and refuse nesting past
//!   [`DEFAULT_MAX_DEPTH`]; auxiliary memory is bounded at
//!   O(`max_depth`) stack entries (one `usize` per open container). Only
//!   the strict REQUEST decoders use them, so every other caller keeps
//!   the depth-free behavior.
//! - **Bounded** — total input size is capped at [`DEFAULT_MAX_INPUT`]
//!   (the current accepted post-auth transport limit
//!   `limits::MAX_FRAME_SIZE_DATA`, spec §8); every iteration consumes at
//!   least one input byte, and a container that owes more values than the
//!   bytes left is refused at once, so work is linear in the input size.
//! - **Complete** — parses every MessagePack marker: fixint/fixstr/
//!   fixarray/fixmap, str8/16/32, bin8/16/32, float32/64, uint 8..64,
//!   int 8..64, array16/32, map16/32, ext8/16/32, fixext1/2/4/8/16,
//!   nil, true, false. The reserved marker `0xc1`, truncated headers,
//!   truncated payload bytes, and lengths overflowing the remaining
//!   input are all rejected.
//!
//! Algorithm: the scanner starts owing exactly one value. Each marker
//! consumes one owed value; a container adds its child count (maps add
//! `2 * pairs`, overflow-checked) to the debt; the extent is complete
//! when the debt reaches zero.

use crate::common::types::limits;

/// Maximum total accepted input size.
///
/// Matches the current accepted post-auth data-frame transport limit
/// (`limits::MAX_FRAME_SIZE_DATA`, spec §8). Inputs larger than this are
/// rejected outright, so a length prefix can never make the scanner walk
/// an unbounded slice.
pub const DEFAULT_MAX_INPUT: usize = limits::MAX_FRAME_SIZE_DATA;

/// Scan exactly one MessagePack value at the start of `buf` using the
/// default input bound ([`DEFAULT_MAX_INPUT`]).
///
/// Returns `Some(len)` where `len` is the byte length of the **first**
/// value, or `None` when the bytes are malformed, truncated, exceed the
/// input bound, or use the reserved marker.
///
/// Trailing bytes are NOT an error here — callers compare `len` with
/// `buf.len()` to enforce whole-input consumption. A `None` result
/// guarantees nothing about the rest of the buffer was interpreted.
pub fn scan(buf: &[u8]) -> Option<usize> {
    scan_bounded(buf, DEFAULT_MAX_INPUT)
}

/// Source-traced ROUND protocol depth limit; NO measured frame cost exists. Default-limited surface: internally tagged `DbRequest` = ONE top map (wire/db_message.rs:59-62); `QueryEntry` flattens `BatchOp` (query_entry.rs:38-42) — ~16 wrapper containers on the deepest default path (request, BatchRequest, queries, QueryEntry/ReadQuery, where Filter, plus envelope layers); each nested batch layer +3 containers (sub_batch_op.rs:10-16, for_each_op.rs:19-38) × `BatchLimits::default().max_nesting_depth` = 4 (batch_limits.rs:106-108) = 3×4 = 12; worst recursive expr/complex-fn/`Cond` path up to 3 containers per counted filter-value recursion (filter_value.rs:35-48, filter_expr.rs:53-57, fn_call.rs:22-32) × `MAX_FILTER_DEPTH` = 64 (filter_enum.rs:8-10) = 3×64 = 192. Approximate default-limited maximum EXCLUDING `BatchRequest.id` ≈ ~16 + 3×4 + 3×64 = ~220 container levels; recursive `id` is a `QueryValue` echoed WITHOUT those defaults (batch_request.rs:53-56, value.rs:29-44) — this protocol cap is what bounds it. 448 leaves ~228 headroom over that surface; round policy cap, NOT a claimed exact maximum of all possible values.
pub const DEFAULT_MAX_DEPTH: usize = 448;

/// Iterative depth gate: `true` as soon as the walk OBSERVES a container
/// nested beyond `max_depth` in a valid prefix, whatever follows (a
/// truncation, malformed bytes or trailing bytes after the over-cap
/// point do not matter: an over-deep value must never reach the
/// recursive alias preflight or the typed decode). Input that never
/// exceeds the cap (including truncated, malformed, oversize or
/// trailing-byte input of depth <= `max_depth`) returns `false` and stays
/// with the later alias preflight / strict decoder and its prior specific
/// typed errors. The walk keeps an explicit stack of at most
/// `max_depth + 1` entries. Used as the pre-recursion gate at every
/// request entrance, BEFORE the alias-cap preflight and the typed decode.
pub fn depth_exceeds(buf: &[u8], max_input: usize, max_depth: usize) -> bool {
    walk_depth(buf, max_input, Some(max_depth)).0
}

/// Iterative utility: the deepest container nesting of the first
/// complete MessagePack value (0 for a pure scalar), or `None` when the
/// input is malformed, truncated, or over `DEFAULT_MAX_INPUT`. Test-side
/// oracle: boundary fixtures assert their EXACT wire depth with this
/// instead of hardcoding wrapper overhead.
pub fn max_container_depth(buf: &[u8]) -> Option<usize> {
    walk_depth(buf, DEFAULT_MAX_INPUT, None).1
}

/// Shared iterative walk behind [`depth_exceeds`] and
/// [`max_container_depth`]. Returns `(depth_exceeded, max_depth_seen)`;
/// `Some(cap)` stops at the first container beyond `cap` (the bytes past
/// it are irrelevant to the gate), `None` walks the whole extent.
fn walk_depth(buf: &[u8], max_input: usize, cap: Option<usize>) -> (bool, Option<usize>) {
    let mut deepest: usize = 0;
    let over = |depth: usize| matches!(cap, Some(cap) if depth > cap);
    if buf.len() > max_input {
        return (false, None);
    }
    // One entry per OPEN container: its number of child values still
    // owed. The single top-level entry starts the stack; stack length is
    // the current container depth.
    let mut open: Vec<usize> = Vec::new();
    open.push(1usize);
    let mut pos: usize = 0;
    while let Some(last) = open.last_mut() {
        if *last == 0 {
            // The innermost container has consumed all its children:
            // it closes, reducing the depth by one.
            open.pop();
            continue;
        }
        // Consume one owed child value.
        *last -= 1;
        let marker = match buf.get(pos) {
            Some(marker) => *marker,
            // Truncated: not a depth decision.
            None => return (false, None),
        };
        pos += 1;
        let extent = match classify(marker, buf, pos) {
            Some(extent) => extent,
            // Malformed / reserved marker: not a depth decision.
            None => return (false, None),
        };
        match extent {
            Extent::Scalar(total) => {
                pos += total;
            }
            Extent::Container { header, count } => {
                pos += header;
                // `open` holds the sentinel for the top-level owed value, so
                // its length already equals the depth of the container
                // being opened (the root container has depth 1).
                let depth = open.len();
                if over(depth) {
                    // A valid prefix proves a container beyond the cap.
                    return (true, None);
                }
                deepest = deepest.max(depth);
                // Debt guard from the base scanner: each owed child
                // needs at least one marker byte.
                if count > buf.len() - pos {
                    return (false, None);
                }
                open.push(count);
            }
        }
    }
    (false, Some(deepest))
}

/// Like [`scan`] but additionally refusing input whose CONTAINER nesting
/// exceeds [`DEFAULT_MAX_DEPTH`]. Kept as the LATER full-extent
/// validation inside the strict request decoders (after the
/// [`depth_exceeds`] gate and alias preflight): at that point only depth
/// ≤ cap is reachable, so a `None` here means malformed, truncated,
/// oversized or trailing input with its prior specific typed error.
pub fn scan_depth(buf: &[u8]) -> Option<usize> {
    scan_depth_bounded(buf, DEFAULT_MAX_INPUT, DEFAULT_MAX_DEPTH)
}

/// Like [`scan_bounded`] but with an explicit container-depth bound on
/// top of the explicit input bound.
///
/// Iterative like the base scanner: depth is tracked with an explicit
/// stack of still-open containers (at most `max_depth` entries), so
/// hostile nesting never touches the native call stack.
pub fn scan_depth_bounded(buf: &[u8], max_input: usize, max_depth: usize) -> Option<usize> {
    if buf.len() > max_input {
        return None;
    }
    // One entry per OPEN container: its number of child values still
    // owed. The single top-level entry starts the stack; stack length is
    // the current container depth.
    let mut open: Vec<usize> = Vec::new();
    open.push(1usize);
    let mut pos: usize = 0;
    while let Some(last) = open.last_mut() {
        if *last == 0 {
            // The innermost container has consumed all its children:
            // it closes, reducing the depth by one.
            open.pop();
            continue;
        }
        // Consume one owed child value.
        *last -= 1;
        let marker = *buf.get(pos)?;
        pos += 1;
        match classify(marker, buf, pos)? {
            Extent::Scalar(total) => {
                pos += total;
            }
            Extent::Container { header, count } => {
                pos += header;
                // `open` holds the sentinel for the top-level owed value, so
                // its length equals the depth of the container being
                // opened (the root container has depth 1): refuse exactly
                // when that depth passes the bound.
                if open.len() > max_depth {
                    return None;
                }
                // Debt guard from the base scanner: each owed child
                // needs at least one marker byte.
                if count > buf.len() - pos {
                    return None;
                }
                open.push(count);
            }
        }
    }
    Some(pos)
}

/// Like [`scan`] but with an explicit input-size bound.
pub fn scan_bounded(buf: &[u8], max_input: usize) -> Option<usize> {
    if buf.len() > max_input {
        return None;
    }
    // Values still owed: the top level owes exactly one.
    let mut owed: usize = 1;
    let mut pos: usize = 0;
    while owed > 0 {
        // Every iteration consumes one owed value; its marker byte must
        // be present.
        let marker = *buf.get(pos)?;
        pos += 1;
        owed -= 1;
        match classify(marker, buf, pos)? {
            Extent::Scalar(total) => {
                // `total` includes every header byte after the marker
                // plus the payload; the marker itself was counted above.
                pos += total;
            }
            Extent::Container { header, count } => {
                // Count-header bytes (array16/32, map16/32) are consumed
                // up front, before any child value is walked.
                pos += header;
                owed = owed.checked_add(count)?;
                // Each owed value needs at least one marker byte: a debt
                // larger than the bytes left is truncated input.
                if owed > buf.len() - pos {
                    return None;
                }
            }
        }
    }
    Some(pos)
}

/// Payload extent implied by a marker. `pos` points just past the marker
/// byte, so every byte count here EXCLUDES the marker itself:
/// - `Scalar(total)` — `total` bytes follow the marker: any count-header
///   bytes (str8/16/32, bin8/16/32, ext8/16/32) PLUS the payload.
/// - `Container { header, count }` — `header` count-header bytes
///   (array16/32, map16/32) followed by `count` child values.
enum Extent {
    Scalar(usize),
    Container { header: usize, count: usize },
}

/// Resolve one marker into its [`Extent`], reading any length header.
/// Returns `None` on the reserved marker, truncated headers, or lengths
/// exceeding the remaining input.
fn classify(marker: u8, buf: &[u8], pos: usize) -> Option<Extent> {
    let rest = buf.len() - pos;
    // fixed-length forms
    let scalar = |total: usize| {
        if total <= rest {
            Some(Extent::Scalar(total))
        } else {
            None
        }
    };
    // Length-prefixed scalar: width-byte header + payload, all counted.
    let len_scalar = |idx: u8| {
        let (n, width) = read_len(1usize << idx, buf, pos)?;
        scalar(width.checked_add(n)?)
    };
    // Fixed-size containers carry no header bytes past the marker.
    let container = |count: usize| Some(Extent::Container { header: 0, count });
    match marker {
        // positive fixint
        0x00..=0x7f => scalar(0),
        // fixmap: n key/value pairs = 2n children
        0x80..=0x8f => container(2usize.checked_mul((marker & 0x0f) as usize)?),
        // fixarray
        0x90..=0x9f => container((marker & 0x0f) as usize),
        // fixstr
        0xa0..=0xbf => scalar((marker & 0x1f) as usize),
        0xc0 | 0xc2 | 0xc3 => scalar(0),          // nil, false, true
        0xc1 => None,                             // reserved — never valid
        0xc4..=0xc6 => len_scalar(marker - 0xc4), // bin 8/16/32
        0xc7..=0xc9 => {
            // ext 8/16/32: length header + type byte + data
            let (n, width) = read_len(1usize << (marker - 0xc7), buf, pos)?;
            scalar(width.checked_add(n)?.checked_add(1)?)
        }
        0xca | 0xcb => scalar(if marker == 0xca { 4 } else { 8 }), // float
        0xcc..=0xcf => scalar(1usize << (marker - 0xcc)),          // uint 8..64
        0xd0..=0xd3 => scalar(1usize << (marker - 0xd0)),          // int 8..64
        0xd4..=0xd8 => {
            // fixext 1/2/4/8/16: type byte + data
            let n = 1usize << (marker - 0xd4);
            scalar(n.checked_add(1)?)
        }
        0xd9..=0xdb => len_scalar(marker - 0xd9), // str 8/16/32
        0xdc | 0xdd => {
            // array 16/32
            let (n, width) = read_len(2usize << (marker - 0xdc), buf, pos)?;
            Some(Extent::Container {
                header: width,
                count: n,
            })
        }
        0xde | 0xdf => {
            // map 16/32: n key/value pairs = 2n children
            let (n, width) = read_len(2usize << (marker - 0xde), buf, pos)?;
            Some(Extent::Container {
                header: width,
                count: 2usize.checked_mul(n)?,
            })
        }
        // negative fixint
        0xe0..=0xff => scalar(0),
    }
}

/// Read an unsigned big-endian length header of `width` bytes (1, 2 or 4)
/// starting at `pos`. Returns the length and the header width in bytes.
/// Rejects truncated headers.
fn read_len(width: usize, buf: &[u8], pos: usize) -> Option<(usize, usize)> {
    if buf.len() - pos < width {
        return None;
    }
    let mut n: usize = 0;
    for b in &buf[pos..pos + width] {
        n = n.checked_mul(256)?.checked_add(*b as usize)?;
    }
    Some((n, width))
}
