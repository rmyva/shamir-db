//! Shared support for the hostile-input wire suite: a deterministic xorshift
//! PRNG, typed seed encoders (named MessagePack via `rmp-serde`), the per-case
//! watchdog and a counting allocator.
//!
//! Watchdog note: this test binary runs cases synchronously; a synchronous CPU
//! loop cannot be preempted by the watchdog below. It can only observe an
//! overrun *after* the case returns — a genuinely wedged loop would still hang
//! the test harness and must be bounded by the parser's own budgets.
//!
//! Metrics note: login outcome counters (`shamir_login_http_total`) are emitted
//! through the process-global recorder; this crate has no local-recorder
//! dev-dependency, so metric deltas are not asserted in this suite.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::time::{Duration, Instant};

use crate::http_login::wire::{
    BeginRequest, FinishRequest, TokenScope, TokenScopeChannels, TokenScopeMode, WireError,
};
use serde_bytes::Bytes;
use shamir_connect::server::http_login::{
    encode_scope, HttpLoginChannels, HttpLoginMode, HttpLoginScope,
};

// ---------------------------------------------------------------------------
// Counting allocator, scoped to an armed thread-local flag so that parallel
// tests cannot perturb a synchronous case's count.
// ---------------------------------------------------------------------------

struct CountingAllocator;

thread_local! {
    static ARMED: Cell<bool> = const { Cell::new(false) };
    static COUNTED_BYTES: Cell<u64> = const { Cell::new(0) };
}

fn record_allocation(size: usize) {
    let _ = ARMED.try_with(|armed| {
        if armed.get() {
            COUNTED_BYTES.set(
                COUNTED_BYTES
                    .get()
                    .saturating_add(u64::try_from(size).unwrap_or(u64::MAX)),
            );
        }
    });
}

#[global_allocator]
static TEST_ALLOCATOR: CountingAllocator = CountingAllocator;

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record_allocation(layout.size());
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        unsafe { System.dealloc(pointer, layout) }
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        record_allocation(new_size.saturating_sub(layout.size()));
        unsafe { System.realloc(pointer, layout, new_size) }
    }
}

/// Arm per-thread allocation counting. Calling this first also initializes the
/// counting TLS cells before any measurement, so the harness TLS is ready
/// before the zero-allocation assertions in the cap tests.
pub(super) fn arm_allocation_counting() {
    // Initialize both TLS cells while unarmed, reset the count, and only then
    // arm: from the moment the flag is set, every counted byte belongs to the
    // parser, not to harness TLS initialization.
    ARMED.with(|armed| armed.set(false));
    COUNTED_BYTES.with(|counted| counted.set(0));
    ARMED.with(|armed| armed.set(true));
}

/// Disarm counting before any value is observed, then return the bytes
/// allocated while armed. Disarming first keeps the count stable even if the
/// caller's subsequent assertion fails.
pub(super) fn collected_allocation_bytes() -> u64 {
    ARMED.with(|armed| armed.set(false));
    COUNTED_BYTES.with(Cell::take)
}

// ---------------------------------------------------------------------------
// Deterministic PRNG (xorshift64*).
// ---------------------------------------------------------------------------

pub(super) struct Xorshift(u64);

impl Xorshift {
    pub(super) const fn new(seed: u64) -> Self {
        Self(if seed == 0 { 1 } else { seed })
    }

