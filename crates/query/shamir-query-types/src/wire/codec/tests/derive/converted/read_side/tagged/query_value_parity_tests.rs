//! Decoder-parity vectors for `QueryValue` (test-only documentation of the
//! real decoder; production code is unchanged).
//!
//! Facts pinned here (all hand-derived, no executed project code):
//! - `Value`'s visitor never overrides `visit_f32`, so serde's default
//!   forwards an f32 marker to `visit_f64` and the value decodes as
//!   `QueryValue::F64` (f32->f64 widening).
//! - A MessagePack `bin` marker is accepted as a MAP KEY because the key
//!   deserializer forwards to `deserialize_any`, and serde's string visitor
//!   accepts `visit_bytes` when the bytes are valid UTF-8.
//! - The Rust encoder never emits an f32 marker (`serialize_f64` always
//!   writes f64) and never emits a bin map key (keys are `serialize_str`).

use crate::read::Pagination;
use crate::wire::codec::{wire_decode, wire_encode};
use shamir_types::types::value::QueryValue;

#[test]
fn query_value_decodes_f32_marker_as_f64() {
    // MessagePack f32 1.5 = 0xca 3f c0 00 00 (5 bytes).
    let f32_bytes = [0xca, 0x3f, 0xc0, 0x00, 0x00];
    let decoded = wire_decode::<QueryValue>(&f32_bytes).unwrap();
    assert_eq!(decoded, QueryValue::F64(1.5));
    // Same result on the plain rmp-serde path.
    assert_eq!(
        rmp_serde::from_slice::<QueryValue>(&f32_bytes).unwrap(),
        QueryValue::F64(1.5)
    );
    // The encoder always writes the f64 marker 0xcb (8-byte), never 0xca.
    let encoded = wire_encode(&QueryValue::F64(1.5)).unwrap();
    assert_eq!(
        encoded,
        [0xcb, 0x3f, 0xf8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]
    );
    // Parity inside a converted parent slot: After{key:[f32 1.5]} decodes to
    // key [DVal::Float(1.5)] — 81 02 81 00 91 + f32 bytes (10 bytes).
    let in_slot = [0x81, 0x02, 0x81, 0x00, 0x91, 0xca, 0x3f, 0xc0, 0x00, 0x00];
    assert_eq!(
        wire_decode::<Pagination>(&in_slot).unwrap(),
        Pagination::after(vec![crate::ops::write::DVal::Float(1.5)], None)
    );
}

#[test]
fn query_value_accepts_bin_marker_as_map_key() {
    // {bin("ab"): 1} — key c4 02 61 62 is valid UTF-8, so serde's string
    // visitor accepts the bytes and the key becomes the plain string "ab"
    // (6 bytes: fixmap1 + bin4 + int).
    let bytes = [0x81, 0xc4, 0x02, 0x61, 0x62, 0x07];
    let decoded = wire_decode::<QueryValue>(&bytes).unwrap();
    let mut expected = shamir_collections::TMap::default();
    expected.insert("ab".to_string(), QueryValue::Int(7));
    assert_eq!(decoded, QueryValue::Map(expected));
    // Invalid UTF-8 in a bin key is rejected: c4 02 ff fe is not a string.
    assert!(wire_decode::<QueryValue>(&[0x81, 0xc4, 0x02, 0xff, 0xfe, 0x07]).is_err());
}

#[test]
fn query_value_encoder_never_emits_f32_marker_or_bin_key() {
    // f64 1.5 encodes as cb f8.. (above); f32-equivalent values keep the
    // f64 marker. A map key encodes as a string (a1), a bin VALUE as c4.
    let mut map = shamir_collections::TMap::default();
    map.insert("k".to_string(), QueryValue::Bin(vec![1]));
    let encoded = wire_encode(&QueryValue::Map(map)).unwrap();
    assert_eq!(encoded, [0x81, 0xa1, b'k', 0xc4, 0x01, 0x01]);
    // Bin payloads remain valid as VALUES (encoder serialize_bytes).
    assert_eq!(
        wire_encode(&QueryValue::Bin(vec![1, 2])).unwrap(),
        [0xc4, 0x02, 0x01, 0x02]
    );
}
