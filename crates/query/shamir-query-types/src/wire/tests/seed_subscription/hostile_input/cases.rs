//! Hostile case generators. Every frame is DERIVED: from a seed, a
//! MessagePack format marker constant, or the fixed-seed xorshift PRNG.
//! No hand-typed frame hex.
//!
//! Header inflation is HEADER-AWARE: a real recursive MessagePack structure
//! walk (markers, length/count fields, nesting, depth-bounded) collects the
//! actual header byte ranges of a seed, and rewrites touch ONLY those
//! header bytes — raw payload bytes are never scanned or interpreted as
//! markers.
use shamir_collections::{new_set, TSet};

use super::prng::Xorshift;
use super::runner::Case;

// MessagePack format constants (named spec markers, not fixture bytes).
const NIL: u8 = 0xc0;
const FIXARRAY1: u8 = 0x91;
const FIXMAP1: u8 = 0x81;
const MAP16: u8 = 0xde;
const MAP32: u8 = 0xdf;

fn case(name: impl Into<String>, bytes: Vec<u8>) -> Case {
    Case {
        name: name.into(),
        bytes,
        offset: None,
        byte: None,
    }
}

/// Every proper prefix of the seed INCLUDING the empty prefix.
pub(crate) fn prefix_cases(prefix: &str, seed: &[u8]) -> Vec<Case> {
    let mut out = vec![case(format!("{prefix}/prefix/empty"), Vec::new())];
    out.extend((1..seed.len()).map(|n| case(format!("{prefix}/prefix/{n}"), seed[..n].to_vec())));
    out
}

/// Single-byte replacement strobe.
const STROBE: [u8; 4] = [0x00, 0x7f, 0x80, 0xff];

/// Replace the byte at every offset (stride above 512-byte seeds) with
/// 00 / 7f / 80 / ff.
pub(crate) fn replacement_cases(prefix: &str, seed: &[u8]) -> Vec<Case> {
    let stride = if seed.len() <= 512 {
        1
    } else {
        seed.len() / 512 + 1
    };
    let mut out = Vec::new();
    for offset in (0..seed.len()).step_by(stride) {
        for &strobe in &STROBE {
            let mut bytes = seed.to_vec();
            bytes[offset] = strobe;
            out.push(Case {
                name: format!("{prefix}/replace/{offset}/{strobe:02x}"),
                bytes,
                offset: Some(offset),
                byte: Some(strobe),
            });
        }
    }
    out
}

/// One real MessagePack header region found by the structural walk.
#[derive(Clone, Copy)]
struct Header {
    /// Byte offset of the marker.
    offset: usize,
    marker: u8,
    /// Byte width of the explicit length/count field (0 for fixed-form
    /// markers, whose count lives in the marker itself).
    width: usize,
    /// Semantic maximum of the count/length this header can express
    /// (31 for fixstr, 15 for fixarray/fixmap, `2^(8·width)-1` for the
    /// widened forms).
    max: u64,
}

/// Node visit budget for the structural walk (bounded work per seed).
const WALK_BUDGET: usize = 8_192;

/// Bytes following the marker for fixed-size scalar/payload markers
/// (floats, typed ints, fixed ext).
fn scalar_skip(marker: u8) -> Option<usize> {
    match marker {
        0xca => Some(4),        // f32
        0xcb => Some(8),        // f64
        0xcc | 0xd0 => Some(1), // u8 / i8
        0xcd | 0xd1 => Some(2), // u16 / i16
        0xce | 0xd2 => Some(4), // u32 / i32
        0xcf | 0xd3 => Some(8), // u64 / i64
        0xd4 => Some(2),        // fixext1  (1 type byte + 1 payload byte)
        0xd5 => Some(3),        // fixext2  (1 type byte + 2 payload bytes)
        0xd6 => Some(5),        // fixext4  (1 type byte + 4 payload bytes)
        0xd7 => Some(9),        // fixext8  (1 type byte + 8 payload bytes)
        0xd8 => Some(17),       // fixext16 (1 type byte + 16 payload bytes)
        _ => None,
    }
}

