use std::cell::Cell;
use std::fmt;
use std::io::{self, Cursor, Write};

use serde::{de, de::DeserializeOwned, Serialize};

use super::external_enum::{
    EXTERNAL_ENUM_INVALID_IDENTIFIER, EXTERNAL_ENUM_INVALID_SHAPE, EXTERNAL_ENUM_MULTIPLE_ENTRIES,
};
use super::{indexed_keys::IndexedKeys, strict_ids::StrictIdsError};

fn encode_indexed<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>, rmp_serde::encode::Error> {
    let mut serializer = rmp_serde::Serializer::new(Vec::new());
    value.serialize(IndexedKeys(&mut serializer))?;
    Ok(serializer.into_inner())
}

pub fn wire_encode<T: Serialize + ?Sized>(value: &T) -> Result<Vec<u8>, rmp_serde::encode::Error> {
    encode_indexed(value)
}

/// Counts the bytes it is given.
struct ByteCount(usize);

impl Write for ByteCount {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 += bytes.len();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The length of what [`wire_encode`] makes of `value`, without the bytes.
pub fn wire_encoded_len<T: Serialize + ?Sized>(
    value: &T,
) -> Result<usize, rmp_serde::encode::Error> {
    let mut serializer = rmp_serde::Serializer::new(ByteCount(0));
    value.serialize(IndexedKeys(&mut serializer))?;
    Ok(serializer.into_inner().0)
}

fn decode_strict<T: DeserializeOwned>(
    bytes: &[u8],
) -> Result<T, StrictIdsError<rmp_serde::decode::Error>> {
    reset_decode_context();
    // Deterministic depth classification: rmp-serde 1.3.1 starts every decode
    // with a 1024-slot nesting budget and refuses with `DepthLimitExceeded`
    // when it is exhausted, but a typed decode can refuse EARLIER for an
    // unrelated structural cause, so the depth refusal would be ordered
    // nondeterministically against hostile bytes. Mirror the exact budget
    // (root container included; ext values charge a slot too) before any
    // recursion; malformed or truncated bytes keep the typed decoder's own
    // cause.
    if depth_exceeds_msgpack_budget(bytes) {
        return Err(StrictIdsError::Decode(
            rmp_serde::decode::Error::DepthLimitExceeded,
        ));
    }
    let mut deserializer = rmp_serde::Deserializer::new(Cursor::new(bytes));
    let value = T::deserialize(super::strict_ids::StrictIds::new(&mut deserializer))
        .map_err(StrictIdsError::Decode)
        .map_err(map_decode_error)?;
    if deserializer.position() != bytes.len() as u64 {
        return Err(StrictIdsError::Decode(rmp_serde::decode::Error::Syntax(
            "trailing bytes after MessagePack value".to_owned(),
        )));
    }
    Ok(value)
}

pub fn wire_decode<T: DeserializeOwned>(
    bytes: &[u8],
) -> Result<T, StrictIdsError<rmp_serde::decode::Error>> {
    decode_strict(bytes)
}

/// rmp-serde 1.3.1's nesting budget: `depth_count!` decrements the remaining
/// budget before entering each nested map/array (and ext newtype), refuses the
/// moment it reaches zero and RESTORES it when the container ends, so the
/// 1024th simultaneously open container is the first refusal (sibling
/// containers never accumulate).
const RMP_SERDE_DEPTH_BUDGET: usize = 1024;

/// Iterative, non-recursive scan of the FIRST MessagePack value in `bytes`:
/// `true` only when a valid prefix opens its 1024th nested container (the
/// exact rmp-serde `DepthLimitExceeded` boundary). Malformed, truncated, or
/// trailing bytes return `false` — the typed decode then produces its own
/// specific cause. One stack entry per open container; scalar payloads
/// (str/bin/ext data) are skipped by declared length, never interpreted.
fn depth_exceeds_msgpack_budget(bytes: &[u8]) -> bool {
    scan_budget(bytes, RMP_SERDE_DEPTH_BUDGET).unwrap_or(false)
}

/// Whether the first value in `bytes` opens more than `limit` containers in
/// each other, with the rules of [`depth_exceeds_msgpack_budget`].
pub(crate) fn nests_deeper_than(bytes: &[u8], limit: usize) -> bool {
    scan_budget(bytes, limit + 1).unwrap_or(false)
}

/// `Some(true)` — the boundary `budget` was crossed; `Some(false)` — the value
/// finished within budget; `None` — malformed/truncated (no depth verdict).
fn scan_budget(bytes: &[u8], budget: usize) -> Option<bool> {
    let mut open: Vec<usize> = Vec::new();
    open.push(1usize);
    let mut pos = 0usize;
    while let Some(top) = open.last_mut() {
        if *top == 0 {
            open.pop();
            continue;
        }
        *top -= 1;
        let marker = *bytes.get(pos)?;
        pos += 1;
        let is_ext = matches!(marker, 0xc7..=0xc9 | 0xd4..=0xd8);
        let count = match marker {
            // fixint, negative fixint, nil, false, true: no payload
            0x00..=0x7f | 0xe0..=0xff | 0xc0 | 0xc2..=0xc3 => None,
            // uint 8/16/32/64, int 8/16/32/64
            0xcc..=0xd3 => {
                let width = 1usize << (marker & 3);
                pos = consume(bytes, pos, width)?;
                None
            }
            // float 32/64
            0xca | 0xcb => {
                pos = consume(bytes, pos, if marker == 0xca { 4 } else { 8 })?;
                None
            }
            // fixstr
            0xa0..=0xbf => {
                pos = consume(bytes, pos, usize::from(marker & 0x1f))?;
                None
            }
            // str 8/16/32, bin 8/16/32
            0xd9..=0xdb | 0xc4..=0xc6 => {
                let width = match marker {
                    0xd9 | 0xc4 => 1,
                    0xda | 0xc5 => 2,
                    _ => 4,
                };
                let len = take_len(bytes, &mut pos, width)?;
                pos = consume(bytes, pos, len)?;
                None
            }
            // ext 8/16/32 and fixext 1/2/4/8/16: length header (data bytes)
            // plus the type byte; charges a nesting slot like rmp-serde's
            // ext newtype but owes no child values.
            0xc7..=0xc9 | 0xd4..=0xd8 => {
                let total = if marker >= 0xd4 {
                    (1usize << (marker - 0xd4)).checked_add(1)?
                } else {
                    let width = 1usize << (marker - 0xc7);
                    take_len(bytes, &mut pos, width)?.checked_add(1)?
                };
                pos = consume(bytes, pos, total)?;
                Some(0usize)
            }
            // fixarray, array 16/32
            0x90..=0x9f => Some(usize::from(marker & 0x0f)),
            0xdc | 0xdd => Some(take_len(
                bytes,
                &mut pos,
                if marker == 0xdc { 2 } else { 4 },
            )?),
            // fixmap, map 16/32: entries count twice (key + value)
            0x80..=0x8f => Some(2usize.checked_mul(usize::from(marker & 0x0f))?),
            0xde | 0xdf => {
                let entries = take_len(bytes, &mut pos, if marker == 0xde { 2 } else { 4 })?;
                Some(entries.checked_mul(2)?)
            }
            // 0xc1 is "never used"; every other marker is unknown here.
            _ => return None,
        };
        if let Some(count) = count {
            // `open` holds the root sentinel plus every enclosing container
            // (finished ones are already popped): its length is the nesting
            // level this container (or ext slot) would enter.
            if open.len() >= budget {
                return Some(true);
            }
            if !is_ext {
                // Debt guard: each owed child needs at least one marker byte.
                if count > bytes.len() - pos {
                    return None;
                }
                open.push(count);
            }
        }
    }
    Some(false)
}

/// Consume `n` payload bytes at `pos`, bounds-checked.
fn consume(bytes: &[u8], pos: usize, n: usize) -> Option<usize> {
    let end = pos.checked_add(n)?;
    (end <= bytes.len()).then_some(end)
}

/// Read a big-endian length header of `width` bytes at `pos`, advancing it.
fn take_len(bytes: &[u8], pos: &mut usize, width: usize) -> Option<usize> {
    let end = consume(bytes, *pos, width)?;
    let mut n = 0usize;
    for byte in &bytes[*pos..end] {
        n = n.checked_mul(256)?.checked_add(usize::from(*byte))?;
    }
    *pos = end;
    Some(n)
}

// --- Strict decode context chain (task #2334) ------------------------------
//
// Member and variant refusals travel up the decode stack through a bounded
// thread-local stack of `(type name, member id, static member name)` frames
// recorded only on the error path. The top-level `map_decode_error` renders
// the innermost type, the member id and the root-to-leaf member-id path; the
// refusal object itself is returned unchanged, so its class (the rmp-serde
// decode variant and the mapped strict-ids classes) stays the same.

const MAX_CONTEXT_FRAMES: usize = 8;

const CONTEXT_HASH_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const CONTEXT_HASH_PRIME: u64 = 0x0000_0100_0000_01b3;

const READ_QUERY_REPR_FIELDS: &[&str] = &[
    "from",
    "select",
    "where",
    "group_by",
    "order_by",
    "pagination",
    "count_total",
    "temporal",
    "with_version",
    "explain",
];
const SELECT_REPR_FIELDS: &[&str] = &["items", "distinct"];

#[derive(Clone, Copy)]
struct ContextFrame {
    type_name: &'static str,
    member: u64,
    member_name: Option<&'static str>,
}

const EMPTY_CONTEXT_FRAME: ContextFrame = ContextFrame {
    type_name: "",
    member: 0,
    member_name: None,
};

#[derive(Clone, Copy)]
struct ContextStack {
    frames: [ContextFrame; MAX_CONTEXT_FRAMES],
    len: usize,
    dropped: usize,
    message_hash: u64,
}

impl ContextStack {
    const EMPTY: Self = Self {
        frames: [EMPTY_CONTEXT_FRAME; MAX_CONTEXT_FRAMES],
        len: 0,
        dropped: 0,
        message_hash: 0,
    };
}

thread_local! {
    static DECODE_CONTEXT: Cell<ContextStack> = const { Cell::new(ContextStack::EMPTY) };
}

fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut hash = CONTEXT_HASH_OFFSET;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(CONTEXT_HASH_PRIME);
    }
    hash
}

