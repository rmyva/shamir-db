use serde_bytes::ByteBuf;
use serde_json::Value;

use crate::wire::codec::{wire_decode, wire_encode};

// ByteBuf is the external serde_bytes 0.11.19 type (pinned in Cargo.lock);
// bytebuf.rs:193-199 serializes via `serializer.serialize_bytes`, bytebuf.rs
// 254-260 deserializes via `deserialize_byte_buf`. Its numeric form is
// therefore raw msgpack bin (no keys): bin8 (0xc4) for len <= 255, bin16
// (0xc5) for len <= 65535 — exactly what the snapshot reason says and what
// the four existing "scalar" family vectors already pin (empty, 1, 255, 256).
//
// 4 bytes; recount 1: 1 bin8 header + 1 len + 2 payload; recount 2: token count.
const BIN8_TWO: &[u8] = &[0xc4, 0x02, 0x0a, 0x0b];
// 258 bytes: bin16 marker + uint16 length (3 bytes before payload) + 255 payload bytes.
fn bin16_255() -> Vec<u8> {
    let mut bytes = vec![0xc5, 0x00, 0xff];
    bytes.extend(std::iter::repeat_n(0xa5, 255));
    bytes
}

#[test]
fn byte_buf_bin_widths_round_trip() {
    let two = ByteBuf::from(vec![0x0a, 0x0b]);
    assert_eq!(wire_encode(&two).unwrap(), BIN8_TWO);
    assert_eq!(wire_decode::<ByteBuf>(BIN8_TWO).unwrap(), two);
    let empty = ByteBuf::from(Vec::new());
    let empty_bytes = [0xc4, 0x00];
    assert_eq!(wire_encode(&empty).unwrap(), &empty_bytes[..]);
    assert_eq!(wire_decode::<ByteBuf>(&empty_bytes).unwrap(), empty);
    // bin8/b bin16 boundary: 255 bytes stay bin8, 256 bytes become bin16.
    // Both expected frames are built INDEPENDENTLY from the repeated body
    // pattern (never from encoder output) and compared byte for byte.
    let mut expected255 = vec![0xc4, 0xff];
    expected255.extend(std::iter::repeat_n(0xa5, 255));
    assert_eq!(expected255.len(), 257);
    let b255 = ByteBuf::from(vec![0xa5; 255]);
    assert_eq!(wire_encode(&b255).unwrap(), &expected255[..]);
    assert_eq!(wire_decode::<ByteBuf>(&expected255).unwrap(), b255);
    let mut expected256 = vec![0xc5, 0x01, 0x00];
    expected256.extend(std::iter::repeat_n(0xa5, 256));
    assert_eq!(expected256.len(), 259);
    let b256 = ByteBuf::from(vec![0xa5; 256]);
    assert_eq!(wire_encode(&b256).unwrap(), &expected256[..]);
    assert_eq!(wire_decode::<ByteBuf>(&expected256).unwrap(), b256);
    // Hand-written bin16 frame of 255 bytes (c5 + 2 length bytes + 255 = 258)
    // decodes to the same value and RE-ENCODES to the canonical bin8 form.
    let bin16 = bin16_255();
    assert_eq!(bin16.len(), 258);
    let decoded = wire_decode::<ByteBuf>(&bin16).unwrap();
    assert_eq!(decoded, b255);
    assert_eq!(wire_encode(&decoded).unwrap(), &expected255[..]);
}

#[test]
fn byte_buf_vector_json_pins_the_added_accept_vector() {
    // The appended vector in wire_dictionary/vectors/numeric_vectors.json is
    // byte-for-byte the frame this oracle pins.
    let raw = include_str!("../../../../../../tests/wire_dictionary/vectors/numeric_vectors.json");
    let vectors: Vec<Value> = serde_json::from_str(raw).unwrap();
    let added: Vec<&Value> = vectors
        .iter()
        .filter(|v| v["name"] == "bytebuf-bin8-len2")
        .collect();
    assert_eq!(added.len(), 1);
    let hex = added[0]["hex"].as_str().unwrap();
    let bytes: Vec<u8> = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect();
    assert_eq!(bytes, BIN8_TWO);
}

#[test]
fn byte_buf_reject_frames_derive_their_classes_from_the_real_paths() {
    fn reject(bytes: &[u8]) {
        let error = wire_decode::<ByteBuf>(bytes).expect_err("invalid frame decoded");
        assert!(
            matches!(error, crate::wire::codec::StrictIdsError::Decode(_)),
            "{bytes:02x?}: {error:?}"
        );
    }
    // A map where bin bytes are expected -> Decode (deserialize_byte_buf).
    reject(&[0x81, 0x00, 0x00]);
    // Trailing bytes after a full bin frame -> Decode.
    reject(&[BIN8_TWO, &[0xff][..]].concat());
    // Scalar where bin bytes are expected -> Decode.
    reject(&[0x01]);
}

// Source anchors: serde_bytes-0.11.19 bytebuf.rs (manual Serialize via
// serialize_bytes, manual Deserialize via deserialize_byte_buf); bin width
// selection is rmp's write_bin_len (bin8 <= 255, bin16 <= 65535).
