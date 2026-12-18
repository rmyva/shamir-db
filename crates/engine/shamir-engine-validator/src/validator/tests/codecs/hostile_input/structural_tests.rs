//! Header-driven structural mutations of the real canonical encoding.
//!
//! Mutation targets are found by parsing the actual MessagePack headers of
//! `validation_to_query_value` + `QueryValue::to_bytes` output (never by
//! scanning or handwritten payloads; duplicate members are built by
//! copying a parsed, encoded member pair). Allocation notes are derived
//! from source, not guessed caps: the `QueryValue` deserializer caps only
//! the initial reserve at `SANE_PREALLOC_CAP = 4096`
//! (`shamir-types/src/types/value.rs:115-120`) and leaves eventual growth
//! uncapped; no declared-count or byte-length cap exists in that source.
//! Production decode behaviour referenced below lives in
//! `crates/engine/shamir-engine-validator/src/validator/codecs/decode.rs`
//! (root projection at lines 31-72, error list at 75-81, single error at
//! 85-122).
//!
//! Every case in this file is hostile and runs under the 2-second /
//! 32 MiB-stack watchdog with full case context on failure.
use shamir_query_types::wire::WireFaultCode;
use shamir_types::types::value::QueryValue;

use crate::validator::{
    decode_validation_result, validation_to_query_value, Validation, ValidatorDecodeError,
};

use super::harness::{
    guard_case, hex_prefix, hpath, measure_peak_allocation, prealloc_ceiling_bytes,
    resolve_hostile, spell_hostile, CaseCtx, HOSTILE_REPO,
};
use crate::validator::encode::RULE_FAULT;

// ---- checked MessagePack header/span parser -------------------------------
//
// Parses only the formats the producer encoder can emit, but reads the
// REAL producer bytes: every position, width and count below derives from
// this parser, never from hand-computed offsets. All arithmetic is
// overflow- and bounds-checked; any malformed region yields `None`.

/// A parsed element's byte span: full extent plus the end of its header.
#[derive(Clone, Copy, Debug)]
struct Parsed {
    /// Offset of the marker byte.
    start: usize,
    /// Offset of the first payload byte (exclusive header end).
    header_end: usize,
    /// One past the last byte of the element.
    end: usize,
}

impl Parsed {
    /// Header width in bytes.
    fn header_width(&self) -> usize {
        self.header_end - self.start
    }

    /// Payload width in bytes (0 for immediately-terminated formats).
    fn payload_width(&self) -> usize {
        self.end - self.header_end
    }
}

/// Bounds-checked slice take: `Some(pos + n)` only when in range.
fn take(b: &[u8], pos: usize, n: usize) -> Option<usize> {
    pos.checked_add(n).filter(|&e| e <= b.len())
}

/// Checked big-endian u16 at `pos`.
fn be_u16(b: &[u8], pos: usize) -> Option<u64> {
    let e = take(b, pos, 2)?;
    Some(u16::from_be_bytes([b[e - 2], b[e - 1]]) as u64)
}

/// Checked big-endian u32 at `pos`.
fn be_u32(b: &[u8], pos: usize) -> Option<u64> {
    let e = take(b, pos, 4)?;
    Some(u32::from_be_bytes([b[e - 4], b[e - 3], b[e - 2], b[e - 1]]) as u64)
}

/// Skip `n` sibling elements starting at `p`; returns the end offset.
fn skip_children(b: &[u8], mut p: usize, n: u64) -> Option<usize> {
    for _ in 0..n {
        p = parse_value(b, p)?.end;
    }
    Some(p)
}

/// Skip `n` key/value sibling pairs starting at `p`; returns the end offset.
fn skip_pairs(b: &[u8], mut p: usize, n: u64) -> Option<usize> {
    for _ in 0..n {
        let key = parse_value(b, p)?;
        p = parse_value(b, key.end)?.end;
    }
    Some(p)
}