/// Explicit-width (widened) header forms: byte width of the length/count
/// field and whether the marker opens a container (arrays/maps recurse;
/// str/bin/ext carry opaque payload, ext with one extra type byte).
fn widened_form(marker: u8) -> Option<(usize, bool)> {
    match marker {
        0xc4 | 0xd9 => Some((1, false)), // bin8 / str8
        0xc5 | 0xda => Some((2, false)), // bin16 / str16
        0xc6 | 0xdb => Some((4, false)), // bin32 / str32
        0xc7 => Some((1, false)),        // ext8
        0xc8 => Some((2, false)),        // ext16
        0xc9 => Some((4, false)),        // ext32
        0xdc => Some((2, true)),         // array16
        0xdd => Some((4, true)),         // array32
        0xde => Some((2, true)),         // map16
        0xdf => Some((4, true)),         // map32
        _ => None,
    }
}

fn be_len(bytes: &[u8], start: usize, width: usize) -> Option<u64> {
    let end = start.checked_add(width)?;
    if end > bytes.len() {
        return None;
    }
    let mut v = 0u64;
    for &b in &bytes[start..end] {
        v = (v << 8) | u64::from(b);
    }
    Some(v)
}

/// Recursively walk one MessagePack value; returns the position after it.
/// EVERY marker class is handled (all scalars/payload are skipped with
/// checked bounds); only genuine variable count/length header regions are
/// recorded for mutation. A parse failure returns `None` and stops that
/// subtree; headers recorded before the failure are genuine.
fn walk_value(
    bytes: &[u8],
    pos: usize,
    depth: usize,
    budget: &mut usize,
    out: &mut Vec<Header>,
) -> Option<usize> {
    if *budget == 0 || depth > crate::wire::preflight::raw_cursor::MAX_RAW_WIRE_DEPTH {
        return None;
    }
    *budget -= 1;
    let marker = *bytes.get(pos)?;
    match marker {
        // Positive / negative fixint.
        0x00..=0x7f | 0xe0..=0xff => Some(pos + 1),
        // nil / false / true.
        0xc0 | 0xc2 | 0xc3 => Some(pos + 1),
        // Fixed str: count lives in the marker; the semantic maximum the
        // format can express is 31 regardless of this marker's count.
        0xa0..=0xbf => {
            let count = u64::from(marker & 0x1f);
            out.push(Header {
                offset: pos,
                marker,
                width: 0,
                max: 31,
            });
            be_len_has(bytes, pos + 1, count as usize)
        }
        // Fixed array / map: count lives in the marker; the semantic
        // maximum the format can express is 15 regardless of this marker's
        // count.
        0x80..=0x9f => {
            let count = u64::from(marker & 0x0f);
            out.push(Header {
                offset: pos,
                marker,
                width: 0,
                max: 15,
            });
            let children = if (0x80..=0x8f).contains(&marker) {
                2 * count as usize
            } else {
                count as usize
            };
            walk_children(bytes, pos + 1, children, depth, budget, out)
        }
        // Fixed-size scalars and fixed ext payloads.
        _ if scalar_skip(marker).is_some() => {
            let skip = scalar_skip(marker)?;
            be_len_has(bytes, pos + 1, skip)
        }
        // Widened header forms.
        _ => {
            let (width, container) = widened_form(marker)?;
            let len = be_len(bytes, pos + 1, width)?;
            out.push(Header {
                offset: pos,
                marker,
                width,
                max: (1u64 << (8 * width)).saturating_sub(1),
            });
            let after_len = pos + 1 + width;
            if container {
                let count = usize::try_from(len).unwrap_or(usize::MAX);
                let children = if (0xde..=0xdf).contains(&marker) {
                    count.saturating_mul(2)
                } else {
                    count
                };
                walk_children(bytes, after_len, children, depth, budget, out)
            } else {
                // ext forms carry one extra type byte after the length field.
                let extra = usize::from((0xc7..=0xc9).contains(&marker));
                let len = usize::try_from(len).unwrap_or(usize::MAX);
                let end = after_len.checked_add(len)?.checked_add(extra)?;
                (end <= bytes.len()).then_some(end)
            }
        }
    }
}

/// Payload-length check helper.
fn be_len_has(bytes: &[u8], start: usize, len: usize) -> Option<usize> {
    start.checked_add(len).filter(|&end| end <= bytes.len())
}

/// Recursively walk `count` sibling values starting at `pos`.
fn walk_children(
    bytes: &[u8],
    mut pos: usize,
    count: usize,
    depth: usize,
    budget: &mut usize,
    out: &mut Vec<Header>,
) -> Option<usize> {
    if count > WALK_BUDGET {
        return None;
    }
    for _ in 0..count {
        pos = walk_value(bytes, pos, depth + 1, budget, out)?;
    }
    Some(pos)
}

