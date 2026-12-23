//! STRICT-DECODERS (#2203) tests: bounded non-allocating MessagePack
//! extent scanner (`common::primitives::msgpack_extent`) and its wiring
//! into the strict envelope decoders
//! ([`RequestEnvelope::from_msgpack`], [`RequestEnvelopeView::from_msgpack`]).
//!
//! Valid inputs are producer-generated via `rmp_serde::to_vec_named`;
//! hostile shapes (trailing bytes, truncated headers, truncated
//! payloads, reserved marker, over-deep nesting) are minimal hand-built
//! byte appendages/prefixes over that produced encoding.

use crate::common::error::Error;
use crate::common::messages::envelope::{RequestEnvelope, RequestEnvelopeView};
use crate::common::primitives::msgpack_extent::{
    depth_exceeds, max_container_depth, scan, scan_bounded, scan_depth, scan_depth_bounded,
    DEFAULT_MAX_DEPTH, DEFAULT_MAX_INPUT,
};

/// Producer-generated valid envelope (a single msgpack map value).
fn valid_envelope_bytes() -> Vec<u8> {
    RequestEnvelope::new([7u8; 32], Some(42), vec![1, 2, 3])
        .to_msgpack()
        .unwrap()
}

#[test]
fn scanner_accepts_produced_single_value_at_full_extent() {
    let buf = valid_envelope_bytes();
    assert_eq!(scan(&buf), Some(buf.len()));
}

#[test]
fn owning_envelope_decoder_accepts_produced_envelope() {
    let buf = valid_envelope_bytes();
    let env = RequestEnvelope::from_msgpack(&buf).expect("strict owning decode");
    assert_eq!(env.session_id, vec![7u8; 32]);
    assert_eq!(env.request_id, Some(42));
    assert_eq!(env.req, vec![1, 2, 3]);
}

#[test]
fn borrowed_envelope_view_decoder_accepts_produced_envelope() {
    let buf = valid_envelope_bytes();
    let view = RequestEnvelopeView::from_msgpack(&buf).expect("strict view decode");
    assert_eq!(view.session_id, &[7u8; 32]);
    assert_eq!(view.request_id, Some(42));
    assert_eq!(view.req, &[1, 2, 3]);
}

#[test]
fn scanner_returns_exact_first_value_extent_ignoring_trailing() {
    // One producer value followed by one extra encoded byte: the scanner
    // reports the FIRST value's extent; whole-input consumption is the
    // caller's typed refusal.
    let mut buf = valid_envelope_bytes();
    buf.push(0x01); // encoded positive fixint 1
    assert_eq!(scan(&buf), Some(buf.len() - 1));
}

#[test]
fn typed_envelope_decoders_refuse_trailing_values_and_truncation() {
    // A complete extra MessagePack value is found as trailing input.
    let mut complete_extra = valid_envelope_bytes();
    complete_extra.push(0x01); // encoded positive fixint 1
    assert_eq!(scan(&complete_extra), Some(complete_extra.len() - 1));
    assert_envelope_decoders_refuse(&complete_extra);

    // Incomplete value suffixes do not change the scanner's FIRST-value
    // extent; the typed decoders enforce whole-input consumption.
    let mut incomplete_header = valid_envelope_bytes();
    incomplete_header.extend_from_slice(&[0xdc, 0x00]); // truncated array16 header
    assert_eq!(scan(&incomplete_header), Some(incomplete_header.len() - 2));
    assert_envelope_decoders_refuse(&incomplete_header);

    let mut truncated_scalar = valid_envelope_bytes();
    truncated_scalar.extend_from_slice(&[0xd9, 10, b'a', b'b', b'c']);
    assert_eq!(scan(&truncated_scalar), Some(truncated_scalar.len() - 5));
    assert_envelope_decoders_refuse(&truncated_scalar);

    let mut truncated_container = valid_envelope_bytes();
    truncated_container.extend_from_slice(&[0x92, 0xd9, 5, b'x']);
    assert_eq!(
        scan(&truncated_container),
        Some(truncated_container.len() - 4)
    );
    assert_envelope_decoders_refuse(&truncated_container);
}