fn message_hash<E: fmt::Display>(error: &E) -> u64 {
    hash_bytes(error.to_string().as_bytes())
}

fn push_context(
    type_name: &'static str,
    member: u64,
    member_name: Option<&'static str>,
    message_hash: u64,
) {
    DECODE_CONTEXT.with(|cell| {
        let mut stack = cell.get();
        // A swallowed inner error can be replaced by an outer custom message
        // before the next wrapper sees it: the message hash mismatch discards
        // the stale inner chain so the replacement error names its own scope.
        if stack.len == 0 || stack.message_hash != message_hash {
            stack = ContextStack::EMPTY;
            stack.message_hash = message_hash;
        }
        if stack.len < MAX_CONTEXT_FRAMES {
            stack.frames[stack.len] = ContextFrame {
                type_name,
                member,
                member_name,
            };
            stack.len += 1;
        } else {
            stack.dropped = stack.dropped.saturating_add(1);
        }
        cell.set(stack);
    });
}

fn reset_decode_context() {
    DECODE_CONTEXT.with(|cell| cell.set(ContextStack::EMPTY));
}

pub(super) fn struct_display_name(
    name: &'static str,
    fields: &'static [&'static str],
) -> &'static str {
    match name {
        "BatchRequestWire" => "BatchRequest",
        "WireEntryOwned" => "QueryEntry",
        "FieldRuleWire" => "FieldRuleDto",
        "Repr" if fields == READ_QUERY_REPR_FIELDS => "ReadQuery",
        "Repr" if fields == SELECT_REPR_FIELDS => "Select",
        _ => name,
    }
}