    pub(super) fn next_u64(&mut self) -> u64 {
        let mut state = self.0;
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        self.0 = state;
        state.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub(super) fn next_len(&mut self, maximum: usize) -> usize {
        usize::try_from(self.next_u64() % u64::try_from(maximum).unwrap_or(u64::MAX).max(1))
            .unwrap_or(0)
    }

    pub(super) fn fill(&mut self, out: &mut [u8]) {
        let mut chunk = 0_u64;
        for (index, slot) in out.iter_mut().enumerate() {
            if index % 8 == 0 {
                chunk = self.next_u64();
            }
            *slot = u8::try_from((chunk >> ((index % 8) * 8)) & 0xff).unwrap_or(0);
        }
    }

    pub(super) fn bytes(&mut self, length: usize) -> Vec<u8> {
        let mut out = vec![0_u8; length];
        self.fill(&mut out);
        out
    }
}

// ---------------------------------------------------------------------------
// Typed seed encoders: accepted seeds always come from the typed fixtures
// serialized with the real named MessagePack encoder, never byte literals.
// ---------------------------------------------------------------------------

pub(super) const BEGIN_USER: &str = "alice";
pub(super) const BEGIN_NONCE: [u8; 32] = [1; 32];
pub(super) const FINISH_ID: [u8; 32] = [0x91; 32];
pub(super) const FINISH_PROOF: [u8; 32] = [9; 32];
pub(super) const SCOPE_LABEL: &str = "http-login";
pub(super) const SCOPE_DATABASES: [&str; 2] = ["db-a", "db-b"];

#[derive(serde::Serialize)]
struct BeginBody<'a> {
    protocol_version: u8,
    user: &'a str,
    client_nonce: &'a Bytes,
    binding_mode: u8,
    token: BeginScope<'a>,
}

#[derive(serde::Serialize)]
struct BeginScope<'a> {
    label: &'a str,
    mode: &'a str,
    channels: &'a str,
    databases: Option<Vec<&'a str>>,
}

#[derive(serde::Serialize)]
struct FinishBody<'a> {
    protocol_version: u8,
    handshake_id: &'a Bytes,
    client_proof: &'a Bytes,
}

fn begin_body<'a>(databases: Option<&'a [&'a str]>) -> BeginBody<'a> {
    BeginBody {
        protocol_version: 1,
        user: BEGIN_USER,
        client_nonce: Bytes::new(&BEGIN_NONCE),
        binding_mode: 3,
        token: BeginScope {
            label: SCOPE_LABEL,
            mode: "read_only",
            channels: "rest",
            databases: databases.map(<[&str]>::to_vec),
        },
    }
}

/// Canonical accepted BEGIN seed for the default scope (databases: all).
pub(super) fn begin_seed() -> Vec<u8> {
    rmp_serde::to_vec_named(&begin_body(None)).expect("named begin encoding")
}

/// Canonical accepted BEGIN seed carrying a database allowlist.
pub(super) fn begin_seed_with_databases(databases: &[&str]) -> Vec<u8> {
    rmp_serde::to_vec_named(&begin_body(Some(databases))).expect("named begin encoding")
}

/// Canonical accepted BEGIN seed with the bin field (`client_nonce`) moved
/// LAST in the map, so a declared-length rewrite on its header leaves no
/// trailing map fields: a parser that ignores the declared bin length would
/// accept the otherwise-complete map, making the oracle non-vacuous.
#[derive(serde::Serialize)]
struct ReorderedBeginBody<'a> {
    protocol_version: u8,
    user: &'a str,
    binding_mode: u8,
    token: BeginScope<'a>,
    client_nonce: &'a Bytes,
}

pub(super) fn begin_seed_nonce_last() -> Vec<u8> {
    rmp_serde::to_vec_named(&ReorderedBeginBody {
        protocol_version: 1,
        user: BEGIN_USER,
        binding_mode: 3,
        token: BeginScope {
            label: SCOPE_LABEL,
            mode: "read_only",
            channels: "rest",
            databases: None,
        },
        client_nonce: Bytes::new(&BEGIN_NONCE),
    })
    .expect("named begin encoding")
}

/// Canonical accepted FINISH seed with `handshake_id` moved LAST.
#[derive(serde::Serialize)]
struct FinishIdLast<'a> {
    protocol_version: u8,
    client_proof: &'a Bytes,
    handshake_id: &'a Bytes,
}

/// Canonical accepted FINISH seed with `client_proof` moved LAST.
#[derive(serde::Serialize)]
struct FinishProofLast<'a> {
    protocol_version: u8,
    handshake_id: &'a Bytes,
    client_proof: &'a Bytes,
}