fn assert_envelope_decoders_refuse(bytes: &[u8]) {
    assert!(matches!(
        RequestEnvelope::from_msgpack(bytes),
        Err(Error::Encoding(_))
    ));
    assert!(matches!(
        RequestEnvelopeView::from_msgpack(bytes),
        Err(Error::Encoding(_))
    ));
}

#[test]
fn scanner_returns_first_extent_before_reserved_marker_suffix() {
    let mut buf = valid_envelope_bytes();
    buf.push(0xc1);
    assert_eq!(scan(&buf), Some(buf.len() - 1));
}

#[test]
fn standalone_truncated_suffixes_are_rejected_by_scanner() {
    assert_eq!(scan(&[0xdc]), None);
    assert_eq!(scan(&[0xdc, 0x00]), None);
    assert_eq!(scan(&[0xd9, 10, b'a', b'b', b'c']), None);
    assert_eq!(scan(&[0x93]), None);
    assert_eq!(scan(&[0x92, 0xd9, 5, b'x']), None);
}

#[test]
fn reserved_marker_and_empty_input_refused() {
    assert_eq!(scan(&[0xc1]), None);
    assert_eq!(scan(&[]), None);
}

#[test]
fn deep_nesting_is_scanned_without_recursion_or_a_depth_cap() {
    // Far deeper than any native call stack could recurse: the counter
    // based scanner needs no stack, so depth is limited only by the input
    // size. Typed decoders own their own depth policy.
    for depth in [1usize, 4, 64, 65, 1000, 100_000] {
        let mut deep = vec![0x91; depth]; // fixarray with 1 element each
        deep.push(0xc0); // nil leaf
        assert_eq!(scan(&deep), Some(deep.len()), "depth {depth}");
    }
    // A truncated deep shape (the nil leaf missing) is refused.
    let truncated = vec![0x91; 1000];
    assert_eq!(scan(&truncated), None);
    // An array that owes more values than the bytes left is refused at once.
    assert_eq!(scan(&[0xdd, 0xff, 0xff, 0xff, 0xff, 0xc0]), None);
}

#[test]
fn depth_capped_scanner_boundary_at_cap_and_one_above() {
    // Exactly the documented encoded-depth bound: a single chain of
    // fixarray(1) containers nested DEFAULT_MAX_DEPTH levels around a nil
    // leaf is accepted with its exact extent.
    let mut at_cap = vec![0x91; DEFAULT_MAX_DEPTH];
    at_cap.push(0xc0);
    assert_eq!(scan_depth(&at_cap), Some(at_cap.len()));
    // One level ABOVE the bound is refused, and the refusal is purely a
    // depth decision: the same shape minus one level (the value at the
    // cap) is accepted, so it is not a malformed/truncation artifact.
    let mut above = vec![0x91; DEFAULT_MAX_DEPTH + 1];
    above.push(0xc0);
    assert_eq!(scan_depth(&above), None);
    // The base scanner stays depth-free for unrelated callers.
    assert_eq!(scan(&above), Some(above.len()));
    // scan_depth_bounded agrees with its explicit bounds: a generous
    // depth bound accepts the over-cap shape, a tight one refuses even
    // the at-cap shape.
    assert_eq!(
        scan_depth_bounded(&above, DEFAULT_MAX_INPUT, DEFAULT_MAX_DEPTH + 1),
        Some(above.len())
    );
    assert_eq!(scan_depth_bounded(&at_cap, DEFAULT_MAX_INPUT, 4), None);
    // Wide-but-shallow shapes stay accepted: depth counts container
    // LEVELS, not values.
    let wide = vec![0x93, 0xc0, 0xc0, 0xc0];
    assert_eq!(scan_depth(&wide), Some(wide.len()));
    // A deep chain nested inside a map counts the map and array levels
    // alike: one map level plus cap-1 array levels sits exactly at the
    // bound, and one more array level above refuses.
    let mut at_cap_inner = vec![0x91; DEFAULT_MAX_DEPTH - 1];
    at_cap_inner.push(0xc0);
    let mut map_deep = vec![0x81, 0xa1, b'k'];
    map_deep.extend_from_slice(&at_cap_inner);
    assert_eq!(scan_depth(&map_deep), Some(map_deep.len()));
    map_deep.insert(3, 0x91); // one more array level at the innermost spot
    assert_eq!(scan_depth(&map_deep), None);
}