fn display_type_name(name: &str) -> String {
    if let Some(rest) = name.strip_prefix("__WireCodec") {
        if let Some(stem) = rest.strip_suffix("Payload") {
            return stem.to_owned();
        }
    }
    name.to_owned()
}

pub(super) fn field_display_name(
    fields: &'static [&'static str],
    member: u64,
) -> Option<&'static str> {
    usize::try_from(member)
        .ok()
        .and_then(|index| fields.get(index).copied())
}

pub(super) fn variant_display_name(
    variants: &'static [&'static str],
    member: u64,
) -> Option<&'static str> {
    usize::try_from(member)
        .ok()
        .and_then(|index| variants.get(index).copied())
}

/// Record a struct-member or enum-variant refusal frame without changing the
/// refusal object. Runs only on the error path; a successful decode never
/// calls this and performs no context allocation.
pub fn context_member<E: de::Error>(
    type_name: &'static str,
    member: u64,
    member_name: Option<&'static str>,
    error: E,
) -> E {
    push_context(type_name, member, member_name, message_hash(&error));
    error
}

/// Record a refusal frame for a static cause and build the refusal object.
/// Runs only on the error path.
pub fn context_member_error<E: de::Error>(
    type_name: &'static str,
    member: u64,
    member_name: Option<&'static str>,
    cause: &'static str,
) -> E {
    push_context(type_name, member, member_name, hash_bytes(cause.as_bytes()));
    E::custom(cause)
}