/// Two accepted FINISH seeds, one per bin field moved last, for the
/// declared-length oracle (see `begin_seed_nonce_last`).
pub(super) fn finish_seeds_one_bin_field_last() -> (Vec<u8>, Vec<u8>) {
    let id_last = rmp_serde::to_vec_named(&FinishIdLast {
        protocol_version: 1,
        client_proof: Bytes::new(&FINISH_PROOF),
        handshake_id: Bytes::new(&FINISH_ID),
    })
    .expect("named finish encoding");
    let proof_last = rmp_serde::to_vec_named(&FinishProofLast {
        protocol_version: 1,
        handshake_id: Bytes::new(&FINISH_ID),
        client_proof: Bytes::new(&FINISH_PROOF),
    })
    .expect("named finish encoding");
    (id_last, proof_last)
}

/// Canonical accepted FINISH seed.
pub(super) fn finish_seed() -> Vec<u8> {
    rmp_serde::to_vec_named(&FinishBody {
        protocol_version: 1,
        handshake_id: Bytes::new(&FINISH_ID),
        client_proof: Bytes::new(&FINISH_PROOF),
    })
    .expect("named finish encoding")
}

/// Handwritten canonical FINISH encoding used only to compare against the
/// named encoder's output (canonical-bytes control).
pub(super) fn canonical_finish(id: &[u8; 32], proof: &[u8; 32]) -> Vec<u8> {
    let mut out = vec![0x83];
    key_value(&mut out, "protocol_version", &[0x01]);
    key_value(&mut out, "handshake_id", &framed(id));
    key_value(&mut out, "client_proof", &framed(proof));
    out
}

fn framed(bytes: &[u8]) -> Vec<u8> {
    let mut out = vec![0xc4, u8::try_from(bytes.len()).expect("framed length")];
    out.extend_from_slice(bytes);
    out
}

fn key_value(out: &mut Vec<u8>, key: &str, value: &[u8]) {
    let key = key.as_bytes();
    out.push(0xa0 | u8::try_from(key.len()).expect("key length"));
    out.extend_from_slice(key);
    out.extend_from_slice(value);
}

/// Canonical scope bytes produced by the production encoder.
pub(super) fn scope_seed() -> Vec<u8> {
    encode_scope(&HttpLoginScope {
        label: SCOPE_LABEL,
        mode: HttpLoginMode::ReadOnly,
        channels: HttpLoginChannels::Rest,
        databases: Some(&SCOPE_DATABASES),
    })
    .expect("canonical scope encoding")
}

/// Test-only MessagePack structural scanner: parses the real seed layout to
/// locate map/array/string/bin headers and field bodies, instead of `find`
/// over marker/key byte sequences or hand-computed layout offsets.
/// Handles only the value families the fixture encoders actually emit.
///
/// One parsed MessagePack value header.
#[derive(Clone, Copy)]
pub(super) struct MsgValue {
    /// Header start offset.
    pub(super) offset: usize,
    /// Body (payload) start offset; equals `offset + header length`.
    pub(super) body_offset: usize,
    /// Body length in bytes (0 for maps, arrays and fixed scalars).
    pub(super) body_len: usize,
    pub(super) kind: ValueKind,
}

#[derive(Clone, Copy)]
pub(super) enum ValueKind {
    Map(usize),
    Array(usize),
    Str(usize),
    Bin(usize),
    Scalar,
}

/// Absolute end offset (marker plus payload, body excluded) of one integer
/// value with marker (0xcc..=0xd3); `None` when truncated or on overflow.
fn int_width(data: &[u8], at: usize, marker: u8) -> Option<usize> {
    let length = match marker {
        0xcc | 0xd0 => 1,
        0xcd | 0xd1 => 2,
        0xce | 0xd2 => 4,
        0xcf | 0xd3 => 8,
        _ => return None,
    };
    let end = at.checked_add(1)?.checked_add(length)?;
    (end <= data.len()).then_some(end)
}