/// Parse one complete MessagePack element starting at `pos`, returning its
/// spans. Supports: positive/negative fixint, nil, bool, uint 8/16/32/64,
/// int 8/16/32/64, bin 8/16, fixstr/str8/str16/str32, fixarray/array16/
/// array32, fixmap/map16/map32. Recursively validates collection children.
fn parse_value(b: &[u8], pos: usize) -> Option<Parsed> {
    if pos >= b.len() {
        return None;
    }
    let h = b[pos];
    let header_end = match h {
        // positive fixint, nil, false, true, negative fixint
        0x00..=0x7f | 0xc0 | 0xc2 | 0xc3 | 0xe0..=0xff => take(b, pos, 1)?,
        // uint 8/16/32/64, int 8/16/32/64
        0xcc | 0xd0 => take(b, pos, 2)?,
        0xcd | 0xd1 => take(b, pos, 3)?,
        0xce | 0xd2 => take(b, pos, 5)?,
        0xcf | 0xd3 => take(b, pos, 9)?,
        // bin 8/16
        0xc4 | 0xd9 => take(b, pos, 2)?,
        // (0xc5 bin16 shares the layout), str 8/16
        0xc5 | 0xda => take(b, pos, 3)?,
        0xc6 => take(b, pos, 5)?,
        // str 32
        0xdb => take(b, pos, 5)?,
        // fixstr (marker only; the inline bytes are payload)
        0xa0..=0xbf => take(b, pos, 1)?,
        // fixarray
        0x90..=0x9f => take(b, pos, 1)?,
        // array16/32
        0xdc => take(b, pos, 3)?,
        0xdd => take(b, pos, 5)?,
        // fixmap
        0x80..=0x8f => take(b, pos, 1)?,
        // map16/32
        0xde => take(b, pos, 3)?,
        0xdf => take(b, pos, 5)?,
        _ => return None,
    };
    let end = match h {
        // fixstr: inline payload directly after the 1-byte marker
        0xa0..=0xbf => take(b, header_end, usize::from(h - 0xa0))?,
        0xc4 | 0xd9 => take(b, header_end, usize::from(b[pos + 1]))?,
        0xc5 | 0xda => take(b, header_end, usize::try_from(be_u16(b, pos + 1)?).ok()?)?,
        0xc6 | 0xdb => take(b, header_end, usize::try_from(be_u32(b, pos + 1)?).ok()?)?,
        0x90..=0x9f => skip_children(b, header_end, (h & 0x0f) as u64)?,
        0xdc => skip_children(b, header_end, be_u16(b, pos + 1)?)?,
        0xdd => skip_children(b, header_end, be_u32(b, pos + 1)?)?,
        0x80..=0x8f => skip_pairs(b, header_end, (h & 0x0f) as u64)?,
        0xde => skip_pairs(b, header_end, be_u16(b, pos + 1)?)?,
        0xdf => skip_pairs(b, header_end, be_u32(b, pos + 1)?)?,
        _ => header_end,
    };
    Some(Parsed {
        start: pos,
        header_end,
        end,
    })
}

/// Parsed collection header: element count and body start. Valid for the
/// array and map marker families only.
fn collection_header(b: &[u8], pos: usize) -> Option<(u64, usize)> {
    let p = parse_value(b, pos)?;
    let h = b[pos];
    let count = match h {
        0x80..=0x9f => (h & 0x0f) as u64,
        0xdc | 0xde => be_u16(b, pos + 1)?,
        0xdd | 0xdf => be_u32(b, pos + 1)?,
        _ => return None,
    };
    Some((count, p.header_end))
}

/// One parsed map member: key and value spans.
#[derive(Clone, Copy, Debug)]
struct Member {
    key: Parsed,
    value: Parsed,
}

/// All members of the map whose marker is at `map_pos`, in wire order.
fn map_members(b: &[u8], map_pos: usize) -> Option<Vec<Member>> {
    let (count, body) = collection_header(b, map_pos)?;
    let mut p = body;
    let mut out = Vec::new();
    for _ in 0..count {
        let key = parse_value(b, p)?;
        let value = parse_value(b, key.end)?;
        out.push(Member { key, value });
        p = value.end;
    }
    Some(out)
}

/// The member whose key is the string `key`, in the map at `map_pos`
/// (0 = the root map), parsed from the actual encoding.
fn find_member(b: &[u8], map_pos: usize, key: &str) -> Option<Member> {
    map_members(b, map_pos)?.into_iter().find(|m| {
        let h = b[m.key.start];
        (0xa0..=0xbf).contains(&h)
            && m.key.payload_width() == key.len()
            && &b[m.key.header_end..m.key.end] == key.as_bytes()
    })
}