/// All real headers of a seed, structural walk bounded.
fn collect_headers(seed: &[u8]) -> Vec<Header> {
    let mut out = Vec::new();
    let mut budget = WALK_BUDGET;
    let _ = walk_value(seed, 0, 1, &mut budget, &mut out);
    out
}

/// Encode one count/length value for a header kind: fixed forms keep the
/// count in the marker (fixstr ≤ 31, fixarray/fixmap ≤ 15); values beyond
/// the fixed maximum move to the smallest widened form whose field fits,
/// and a value beyond every supported width is truncated to the widest
/// (MessagePack has no 64-bit length field).
fn encode_count(marker: u8, value: u64) -> Option<Vec<u8>> {
    let fixed_base = match marker {
        0xa0..=0xbf => Some(0xa0),
        0x90..=0x9f => Some(0x90),
        0x80..=0x8f => Some(0x80),
        _ => None,
    };
    if let Some(base) = fixed_base {
        let fixed_max = match base {
            0xa0 => 31,
            _ => 15,
        };
        if value <= fixed_max {
            return Some(vec![base + value as u8]);
        }
    }
    let ladder: &[(u8, usize)] = match marker {
        0xa0..=0xbf | 0xd9 | 0xda | 0xdb => &[(0xd9, 1), (0xda, 2), (0xdb, 4)], // str
        0x90..=0x9f | 0xdc | 0xdd => &[(0xdc, 2), (0xdd, 4)],                   // array
        0x80..=0x8f | 0xde | 0xdf => &[(0xde, 2), (0xdf, 4)],                   // map
        0xc4..=0xc6 => &[(0xc4, 1), (0xc5, 2), (0xc6, 4)],                      // bin
        0xc7..=0xc9 => &[(0xc7, 1), (0xc8, 2), (0xc9, 4)],                      // ext
        _ => return None,
    };
    for &(widen_marker, width) in ladder {
        if width >= 8 || value < (1u64 << (8 * width)) {
            let mut header = vec![widen_marker];
            header.extend_from_slice(&value.to_be_bytes()[8 - width..]);
            return Some(header);
        }
    }
    // Beyond every supported width: truncate to the widest.
    let &(widen_marker, width) = ladder.last()?;
    let mut header = vec![widen_marker];
    header.extend_from_slice(&value.to_be_bytes()[8 - width..]);
    Some(header)
}

/// Rewrite ONLY the actual header bytes of every real header found in the
/// seed, to: 0, the header's SEMANTIC maximum (31 for fixstr, 15 for
/// fixarray/fixmap, the field-width maximum for widened forms), one above
/// that maximum (through the real wider header form where meaningful),
/// `u32::MAX`, and `u64::MAX` truncated to the widest supported width.
/// MessagePack has no 64-bit length field, so the u64 value is expressed by
/// truncation and duplicate frames are dropped. Payload bytes are never
/// scanned for marker values.
pub(crate) fn inflated_length_cases(prefix: &str, seed: &[u8]) -> Vec<Case> {
    let mut out = Vec::new();
    let mut seen: TSet<Vec<u8>> = new_set();
    for header in collect_headers(seed) {
        let header_end = header.offset + 1 + header.width;
        if header_end > seed.len() {
            continue;
        }
        let mut values = vec![
            0u64,
            header.max,
            header.max.saturating_add(1),
            u32::MAX as u64,
            u64::MAX,
        ];
        // Array/map headers also cross the QueryValue visitor's
        // per-container pre-allocation clamp boundary
        // (`SANE_PREALLOC_CAP = 4096`,
        // crates/foundation/shamir-types/src/types/value.rs): add the cap
        // and one above it — the one-above-applicable-documented-cap values
        // that only make sense for collection counts.
        if is_collection_marker(header.marker) {
            values.push(SANE_PREALLOC_CAP);
            values.push(SANE_PREALLOC_CAP + 1);
            values.sort_unstable();
        }
        values.dedup();
        for value in values {
            let Some(new_header) = encode_count(header.marker, value) else {
                continue;
            };
            let mut frame = Vec::with_capacity(seed.len() + new_header.len());
            frame.extend_from_slice(&seed[..header.offset]);
            frame.extend_from_slice(&new_header);
            frame.extend_from_slice(&seed[header_end..]);
            if seen.insert(frame.clone()) {
                out.push(Case {
                    name: format!(
                        "{prefix}/len/{}/{}",
                        header.offset,
                        hex_tag(header.marker, value)
                    ),
                    bytes: frame,
                    offset: Some(header.offset),
                    byte: Some(header.marker),
                });
            }
        }
    }
    out
}