/// Parse one value header at `at`; returns the next offset after the value.
fn parse_value(data: &[u8], at: usize) -> Option<(MsgValue, usize)> {
    let marker = *data.get(at)?;
    let u16_at = |extra: usize| {
        Some(u16::from_be_bytes([
            *data.get(at + extra)?,
            *data.get(at + extra + 1)?,
        ]))
    };
    let (kind, header_len) = match marker {
        0x80..=0x8f => (ValueKind::Map((marker - 0x80) as usize), 1),
        0xde => (ValueKind::Map(u16_at(1)? as usize), 3),
        0xdf => (
            ValueKind::Map(u32::from_be_bytes([
                *data.get(at + 1)?,
                *data.get(at + 2)?,
                *data.get(at + 3)?,
                *data.get(at + 4)?,
            ]) as usize),
            5,
        ),
        0x90..=0x9f => (ValueKind::Array((marker - 0x90) as usize), 1),
        0xdc => (ValueKind::Array(u16_at(1)? as usize), 3),
        0xdd => (
            ValueKind::Array(u32::from_be_bytes([
                *data.get(at + 1)?,
                *data.get(at + 2)?,
                *data.get(at + 3)?,
                *data.get(at + 4)?,
            ]) as usize),
            5,
        ),
        0xa0..=0xbf => (ValueKind::Str((marker - 0xa0) as usize), 1),
        0xd9 => (ValueKind::Str(*data.get(at + 1)? as usize), 2),
        0xda => (ValueKind::Str(u16_at(1)? as usize), 3),
        0xc4 => (ValueKind::Bin(*data.get(at + 1)? as usize), 2),
        0xc5 => (ValueKind::Bin(u16_at(1)? as usize), 3),
        0xc0 | 0xc2 | 0xc3 => (ValueKind::Scalar, 1),
        // Positive fixint (0x00..=0x7f) and negative fixnum (0xe0..=0xff):
        // the whole marker byte is the value, e.g. the named BEGIN seed's
        // `protocol_version: 1` and `binding_mode: 3`.
        0x00..=0x7f | 0xe0..=0xff => (ValueKind::Scalar, 1),
        0xcc..=0xd3 => {
            let end = int_width(data, at, marker)?;
            let header_len = end.checked_sub(at)?;
            (ValueKind::Scalar, header_len)
        }
        _ => return None,
    };
    let body_offset = at + header_len;
    let end = body_offset
        + match kind {
            ValueKind::Str(len) | ValueKind::Bin(len) => len,
            _ => 0,
        };
    if end > data.len() {
        return None;
    }
    Some((
        MsgValue {
            offset: at,
            body_offset,
            body_len: end - body_offset,
            kind,
        },
        end,
    ))
}

/// Offset after a whole value (recursively for maps/arrays). A map body holds
/// `count` key/value pairs, i.e. `2 * count` sequential values; an array body
/// holds `count` values. Keys are skipped the same recursive way, which also
/// tolerates non-string keys.
fn skip_value(data: &[u8], value: &MsgValue) -> Option<usize> {
    let items = match value.kind {
        ValueKind::Map(count) => count.checked_mul(2)?,
        ValueKind::Array(count) => count,
        _ => return Some(value.body_offset + value.body_len),
    };
    let mut at = value.body_offset;
    for _ in 0..items {
        let (entry, _) = parse_value(data, at)?;
        at = skip_value(data, &entry)?;
    }
    Some(at)
}

/// Parsed key/value entries of a map value located at `value`; offsets are
/// absolute into `data`.
pub(super) fn map_entries_at(data: &[u8], value: &MsgValue) -> Vec<(String, MsgValue)> {
    let ValueKind::Map(count) = value.kind else {
        panic!("expected a map value in the seed")
    };
    let mut at = value.body_offset;
    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        let (key, after_key) = parse_value(data, at).expect("seed map key parses");
        let ValueKind::Str(key_len) = key.kind else {
            panic!("seed map key is not a string")
        };
        let key_text = std::str::from_utf8(&data[key.body_offset..key.body_offset + key_len])
            .expect("seed map key utf-8")
            .to_owned();
        let (entry, _) = parse_value(data, after_key).expect("seed map value parses");
        at = skip_value(data, &entry).expect("seed map value skips");
        entries.push((key_text, entry));
    }
    entries
}

/// Parsed outer (root) map value of a produced seed: header start plus body
/// offsets, so outer map count rewrites splice the parsed header range
/// instead of hard-coded byte offsets.
pub(super) fn outer_map_value(data: &[u8]) -> MsgValue {
    // `parse_value` returns the end of the HEADER; the whole value ends at `skip_value`.
    let (outer, _header_end) = parse_value(data, 0).expect("seed outer value parses");
    if !matches!(outer.kind, ValueKind::Map(_)) {
        panic!("seed outer value is not a map")
    }
    let end = skip_value(data, &outer).expect("seed outer value skips");
    assert_eq!(end, data.len(), "scanner parsed the complete produced seed");
    outer
}