/// Replace the byte range `[start, end)` of `b` with `replacement`.
fn replace_span(b: &[u8], start: usize, end: usize, replacement: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(b.len() - (end - start) + replacement.len());
    out.extend_from_slice(&b[..start]);
    out.extend_from_slice(replacement);
    out.extend_from_slice(&b[end..]);
    out
}

/// Replace only the header bytes of a parsed element, keeping its payload
/// (used for count/length inflation where the body must stay untouched).
fn replace_header(b: &[u8], p: Parsed, header: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(b.len() - p.header_width() + header.len());
    out.extend_from_slice(&b[..p.start]);
    out.extend_from_slice(header);
    out.extend_from_slice(&b[p.header_end..]);
    out
}

/// Replace only the header bytes of a parsed element and TRUNCATE the
/// buffer at that element's actual end: output is `bytes[..p.start]` +
/// `header` + `bytes[p.header_end..p.end]`; every later byte (any outer
/// collection's remaining members or enclosing suffix) is dropped.
/// This is the safe builder for count-inflation probes: the mutated
/// buffer contains exactly the declared collection with its real encoded
/// children and nothing else, so a declared count one above the actual
/// child count genuinely reaches a shortage before any later sibling of
/// an enclosing map can be borrowed. All capacity arithmetic is checked;
/// any malformed span yields `None`.
fn replace_header_truncated_at_element_end(b: &[u8], p: Parsed, header: &[u8]) -> Option<Vec<u8>> {
    if p.header_end < p.start || p.end < p.header_end || p.end > b.len() {
        return None;
    }
    let cap = p
        .start
        .checked_add(header.len())?
        .checked_add(p.end.checked_sub(p.header_end)?)?;
    let mut out = Vec::with_capacity(cap);
    out.extend_from_slice(&b[..p.start]);
    out.extend_from_slice(header);
    out.extend_from_slice(&b[p.header_end..p.end]);
    Some(out)
}

/// Checked big-endian u32 array32 header bytes (a format token, not an
/// offset: the position it lands at is always parser-derived).
fn array32_header(count: u32) -> [u8; 5] {
    let mut out = [0xdd, 0, 0, 0, 0];
    out[1..].copy_from_slice(&count.to_be_bytes());
    out
}

/// Checked big-endian u32 str32 header bytes (format token).
fn str32_header(len: u32) -> [u8; 5] {
    let mut out = [0xdb, 0, 0, 0, 0];
    out[1..].copy_from_slice(&len.to_be_bytes());
    out
}

/// Adjust a fixmap/fixarray marker's declared count by `delta` (checked:
/// the result must stay in the fix family's 0..=15 range).
fn bump_fix_count(marker: u8, delta: i32) -> Option<u8> {
    let base = if (0x80..=0x8f).contains(&marker) {
        0x80
    } else if (0x90..=0x9f).contains(&marker) {
        0x90
    } else {
        return None;
    };
    let count = i32::from(marker - base) + delta;
    if (0..=15).contains(&count) {
        u8::try_from(count).ok().map(|c| base + c)
    } else {
        None
    }
}

fn seed() -> Validation {
    let mut v = Validation::accept();
    v.field_error(HOSTILE_REPO, &hpath(&["address"]), RULE_FAULT);
    v.error(WireFaultCode::Validation);
    v.stop();
    v
}

fn canonical() -> Vec<u8> {
    validation_to_query_value(&seed(), HOSTILE_REPO, &spell_hostile)
        .expect("encode")
        .to_bytes()
        .expect("encode")
        .to_vec()
}

/// Decode `bytes` under the watchdog and require the strict full-
/// consumption expectation: the MessagePack layer must refuse trailing
/// bytes (`QueryValue::from_bytes` is strict).
fn require_msgpack_refusal(bytes: Vec<u8>) -> Result<(), String> {
    match QueryValue::from_bytes(&bytes) {
        Err(_) => Ok(()),
        Ok(_) => Err(format!(
            "STRICTNESS VIOLATION: the MessagePack decoder accepted input with \
             trailing bytes (QueryValue::from_bytes, \
             shamir-types/src/types/value.rs); input_hex={}",
            hex_prefix(&bytes)
        )),
    }
}