/// True for markers whose header expresses an element/pair COUNT: fixed
/// array/fixmap forms and the widened array/map forms.
fn is_collection_marker(marker: u8) -> bool {
    matches!(marker, 0x80..=0x9f | 0xdc..=0xdf)
}

/// The QueryValue visitor's per-container pre-allocation clamp
/// (`crates/foundation/shamir-types/src/types/value.rs:115-120`); NOT a
/// total byte-size cap.
const SANE_PREALLOC_CAP: u64 = 4096;

/// Compact case-name tag for the rewritten header value.
fn hex_tag(marker: u8, value: u64) -> String {
    format!("{marker:02x}-{value:#x}")
}

/// Valid seed plus a trailing nil: the strict decoder must reject trailing
/// bytes, never accept-and-drop.
pub(crate) fn trailing_cases(prefix: &str, seed: &[u8]) -> Vec<Case> {
    let mut bytes = seed.to_vec();
    bytes.push(NIL);
    vec![case(format!("{prefix}/trailing-nil"), bytes)]
}

/// Pseudo-random byte strings from the fixed-seed xorshift generator.
pub(crate) const RANDOM_CASE_COUNT: usize = 96;

pub(crate) fn random_cases() -> Vec<Case> {
    let mut rng = Xorshift::new(0x243F_6A88_85A3_08D3);
    (0..RANDOM_CASE_COUNT)
        .map(|n| {
            let len = 1 + rng.next_range(256);
            let bytes = (0..len).map(|_| rng.next_byte()).collect();
            case(format!("random/{n}/len{len}"), bytes)
        })
        .collect()
}

/// Single-byte diagnostics: the empty frame and every one-byte frame.
pub(crate) fn diagnostic_cases() -> Vec<Case> {
    let mut out = vec![case("diag/empty", Vec::new())];
    out.extend((0x00..=0xff_u8).map(|b| case(format!("diag/single/{b:02x}"), vec![b])));
    out
}

/// Deep array nesting (`fixarray(1)` chains terminating in nil) at the
/// documented depths around `MAX_RAW_WIRE_DEPTH`, bare and wrapped under the
/// `Execute` root variant (variant id from the crate id table, never typed
/// here).
pub(crate) fn deep_nesting_cases(execute_variant: u8) -> Vec<Case> {
    let cap = crate::wire::preflight::raw_cursor::MAX_RAW_WIRE_DEPTH;
    let mut out = Vec::new();
    for &depth in &[cap - 1, cap, cap + 1, cap + 16, 2 * cap] {
        let mut bare = vec![FIXARRAY1; depth];
        bare.push(NIL);
        out.push(case(format!("deep/bare/{depth}"), bare));
        let mut wrapped = vec![FIXMAP1, execute_variant, FIXMAP1, 0x00];
        wrapped.extend(std::iter::repeat_n(FIXARRAY1, depth));
        wrapped.push(NIL);
        out.push(case(format!("deep/wrapped/{depth}"), wrapped));
    }
    out
}

/// Numeric request frame whose `queries` map declares `declared` entries in
/// a map16 header but physically carries `actual` entries. Field ids come
/// from the crate's own id table; the frame is generated, not typed. The
/// entry values are nil placeholders, so the payload shape is malformed:
/// these frames assert TYPED REJECTIONS only — no alias-cap verdict is
/// claimed for them (that verdict is proven with valid `Execute` frames in
/// `alias_cap_on_valid_execute_frames`).
pub(crate) fn queries_map_frame(actual: usize, declared: u32) -> Vec<u8> {
    let ids = &crate::wire::preflight::numeric_caps::IDS;
    let mut frame = vec![FIXMAP1, ids.db_request_execute as u8];
    // Execute payload: one field, the `batch` member.
    frame.push(FIXMAP1);
    frame.push(ids.execute_batch_field as u8);
    // BatchRequest: one field, the `queries` member.
    frame.push(FIXMAP1);
    frame.push(ids.batch_request_queries as u8);
    // queries: map16/map32 header with the declared count (map32 above the
    // 16-bit range), then the actual entries.
    if declared > u16::MAX as u32 {
        frame.push(MAP32);
        frame.extend_from_slice(&declared.to_be_bytes());
    } else {
        frame.push(MAP16);
        frame.extend_from_slice(&(declared as u16).to_be_bytes());
    }
    for _ in 0..actual {
        // key: one-char fixstr "k", value: nil.
        frame.extend_from_slice(&[0xa1, b'k', NIL]);
    }
    frame
}