/// Parsed key/value entries of the outer map of a produced seed.
pub(super) fn outer_map_entries(data: &[u8]) -> Vec<(String, MsgValue)> {
    map_entries_at(data, &outer_map_value(data))
}

/// Parsed value of a named map entry (header and body offsets included).
pub(super) fn field_value(entries: &[(String, MsgValue)], name: &str) -> MsgValue {
    entries
        .iter()
        .find(|(key, _)| key == name)
        .unwrap_or_else(|| panic!("field {name} present in seed"))
        .1
}

/// Inclusive-exclusive range of the bin body, straight from the scanner.
impl BinField {
    pub(super) fn body_range(&self) -> std::ops::Range<usize> {
        self.body_at..self.body_at + self.body_len
    }
}

/// Parsed string-field metadata: header start plus body start/length, so
/// string rewrites replace the whole header and body at parsed offsets.
#[derive(Clone, Copy)]
pub(super) struct StringField {
    /// Offset of the string marker (fixstr, str8 or str16).
    pub(super) header_at: usize,
    /// Offset of the string body.
    pub(super) body_at: usize,
    /// Body length in bytes as declared by the header.
    pub(super) body_len: usize,
}

fn string_field(entries: &[(String, MsgValue)], name: &str) -> StringField {
    let value = &field_value(entries, name);
    let ValueKind::Str(len) = value.kind else {
        panic!("field {name} is not a string value")
    };
    StringField {
        header_at: value.offset,
        body_at: value.body_offset,
        body_len: len,
    }
}

/// Parsed bin-field metadata: bin-header start plus body start/length, so
/// width mutations replace both the header and the body at parsed offsets.
#[derive(Clone, Copy)]
pub(super) struct BinField {
    /// Offset of the 0xc4 bin marker.
    pub(super) header_at: usize,
    /// Offset of the bin body.
    pub(super) body_at: usize,
    /// Body length in bytes.
    pub(super) body_len: usize,
}

fn bin_field(entries: &[(String, MsgValue)], name: &str) -> BinField {
    let value = &entries
        .iter()
        .find(|(key, _)| key == name)
        .unwrap_or_else(|| panic!("field {name} present in seed"))
        .1;
    let ValueKind::Bin(len) = value.kind else {
        panic!("field {name} is not a bin value")
    };
    BinField {
        header_at: value.offset,
        body_at: value.body_offset,
        body_len: len,
    }
}

/// Bin-field metadata of the BEGIN `client_nonce` inside the canonical seed.
pub(super) fn begin_nonce_field(seed: &[u8]) -> BinField {
    bin_field(&outer_map_entries(seed), "client_nonce")
}

/// String-field metadata of the BEGIN `user` inside the canonical seed.
pub(super) fn begin_user_field(seed: &[u8]) -> StringField {
    string_field(&outer_map_entries(seed), "user")
}

/// Bin-field metadata of the FINISH `handshake_id` and `client_proof` bodies.
pub(super) fn finish_bin_fields(seed: &[u8]) -> (BinField, BinField) {
    let entries = outer_map_entries(seed);
    (
        bin_field(&entries, "handshake_id"),
        bin_field(&entries, "client_proof"),
    )
}

/// Layout parsed from the real canonical scope bytes (u16 big-endian label
/// length prefix), replacing hand-computed offsets.
pub(super) struct ScopeLayout {
    /// Offset of the u16 label length field.
    pub(super) label_len_at: usize,
    /// Offset of the label body.
    pub(super) label_body_at: usize,
    pub(super) mode_at: usize,
    pub(super) channels_at: usize,
    /// Offset of the database count byte.
    pub(super) count_at: usize,
    /// Offset of the first database name's u16 length field.
    pub(super) first_name_len_at: usize,
}