/// CONTROL (not hostile): the parser itself must correctly walk the
/// unmodified canonical producer encoding. All positions, widths, counts
/// and markers below are derived from the parser — there are no hard-coded
/// offsets anywhere in this file.
#[test]
fn control_parser_walks_canonical_encoding() {
    let bytes = canonical();
    let root = parse_value(&bytes, 0).expect("parser must parse the canonical root");
    assert_eq!(root.start, 0, "root starts at offset 0");
    assert_eq!(root.end, bytes.len(), "parser must consume the whole input");

    let (root_count, _) = collection_header(&bytes, 0).expect("root is a map");
    assert_eq!(root_count, 2, "canonical root declares 2 members");
    assert_eq!(root.header_width(), 1, "canonical root is a fixmap");
    assert_eq!(bytes[0] & 0xf0, 0x80, "root marker is in the fixmap family");

    let errors = find_member(&bytes, 0, "errors").expect("root has an \"errors\" member");
    assert_eq!(
        bytes[errors.key.start] & 0xe0,
        0xa0,
        "\"errors\" key is a fixstr"
    );
    assert_eq!(
        errors.key.header_width(),
        1,
        "fixstr key header is the 1-byte marker; name bytes are payload"
    );
    assert_eq!(
        &bytes[errors.key.header_end..errors.key.end],
        b"errors",
        "key payload is the member name"
    );

    let (err_count, err_body) =
        collection_header(&bytes, errors.value.start).expect("errors value is an array");
    assert_eq!(err_count, 2, "canonical errors array declares 2 items");
    assert_eq!(
        bytes[errors.value.start], 0x92,
        "canonical errors value is a fixarray-2"
    );

    let first = parse_value(&bytes, err_body).expect("first error item parses");
    assert_eq!(first.start, err_body, "first item begins at the array body");
    assert_eq!(bytes[first.start], 0x82, "first error item is a fixmap-2");
    let (item_count, _) = collection_header(&bytes, first.start).expect("error item is a map");
    assert_eq!(item_count, 2, "first error item declares code + field");

    let stop = find_member(&bytes, 0, "stop").expect("root has a \"stop\" member");
    assert_eq!(
        bytes[stop.key.start] & 0xe0,
        0xa0,
        "\"stop\" key is a fixstr"
    );
    assert_eq!(
        &bytes[stop.key.header_end..stop.key.end],
        b"stop",
        "key payload is the member name"
    );
    assert_eq!(
        bytes[stop.value.start], 0xc3,
        "canonical stop value is true"
    );
    assert_eq!(stop.value.header_width(), 1, "bool header is 1 byte");
    assert_eq!(stop.value.end, root.end, "stop is the final root member");
}

/// Huge declared errors-array counts (array32 header spliced over the
/// real parsed errors value, content untouched): the parsed actual
/// count plus one, 100_000, 2^24 and `u32::MAX`. The deserializer
/// reserves at most `min(count, 4096)` initially (`SANE_PREALLOC_CAP`,
/// value.rs:115-120); 4096 is only the initial reserve cap, not a
/// measured memory bound. With
/// too few elements present this must be a typed error, never an
/// accepted value.
#[test]
fn huge_declared_errors_array_count_is_typed_error() {
    let bytes = canonical();
    let errors = find_member(&bytes, 0, "errors").expect("errors value header");
    assert_eq!(
        bytes[errors.value.start], 0x92,
        "errors value is a fixarray-2"
    );
    let (actual_count, _) =
        collection_header(&bytes, errors.value.start).expect("errors value is an array");
    let actual_plus_one = u32::try_from(actual_count)
        .ok()
        .and_then(|c| c.checked_add(1))
        .expect("actual count + 1 fits in u32");
    for count in [actual_plus_one, 100_000u32, 0x0100_0000, u32::MAX] {
        // Truncated at the errors array's parsed end: the buffer holds the
        // declared array with its real children and NOTHING after it, so
        // count = actual + 1 reaches a genuine child shortage before any
        // later outer map member (e.g. "stop") could be borrowed.
        let m =
            replace_header_truncated_at_element_end(&bytes, errors.value, &array32_header(count))
                .expect("parsed spans within buffer");
        let ctx = CaseCtx::at_offset(format!("huge_array_count_{count}"), &m, errors.value.start);
        guard_case(ctx, move || {
            let (res, report) = measure_peak_allocation(|| QueryValue::from_bytes(&m));
            assert!(res.is_err(), "huge declared array count was accepted");
            // The mutated buffer ends right after the (under-filled)
            // array's real payload, so the decoder errors before any
            // container can grow: the largest measured request is
            // compared only with the source-derived capped initial Vec
            // reserve, 4096 * size_of::<QueryValue>(). This is a source
            // constant, not a measured cap; no threshold is asserted on
            // the count.
            let ceiling = prealloc_ceiling_bytes();
            eprintln!("errors-array count {count} measured {report:?} vs ceiling {ceiling}");
            assert!(
                report.max_request_bytes <= ceiling,
                "count {count}: measured max allocator request {report:?} \
                 exceeds the source-derived initial-reserve ceiling {ceiling}"
            );
            Ok(())
        });
    }
}