#[test]
fn oversized_input_refused_by_input_cap() {
    // 16 MiB of nil values exceeds the whole-input cap at the caller
    // level only via scan_bounded's explicit bound; scan() itself uses
    // the frame cap, so exercise it with a synthetic oversize through
    // scan_bounded (a real 16 MiB buffer is not needed to prove the
    // bound check: an empty buffer over the cap is refused before any
    // parse).
    let tiny = [0xc0u8];
    assert_eq!(scan_bounded(&tiny, 0), None);
    // Deep container counts are bounded independently of input length.
    let wide = vec![0x81, 0xa1, b'k', 0xc0]; // {"k": nil} — 4 bytes
    assert_eq!(scan(&wide), Some(wide.len()));
    let _ = DEFAULT_MAX_INPUT;
}

/// Regression (#336 inspection): length-prefixed scalar headers
/// (str8/16/32, bin8/16/32, ext8/16/32) must count their header bytes
/// toward the extent, and count-prefixed containers (array16/32,
/// map16/32) must advance past the count bytes. Before the fix the
/// scanner returned only payload/child counts and valid envelopes with
/// bin8 fields were mis-scanned.

#[test]
fn str8_16_32_extents_include_header_bytes() {
    // str8: marker + u8 len + payload
    let s8 = [0xd9, 3, b'a', b'b', b'c'];
    assert_eq!(scan(&s8), Some(s8.len()));
    // str16: marker + u16 len + payload
    let mut s16 = vec![0xda, 0x00, 5];
    s16.extend_from_slice(b"hello");
    assert_eq!(scan(&s16), Some(s16.len()));
    // str32: marker + u32 len + payload
    let s32 = vec![0xdb, 0, 0, 0, 2, b'x', b'y'];
    assert_eq!(scan(&s32), Some(s32.len()));
    // zero-length variants still count the header
    assert_eq!(scan(&[0xd9, 0]), Some(2));
    assert_eq!(scan(&[0xda, 0, 0]), Some(3));
    assert_eq!(scan(&[0xdb, 0, 0, 0, 0]), Some(5));
    // truncation: one payload byte missing in each width class
    assert_eq!(scan(&s8[..s8.len() - 1]), None);
    assert_eq!(scan(&s32[..s32.len() - 1]), None);
    // truncated headers themselves
    assert_eq!(scan(&[0xda, 0x00]), None);
    assert_eq!(scan(&[0xdb, 0, 0, 0]), None);
}

#[test]
fn str8_truncated_payload_refused_directly() {
    // str8 claiming 3 bytes, only 2 present
    assert_eq!(scan(&[0xd9, 3, b'a', b'b']), None);
}

#[test]
fn bin8_16_32_extents_include_header_bytes() {
    // bin8: the exact shape the produced envelope uses for Vec<u8> when
    // the payload is long — header bytes MUST be part of the extent.
    let b8 = [0xc4, 4, 1, 2, 3, 4];
    assert_eq!(scan(&b8), Some(b8.len()));
    let mut b16 = vec![0xc5, 0x01, 0x00]; // 256-byte payload
    b16.extend_from_slice(&vec![0u8; 256]);
    assert_eq!(scan(&b16), Some(b16.len()));
    let mut b32 = vec![0xc6, 0, 0, 1, 0]; // 256-byte payload via u32
    b32.extend_from_slice(&vec![7u8; 256]);
    assert_eq!(scan(&b32), Some(b32.len()));
    assert_eq!(scan(&[0xc4, 0]), Some(2));
    // truncation
    assert_eq!(scan(&b8[..b8.len() - 1]), None);
    assert_eq!(scan(&b16[..b16.len() - 1]), None);
    assert_eq!(scan(&b32[..b32.len() - 1]), None);
    assert_eq!(scan(&[0xc5, 0x01]), None);
    assert_eq!(scan(&[0xc6, 0, 0]), None);
}