fn render_context(stack: &ContextStack, cause: &str) -> Option<String> {
    if stack.len == 0 || stack.message_hash != hash_bytes(cause.as_bytes()) {
        return None;
    }
    let inner = stack.frames[0];
    let type_name = display_type_name(inner.type_name);
    let mut path = String::from("[");
    if stack.dropped > 0 {
        path.push_str("..., ");
    }
    for (position, frame) in stack.frames[..stack.len].iter().rev().enumerate() {
        if position > 0 {
            path.push_str(", ");
        }
        path.push_str(&frame.member.to_string());
    }
    path.push(']');
    let name_suffix = inner
        .member_name
        .map_or_else(String::new, |name| format!(" ({name})"));
    Some(format!(
        "{type_name} member {}{name_suffix} at {path}: {cause}",
        inner.member
    ))
}

fn classify_syntax_message<E>(message: &str) -> Option<StrictIdsError<E>> {
    match message {
        EXTERNAL_ENUM_INVALID_IDENTIFIER
        | "StrictIds: identifier rejected: signed marker"
        | "StrictIds: identifier rejected: string"
        | "StrictIds: identifier rejected: bytes"
        | "StrictIds: identifier rejected: string enum tag" => {
            Some(StrictIdsError::InvalidIdentifier)
        }
        "StrictIds: positional struct rejected"
        | "StrictIds: positional struct variant rejected" => Some(StrictIdsError::PositionalStruct),
        EXTERNAL_ENUM_MULTIPLE_ENTRIES => Some(StrictIdsError::MultipleEntries),
        EXTERNAL_ENUM_INVALID_SHAPE => Some(StrictIdsError::InvalidShape),
        _ => None,
    }
}

pub(super) fn infer_static_member(
    fields: &'static [&'static str],
    cause: &str,
) -> Option<(u64, &'static str)> {
    for prefix in ["missing field `", "duplicate field `"] {
        if let Some(rest) = cause.strip_prefix(prefix) {
            if let Some(end) = rest.find('`') {
                let name = &rest[..end];
                if let Some(index) = fields.iter().position(|field| *field == name) {
                    return Some((index as u64, fields[index]));
                }
            }
        }
    }
    None
}

fn map_decode_error(
    error: StrictIdsError<rmp_serde::decode::Error>,
) -> StrictIdsError<rmp_serde::decode::Error> {
    let stack = DECODE_CONTEXT.with(|cell| {
        let stack = cell.get();
        cell.set(ContextStack::EMPTY);
        stack
    });
    match error {
        StrictIdsError::Decode(rmp_serde::decode::Error::Syntax(message)) => {
            if let Some(class) = classify_syntax_message(&message) {
                return class;
            }
            match render_context(&stack, &message) {
                Some(rendered) => {
                    StrictIdsError::Decode(rmp_serde::decode::Error::Syntax(rendered))
                }
                None => StrictIdsError::Decode(rmp_serde::decode::Error::Syntax(message)),
            }
        }
        error => error,
    }
}