/// Field-path count inflation: the same declared-count amplification
/// applied to the nested `field` string array inside the FIRST parsed
/// error item (array32 header over the parsed field value, payload
/// untouched): the parsed actual count plus one, 100_000, 2^24 and
/// `u32::MAX`. The field path decodes with
/// `Vec::with_capacity(parts.len())` (decode.rs:104-110) from the declared
/// length; with too few elements this must be a typed error.
#[test]
fn huge_declared_field_array_count_is_typed_error() {
    let bytes = canonical();
    let errors = find_member(&bytes, 0, "errors").expect("errors member");
    let (_, err_body) = collection_header(&bytes, errors.value.start).expect("errors array");
    let first = parse_value(&bytes, err_body).expect("first error item");
    let field = find_member(&bytes, first.start, "field").expect("field member in error item");
    let (fcount, _) =
        collection_header(&bytes, field.value.start).expect("field value is an array");
    assert_eq!(fcount, 1, "canonical field path has one part");
    let fcount_plus_one = u32::try_from(fcount)
        .ok()
        .and_then(|c| c.checked_add(1))
        .expect("actual field count + 1 fits in u32");
    for count in [fcount_plus_one, 100_000u32, 0x0100_0000, u32::MAX] {
        // Same truncation-at-parsed-end rationale as the errors-array
        // probe: no later sibling can be borrowed before the shortage.
        let m =
            replace_header_truncated_at_element_end(&bytes, field.value, &array32_header(count))
                .expect("parsed spans within buffer");
        let ctx = CaseCtx::at_offset(format!("huge_field_count_{count}"), &m, field.value.start);
        guard_case(ctx, move || {
            let (res, report) = measure_peak_allocation(|| QueryValue::from_bytes(&m));
            assert!(res.is_err(), "huge declared field array count was accepted");
            // Same justification as the errors-array probe: the buffer
            // ends before it can grow, so only the source-derived capped
            // initial Vec reserve (4096 * size_of::<QueryValue>()) is
            // asserted; the count is reported, never thresholded.
            let ceiling = prealloc_ceiling_bytes();
            eprintln!(
                "field-path count {count} measured {report:?} vs ceiling {ceiling}, requests {}",
                report.request_count
            );
            assert!(
                report.max_request_bytes <= ceiling,
                "count {count}: measured max allocator request {report:?} \
                 exceeds the source-derived initial-reserve ceiling {ceiling}"
            );
            Ok(())
        });
    }
}

/// CONTROL (not hostile, producer-derived): one ordinary canonical seed
/// decode, measured with the counting allocator. The report (maximum
/// single request + request count) is printed so any other measured
/// allocator requests are explicit; the only assertion is the
/// source-derived initial-reserve ceiling. No threshold is asserted on
/// the request count or any cumulative figure.
#[test]
fn ordinary_seed_decode_allocation_control() {
    let bytes = canonical();
    guard_case(
        CaseCtx::new("ordinary_seed_decode_allocation_control", &bytes),
        move || {
            let (res, report) = measure_peak_allocation(|| QueryValue::from_bytes(&bytes));
            assert!(res.is_ok(), "producer seed must decode");
            let ceiling = prealloc_ceiling_bytes();
            eprintln!("ordinary-seed control measured {report:?} vs ceiling {ceiling}");
            assert!(
                report.max_request_bytes <= ceiling,
                "ordinary seed decode max request {report:?} exceeds the \
                 source-derived initial-reserve ceiling {ceiling}"
            );
            Ok(())
        },
    );
}