/// Sequential cursor parse of the produced scope bytes: decode the u16 label
/// length prefix and the label, then advance field by field to each subsequent
/// offset — no hand-computed arithmetic and no raw `find`.
pub(super) fn scope_layout(seed: &[u8]) -> ScopeLayout {
    let at = |offset: usize, count: usize| -> &[u8] {
        seed.get(offset..offset + count)
            .unwrap_or_else(|| panic!("scope seed ends before offset {offset}+{count}"))
    };
    let label_len_at = 0_usize;
    let label_len = u16::from_be_bytes(at(0, 2).try_into().expect("u16 label length")) as usize;
    let label_body_at = 2_usize;
    assert_eq!(
        at(label_body_at, label_len),
        SCOPE_LABEL.as_bytes(),
        "scope seed label decodes to the fixture label"
    );
    let mut cursor = label_body_at + label_len;
    let mode_at = cursor;
    cursor += 1;
    let channels_at = cursor;
    cursor += 1;
    let count_at = cursor;
    cursor += 1;
    let first_name_len_at = cursor;
    let _ = at(first_name_len_at, 2);
    ScopeLayout {
        label_len_at,
        label_body_at,
        mode_at,
        channels_at,
        count_at,
        first_name_len_at,
    }
}

// ---------------------------------------------------------------------------
// Shared oracles.
// ---------------------------------------------------------------------------

/// Describes where a mutation was applied, for failure diagnostics: the case
/// name, the replacement offset and byte, and the first <=128 input bytes as
/// hex, so an assertion panic is self-identifying.
pub(super) fn mutation_context(name: &str, input: &[u8], offset: usize, byte: u8) -> String {
    format!(
        "case {name}, offset {offset}, replacement byte 0x{byte:02x}, \
         input hex (first <=128 bytes): {}",
        hex_prefix(input)
    )
}

/// As `mutation_context`, for multi-byte rewrites: the replacement byte
/// sequence is shown truncated to 8 bytes so no arbitrary-long value leaks
/// into the message.
pub(super) fn mutation_context_bytes(
    name: &str,
    input: &[u8],
    offset: usize,
    bytes: &[u8],
) -> String {
    format!(
        "case {name}, offset {offset}, replacement bytes 0x{}, \
         input hex (first <=128 bytes): {}",
        hex::encode(&bytes[..bytes.len().min(8)]),
        hex_prefix(input)
    )
}

/// Diagnostic context for a pure prefix case (no replacement): the affected
/// offset is the exclusive prefix end; no replacement byte applies.
pub(super) fn prefix_context(name: &str, input: &[u8], end: usize) -> String {
    format!(
        "case {name}, offset {end}, replacement byte N/A, \
         input hex (first <=128 bytes): {}",
        hex_prefix(input)
    )
}

const NA_CONTEXT: &str = "offset N/A, replacement byte N/A";

/// Assert a BEGIN body is refused with the typed `WireError::Invalid`.
pub(super) fn assert_begin_refused(input: &[u8]) {
    assert_begin_refused_ctx(input, NA_CONTEXT);
}

/// As `assert_begin_refused`, with mutation context in the message.
pub(super) fn assert_begin_refused_ctx(input: &[u8], context: &str) {
    assert!(
        matches!(BeginRequest::parse(input), Err(WireError::Invalid)),
        "expected typed refusal ({context}); case input hex (first <=128 bytes): {}",
        hex_prefix(input)
    );
}

/// Assert a FINISH body is refused with the typed `WireError::Invalid`.
pub(super) fn assert_finish_refused(input: &[u8]) {
    assert_finish_refused_ctx(input, NA_CONTEXT);
}

/// As `assert_finish_refused`, with mutation context in the message.
pub(super) fn assert_finish_refused_ctx(input: &[u8], context: &str) {
    assert!(
        matches!(FinishRequest::parse(input), Err(WireError::Invalid)),
        "expected typed refusal ({context}); case input hex (first <=128 bytes): {}",
        hex_prefix(input)
    );
}

/// Assert a scope byte string is refused with the typed `WireError::Invalid`.
pub(super) fn assert_scope_refused(input: &[u8]) {
    assert_scope_refused_ctx(input, NA_CONTEXT);
}

/// As `assert_scope_refused`, with mutation context in the message.
pub(super) fn assert_scope_refused_ctx(input: &[u8], context: &str) {
    assert!(
        matches!(TokenScope::from_scope_bytes(input), Err(WireError::Invalid)),
        "expected typed refusal ({context}); case input hex (first <=128 bytes): {}",
        hex_prefix(input)
    );
}