#[test]
fn bin8_inside_map_gets_exact_extent() {
    // { "bin": bin8(4) } — header bytes of the inner value shift every
    // following position; the map must close exactly at the true end.
    let mut buf = vec![0x81, 0xa3, b'b', b'i', b'n', 0xc4, 4, 9, 8, 7, 6];
    assert_eq!(scan(&buf), Some(buf.len()));
    buf.push(0xc0); // trailing byte is NOT part of the extent
    assert_eq!(scan(&buf), Some(buf.len() - 1));
}

#[test]
fn ext8_16_32_extents_include_header_and_type_bytes() {
    // ext8: marker + u8 len + type byte + data
    let e8 = [0xc7, 3, 0x05, 1, 2, 3];
    assert_eq!(scan(&e8), Some(e8.len()));
    // ext16: marker + u16 len + type + data
    let e16 = [0xc8, 0x00, 2, 0x07, 9, 9];
    assert_eq!(scan(&e16), Some(e16.len()));
    // ext32: marker + u32 len + type + data
    let e32 = [0xc9, 0, 0, 0, 1, 0x0a, 42];
    assert_eq!(scan(&e32), Some(e32.len()));
    // truncation (header, type, and payload)
    assert_eq!(scan(&[0xc7]), None);
    assert_eq!(scan(&[0xc7, 3, 0x05, 1, 2]), None);
    assert_eq!(scan(&[0xc8, 0x00]), None);
    assert_eq!(scan(&[0xc9, 0, 0, 0, 1]), None);
}

#[test]
fn fixext_extents_include_type_byte() {
    let f1 = [0xd4, 0x02, 0xaa];
    assert_eq!(scan(&f1), Some(f1.len()));
    let f16 = [0xd8, 0x03]
        .iter()
        .copied()
        .chain(vec![1u8; 16])
        .collect::<Vec<u8>>();
    assert_eq!(scan(&f16), Some(f16.len()));
    assert_eq!(scan(&[0xd4, 0x02]), None);
}

#[test]
fn array16_32_and_map16_32_skip_count_bytes() {
    // array16 with 2 nil children: marker + u16 count + 2 nils
    let a16 = [0xdc, 0x00, 0x02, 0xc0, 0xc0];
    assert_eq!(scan(&a16), Some(a16.len()));
    // array32 with 1 nil child
    let a32 = [0xdd, 0, 0, 0, 1, 0xc0];
    assert_eq!(scan(&a32), Some(a32.len()));
    // map16 with 1 pair (fixstr key, nil value)
    let m16 = [0xde, 0x00, 0x01, 0xa1, b'k', 0xc0];
    assert_eq!(scan(&m16), Some(m16.len()));
    // map32 with 1 pair
    let m32 = [0xdf, 0, 0, 0, 1, 0xa1, b'k', 0xc0];
    assert_eq!(scan(&m32), Some(m32.len()));
    // empty count-prefixed containers consume exactly the header
    assert_eq!(scan(&[0xdc, 0x00, 0x00]), Some(3));
    assert_eq!(scan(&[0xdd, 0, 0, 0, 0]), Some(5));
    assert_eq!(scan(&[0xde, 0x00, 0x00]), Some(3));
    assert_eq!(scan(&[0xdf, 0, 0, 0, 0]), Some(5));
    // truncation: count bytes and children
    assert_eq!(scan(&[0xdc, 0x00]), None);
    assert_eq!(scan(&[0xdd, 0, 0, 0]), None);
    assert_eq!(scan(&[0xde, 0x00]), None);
    assert_eq!(scan(&[0xdf, 0, 0, 0]), None);
    assert_eq!(scan(&[0xdc, 0x00, 0x02, 0xc0]), None);
    assert_eq!(scan(&[0xde, 0x00, 0x01, 0xa1, b'k']), None);
    // child count overflow on u32::MAX pairs
    assert_eq!(scan(&[0xdf, 0xff, 0xff, 0xff, 0xff]), None);
}