/// Huge declared string byte-lengths (str32 header spliced over the
/// parsed first error's "code" value header, buffer truncated at the
/// element's parsed end): one greater than the payload bytes actually
/// retained from the parsed header end to the element end, 2^31-1 and
/// `u32::MAX`. The deserializer has no byte-length cap in its source
/// beyond the initial reserve cap (4096 is only the initial reserve
/// cap, not a measured memory bound); with the content truncated this
/// must be a typed error, never an accepted value.
#[test]
fn huge_declared_string_length_is_typed_error() {
    let bytes = canonical();
    let errors = find_member(&bytes, 0, "errors").expect("errors member");
    let (_, err_body) = collection_header(&bytes, errors.value.start).expect("errors array");
    let first = parse_value(&bytes, err_body).expect("first error item");
    let code = find_member(&bytes, first.start, "code").expect("code member in error item");
    assert!(
        (0xa0..=0xbf).contains(&bytes[code.value.start]),
        "canonical code value is a fixstr"
    );
    let avail = code
        .value
        .end
        .checked_sub(code.value.header_end)
        .expect("header end within element");
    let one_over_avail = u32::try_from(avail)
        .ok()
        .and_then(|a| a.checked_add(1))
        .expect("available + 1 fits in u32");
    for len in [one_over_avail, 0x7fff_ffffu32, u32::MAX] {
        // Truncated at the parsed string element's end: the declared
        // length exceeds the retained payload bytes, so the refusal is
        // a genuine length shortage, never borrowed trailing siblings.
        let m = replace_header_truncated_at_element_end(&bytes, code.value, &str32_header(len))
            .expect("parsed spans within buffer");
        let ctx = CaseCtx::at_offset(format!("huge_str_len_{len}"), &m, code.value.start);
        guard_case(ctx, move || {
            if QueryValue::from_bytes(&m).is_ok() {
                return Err("huge declared string length was accepted".to_string());
            }
            Ok(())
        });
    }
}

/// Strict full consumption: one byte sequence appended to the otherwise
/// complete canonical encoding must be REFUSED by the MessagePack layer
/// (`QueryValue::from_bytes`, shamir-types/src/types/value.rs). Generic
/// trailer fuzzing elsewhere accepts stable-accepted outcomes, so it
/// cannot flag ignored trailing bytes; this test does. The trailing data
/// is a complete standalone nil element, serialized with the real crate
/// producer.
#[test]
fn msgpack_trailing_bytes_are_refused() {
    let bytes = canonical();
    let trailer = QueryValue::Null.to_bytes().expect("serialize trailing nil");
    let mut m = bytes.clone();
    m.extend_from_slice(&trailer);
    let ctx = CaseCtx::at_offset("trailing_bytes", &m, bytes.len());
    guard_case(ctx, move || require_msgpack_refusal(m))
}