/// Assert a BEGIN body decodes to the canonical accepted fixture values.
pub(super) fn assert_begin_matches_fixture(input: &[u8], nonce: &[u8; 32]) {
    let request = BeginRequest::parse(input).unwrap_or_else(|_| {
        panic!(
            "expected acceptance; input hex (first <=128 bytes): {}",
            hex_prefix(input)
        )
    });
    assert_eq!(request.user, BEGIN_USER, "user mismatch");
    assert_eq!(&request.client_nonce, nonce, "nonce mismatch");
    assert_eq!(request.scope.label, SCOPE_LABEL, "label mismatch");
    assert!(
        matches!(request.scope.mode, TokenScopeMode::ReadOnly),
        "mode mismatch"
    );
    assert!(
        matches!(request.scope.channels, TokenScopeChannels::Rest),
        "channels mismatch"
    );
    assert!(request.scope.databases.is_none(), "databases mismatch");
}

/// Assert every decoded BEGIN value equals the expected seed values, with
/// mutation context in each message. Only the nonce body may differ from the
/// canonical seed; every other field must be untouched.
pub(super) fn assert_begin_full_value(
    request: &BeginRequest,
    nonce: &[u8; 32],
    databases: Option<&[&str]>,
    context: &str,
) {
    assert_eq!(request.user, BEGIN_USER, "user mismatch ({context})");
    assert_eq!(&request.client_nonce, nonce, "nonce mismatch ({context})");
    assert_eq!(
        request.scope.label, SCOPE_LABEL,
        "scope label mismatch ({context})"
    );
    assert!(
        matches!(request.scope.mode, TokenScopeMode::ReadOnly),
        "scope mode mismatch ({context})"
    );
    assert!(
        matches!(request.scope.channels, TokenScopeChannels::Rest),
        "scope channels mismatch ({context})"
    );
    let expected: Option<Vec<&str>> = databases.map(<[&str]>::to_vec);
    assert_eq!(
        request.scope.databases, expected,
        "scope databases mismatch ({context})"
    );
}

/// Assert every decoded FINISH value equals the expected field bytes, with
/// mutation context in each message: both bin fields must carry exactly the
/// seed values with only the corresponding body byte changed.
pub(super) fn assert_finish_full_value(
    request: &FinishRequest,
    id: &[u8; 32],
    proof: &[u8; 32],
    context: &str,
) {
    assert_eq!(
        &request.handshake_id, id,
        "handshake_id mismatch ({context})"
    );
    assert_eq!(
        &request.client_proof, proof,
        "client_proof mismatch ({context})"
    );
}

/// First at most 128 input bytes as hex, for failure messages.
pub(super) fn hex_prefix(input: &[u8]) -> String {
    hex::encode(&input[..input.len().min(128)])
}

/// Panic-payload text, for rethrowing with added context.
fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| payload.downcast_ref::<&str>().map(|s| (*s).to_owned()))
        .unwrap_or_else(|| "non-string panic payload".to_owned())
}

/// Run one hostile case under the 2-second watchdog, without mutation context.
pub(super) fn run_case(name: &str, input: &[u8], case: impl FnOnce()) {
    run_case_ctx(name, input, NA_CONTEXT, case);
}

/// As `run_case`, with mutation context (case name, offset/replacement byte,
/// input hex) carried into every failure: an assertion panic is rethrown with
/// its original message plus this context, and the watchdog assertion carries
/// the same context. Non-mutated cases pass the N/A default.
pub(super) fn run_case_ctx(name: &str, input: &[u8], context: &str, case: impl FnOnce()) {
    let started = Instant::now();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(case));
    let elapsed = started.elapsed();
    if let Err(payload) = outcome {
        panic!(
            "case {name} panicked ({context}); input hex (first <=128 bytes): {}; \
             original panic: {}",
            hex_prefix(input),
            panic_text(&payload)
        );
    }
    assert!(
        elapsed < Duration::from_secs(2),
        "case {name} exceeded the 2s watchdog budget ({}ms; {context}); \
         input hex (first <=128 bytes): {}",
        elapsed.as_millis(),
        hex_prefix(input)
    );
}