/// Focused gate/predicate test (#2203 part b): `depth_exceeds` is TRUE
/// exactly when the walk observes container nesting past the cap in a valid
/// prefix (whatever follows); input that never passes the cap (truncation,
/// reserved marker, oversize) is `false`, so the production gates leave it
/// to the later alias preflight / strict decoder and its prior specific
/// errors.
#[test]
fn depth_exceeds_true_only_on_confirmed_over_cap_depth() {
    let chain = |levels: usize| {
        let mut bytes = vec![0x91; levels];
        bytes.push(0xc0);
        bytes
    };
    // At cap: not exceeded. One past: exceeded.
    assert!(!depth_exceeds(
        &chain(DEFAULT_MAX_DEPTH),
        DEFAULT_MAX_INPUT,
        DEFAULT_MAX_DEPTH
    ));
    assert!(depth_exceeds(
        &chain(DEFAULT_MAX_DEPTH + 1),
        DEFAULT_MAX_INPUT,
        DEFAULT_MAX_DEPTH
    ));
    // TRUNCATED under-cap input is NOT gate-refused: every proper prefix
    // of an at-cap chain returns `false`, while the strict scanner refuses
    // the same bytes as truncated — the later stage keeps its own error.
    let at_cap = chain(DEFAULT_MAX_DEPTH);
    for cut in 1..at_cap.len() {
        let prefix = &at_cap[..cut];
        assert!(
            !depth_exceeds(prefix, DEFAULT_MAX_INPUT, DEFAULT_MAX_DEPTH),
            "truncated prefix of length {cut} must not be a depth decision"
        );
        assert_eq!(scan(prefix), None);
    }
    // Malformed (reserved marker 0xc1) at the leaf of an at-cap chain:
    // the walk reaches the bad marker BEFORE any depth decision — `false`.
    let mut malformed = chain(DEFAULT_MAX_DEPTH);
    malformed.pop();
    malformed.push(0xc1);
    assert!(!depth_exceeds(
        &malformed,
        DEFAULT_MAX_INPUT,
        DEFAULT_MAX_DEPTH
    ));
    // Oversize (> max_input): `false` — not a depth decision.
    let oversize = vec![0xc0_u8; DEFAULT_MAX_INPUT + 1];
    assert!(!depth_exceeds(
        &oversize,
        DEFAULT_MAX_INPUT,
        DEFAULT_MAX_DEPTH
    ));
    // The shared walk agrees with the depth-capped scanner at the
    // boundary, and `max_container_depth` reports EXACT observed depth.
    assert_eq!(
        max_container_depth(&at_cap),
        Some(DEFAULT_MAX_DEPTH),
        "at-cap chain must measure exactly the cap"
    );
    assert_eq!(
        max_container_depth(&chain(DEFAULT_MAX_DEPTH + 1)),
        Some(DEFAULT_MAX_DEPTH + 1)
    );
    assert_eq!(max_container_depth(&[0xc0]), Some(0));
    assert_eq!(max_container_depth(&[0x81, 0xa1, b'k', 0x90]), Some(2));
    // Truncated: no depth reported.
    assert_eq!(max_container_depth(&at_cap[..at_cap.len() - 1]), None);
    // CAP+1 structure TRUNCATED right after the first over-cap marker IS
    // gate-refused: the over-cap container was observed in a valid prefix,
    // so the input must not reach the recursive stages.
    let mut truncated_over = chain(DEFAULT_MAX_DEPTH + 1);
    truncated_over.pop(); // drop the nil leaf: header chain stays valid-so-far
    assert!(depth_exceeds(
        &truncated_over,
        DEFAULT_MAX_INPUT,
        DEFAULT_MAX_DEPTH
    ));
    assert_eq!(scan_depth(&truncated_over), None);
    // An over-cap value followed by TRAILING bytes is gate-refused too.
    let mut with_trailing = chain(DEFAULT_MAX_DEPTH + 1);
    with_trailing.push(0xc0); // trailing nil scalar
    assert_eq!(scan(&with_trailing), Some(with_trailing.len() - 1));
    assert!(depth_exceeds(
        &with_trailing,
        DEFAULT_MAX_INPUT,
        DEFAULT_MAX_DEPTH
    ));
    // Over-cap depth followed by MALFORMED bytes (reserved marker) is
    // gate-refused as well, because the cap was crossed before the bad byte.
    let mut over_then_bad = chain(DEFAULT_MAX_DEPTH + 1);
    over_then_bad.pop();
    over_then_bad.push(0xc1);
    assert!(depth_exceeds(
        &over_then_bad,
        DEFAULT_MAX_INPUT,
        DEFAULT_MAX_DEPTH
    ));
}