/// Strict duplicate-key refusal: a duplicated root member, built by
/// parsing and copying the real encoded "stop" member pair (never
/// handwritten), must be REFUSED at the MessagePack layer
/// (`QueryValue::from_bytes`, shamir-types/src/types/value.rs) before the
/// root map projection (`decode.rs`) can collapse or override it.
#[test]
fn duplicate_root_member_is_refused() {
    let bytes = canonical();
    let stop = find_member(&bytes, 0, "stop").expect("parsed stop member pair");
    let end = stop.value.end;
    let pair = bytes[stop.key.start..end].to_vec();
    let root = parse_value(&bytes, 0).expect("parsed root header");
    let root_marker = *bytes.get(root.start).expect("root marker from parsed span");
    let bumped = bump_fix_count(root_marker, 1).expect("root is a fixmap within fix range");
    let mut m = replace_header(&bytes, root, &[bumped]);
    m.extend_from_slice(&pair); // declare three members: errors, stop, stop(copy)
    let ctx = CaseCtx::at_offset("duplicate_member", &m, end);
    let canonical_bytes = bytes;
    guard_case(ctx, move || {
        let dup_qv = match QueryValue::from_bytes(&m) {
            Err(_) => return Ok(()), // duplicate refused at the msgpack layer
            Ok(qv) => qv,
        };
        let dup = match decode_validation_result(&dup_qv, HOSTILE_REPO, &resolve_hostile) {
            Err(_) => return Ok(()), // duplicate refused at the validator layer
            Ok(outcome) => outcome,
        };
        let canon_qv = QueryValue::from_bytes(&canonical_bytes)
            .map_err(|e| format!("canonical bytes failed to decode: {e}"))?;
        let canon = decode_validation_result(&canon_qv, HOSTILE_REPO, &resolve_hostile)
            .map_err(|e| format!("canonical value failed to decode: {e}"))?;
        if dup.errors == canon.errors && dup.stop == canon.stop {
            Err(
                "duplicated root member ACCEPTED with the same decoded value as \
                 the canonical encoding — duplicate keys silently collapse in \
                 QueryValue::from_bytes (shamir-types/src/types/value.rs) / \
                 root projection (decode.rs:49-68)"
                    .to_string(),
            )
        } else {
            Err(
                "duplicated root member accepted but decoded DIFFERENTLY from \
                 the canonical encoding — override/collapse behaviour at \
                 QueryValue::from_bytes (value.rs) / decode.rs:49-68"
                    .to_string(),
            )
        }
    })
}

/// Deleting the last declared root member removes the PARSED "stop"
/// member's whole byte span (key + value) and reduces the root map count
/// by one. Accepted, with stop defaulting to false (`decode.rs:61-64`)
/// and errors preserved. The mutated input must remain valid MessagePack
/// on its own — no reliance on trailing-byte leniency.
#[test]
fn dropped_root_member_leaves_errors_and_default_stop() {
    let bytes = canonical();
    let stop = find_member(&bytes, 0, "stop").expect("parsed stop member pair");
    let (start, end) = (stop.key.start, stop.value.end);
    let root = parse_value(&bytes, 0).expect("parsed root header");
    let root_marker = *bytes.get(root.start).expect("root marker from parsed span");
    let reduced = bump_fix_count(root_marker, -1).expect("root is a fixmap within fix range");
    let header_reduced = replace_header(&bytes, root, &[reduced]);
    let m = replace_span(&header_reduced, start, end, &[]);
    assert_eq!(m[0], reduced, "root map count reduced by one");
    assert_eq!(
        parse_value(&m, 0).map(|p| p.end),
        Some(m.len()),
        "mutated input is complete MessagePack with no trailing bytes"
    );
    let expected = seed().errors;
    guard_case(
        CaseCtx::at_offset("dropped_root_member", &m, start),
        move || {
            let qv = QueryValue::from_bytes(&m)
                .map_err(|e| format!("dropped-member input must stay valid msgpack: {e}"))?;
            let out = decode_validation_result(&qv, HOSTILE_REPO, &resolve_hostile)
                .map_err(|e| format!("dropped-member value must decode: {e}"))?;
            if out.stop {
                return Err("dropped stop must default to false".to_string());
            }
            if out.errors != expected {
                return Err("errors must be preserved".to_string());
            }
            Ok(())
        },
    );
}

/// Declaring an extra root member without providing it must be a typed
/// decoder error, never an accepted value. The count bump is derived from
/// the parsed root header.
#[test]
fn extra_declared_root_member_is_typed_error() {
    let bytes = canonical();
    let root = parse_value(&bytes, 0).expect("parsed root header");
    let bumped = bump_fix_count(bytes[root.start], 1).expect("root is a fixmap within fix range");
    let m = replace_header(&bytes, root, &[bumped]);
    let ctx = CaseCtx::at_offset("extra_declared_member", &m, root.start);
    guard_case(ctx, move || {
        if QueryValue::from_bytes(&m).is_ok() {
            return Err("extra declared member was accepted".to_string());
        }
        Ok(())
    });
}

/// Renaming "stop" to an unknown member: accepted, stop defaults to
/// false, errors preserved (unknown members are ignored). The rewritten
/// byte is derived from the parsed key span's last byte, not an offset.
#[test]
fn unknown_root_member_is_ignored() {
    let bytes = canonical();
    let stop = find_member(&bytes, 0, "stop").expect("parsed stop key");
    let last = stop.key.end - 1;
    assert_eq!(bytes[last], b'p', "last byte of the parsed stop key");
    let mut m = bytes.clone();
    m[last] = b'q';
    let expected = seed().errors;
    guard_case(
        CaseCtx::at_offset("unknown_root_member", &m, last),
        move || {
            let qv = QueryValue::from_bytes(&m)
                .map_err(|e| format!("renamed key must stay valid msgpack: {e}"))?;
            let out = decode_validation_result(&qv, HOSTILE_REPO, &resolve_hostile)
                .map_err(|e| format!("renamed-key value must decode: {e}"))?;
            if out.stop {
                return Err("renamed stop must default to false".to_string());
            }
            if out.errors != expected {
                return Err("errors must be preserved after rename".to_string());
            }
            Ok(())
        },
    );
}

/// Type substitutions on the parsed "stop" value SPAN: the whole value is
/// replaced with a coherent scalar MessagePack element (still valid
/// MessagePack), and the validator decoder must reject non-bool stop
/// values with exactly `ValidatorDecodeError::BadStopType`
/// (`decode.rs:61-65`).
#[test]
fn stop_type_substitutions_are_rejected() {
    let bytes = canonical();
    let stop = find_member(&bytes, 0, "stop").expect("stop value offset");
    // Wrong-kind replacements are coherent scalar values serialized with
    // the real crate producer (`QueryValue::to_bytes`), never hand-
    // authored bytes: an int or nil is a non-bool stop value.
    for (replacement, what) in [(QueryValue::Int(1), "int"), (QueryValue::Null, "nil")] {
        let m = replace_span(
            &bytes,
            stop.value.start,
            stop.value.end,
            &replacement.to_bytes().expect("serialize stop replacement"),
        );
        let ctx = CaseCtx::at_offset(format!("stop_subst_{what}"), &m, stop.value.start);
        guard_case(ctx, move || {
            let qv = match QueryValue::from_bytes(&m) {
                Ok(qv) => qv,
                Err(e) => return Err(format!("{what} substitution broke msgpack: {e}")),
            };
            match decode_validation_result(&qv, HOSTILE_REPO, &resolve_hostile) {
                Err(ValidatorDecodeError::BadStopType) => Ok(()),
                Err(e) => Err(format!(
                    "{what} stop substitution: expected BadStopType, got {e}"
                )),
                Ok(_) => Err(format!("{what} stop value was accepted")),
            }
        });
    }
}

/// Type substitutions on the parsed "errors" value SPAN: the whole value
/// is replaced with a coherent scalar MessagePack element (an int,
/// nil, or a complete str — all valid MessagePack on their own),
/// rejected with exactly `ValidatorDecodeError::UnexpectedRootType`
/// (`decode.rs:54-57`).
#[test]
fn errors_type_substitutions_are_rejected() {
    let bytes = canonical();
    let errors = find_member(&bytes, 0, "errors").expect("errors value offset");
    // Wrong-kind replacements are coherent scalar values serialized with
    // the real crate producer (`QueryValue::to_bytes`), never hand-
    // authored bytes: each is a non-array root value.
    for (replacement, what) in [
        (QueryValue::Int(1), "int"),
        (QueryValue::Null, "nil"),
        (QueryValue::Str("one".to_string()), "str"),
    ] {
        let m = replace_span(
            &bytes,
            errors.value.start,
            errors.value.end,
            &replacement
                .to_bytes()
                .expect("serialize errors replacement"),
        );
        let ctx = CaseCtx::at_offset(format!("errors_subst_{what}"), &m, errors.value.start);
        guard_case(ctx, move || {
            let qv = match QueryValue::from_bytes(&m) {
                Ok(qv) => qv,
                Err(e) => return Err(format!("{what} substitution broke msgpack: {e}")),
            };
            match decode_validation_result(&qv, HOSTILE_REPO, &resolve_hostile) {
                Err(ValidatorDecodeError::UnexpectedRootType) => Ok(()),
                Err(e) => Err(format!(
                    "{what} errors substitution: expected UnexpectedRootType, got {e}"
                )),
                Ok(_) => Err(format!("{what} errors value was accepted")),
            }
        });
    }
}
