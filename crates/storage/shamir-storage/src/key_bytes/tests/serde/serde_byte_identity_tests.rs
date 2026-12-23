//! Category 3 — Serde byte-identity vs `bytes::Bytes`.
//!
//! `KeyBytes`'s serde encoding MUST be byte-for-byte identical to the
//! encoding the WAL uses for `Bytes` (plan doc §5.3): the
//! `serde_bytes_bytes` helper in `shamir_wal::wal_entry_v2`, which is
//!   serialize:   serde_bytes::Bytes::new(b.as_ref()).serialize(s)
//!   deserialize: serde_bytes::ByteBuf::deserialize(d) -> Bytes::from(vec)
//!
//! The WAL entry body is postcard as of version 4
//! (`docs/dev-artifacts/design/bincode-to-postcard.md`, lane 1), so the codec
//! that matters here is the production `shamir_types::codecs::basic::postcard`
//! helper — the one `WalEntryV2` encodes and decodes with. The pre-v4 bincode
//! encoding is refused by entry version and is no longer a durable format.
//!
//! We cannot import that private serde helper module from `shamir-wal`, so we
//! mirror it locally as the reference encoder and confirm:
//!   (a) `postcard` parity with `Bytes` for representative lengths spanning
//!       the inline/heap boundary, including the length prefix a postcard byte
//!       blob carries in front of its payload;
//!   (b) the same parity under `rmp-serde` (the client-wire encoder used
//!       in `shamir-client`; not currently used for storage keys, but the
//!       plan doc §5.3 requires the encoding be ready for any later
//!       step that crosses that boundary);
//!   (c) round-trip: `deserialize(serialize(x)) == x` for both reprs.

use super::super::super::KeyBytes;
use bytes::Bytes;
use serde::{Deserialize, Serialize};
use shamir_types::codecs::basic::postcard::{from_bytes, to_bytes};

/// Decode budget for every sample below: the largest sample is 41 bytes, so its
/// encoding is shorter than this and the cap is never the thing under test.
const DECODE_BUDGET: usize = 256;

/// Local mirror of `shamir_wal::wal_entry_v2::serde_bytes_bytes` —
/// encodes `Bytes` exactly the way the WAL does today. We wrap a thin
/// newtype around `Bytes` so we can attach this impl without the
/// orphan-rule collision of impl'ing `Serialize` for `Bytes` directly
/// (which `Bytes` itself does not provide).
#[derive(Serialize, Deserialize)]
struct RefBytes(#[serde(with = "ref_bytes_bytes")] Bytes);

mod ref_bytes_bytes {
    use bytes::Bytes;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(b: &Bytes, s: S) -> Result<S::Ok, S::Error> {
        serde_bytes::Bytes::new(b.as_ref()).serialize(s)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Bytes, D::Error> {
        let bb = serde_bytes::ByteBuf::deserialize(d)?;
        Ok(Bytes::from(bb.into_vec()))
    }
}

fn ref_bytes(b: &[u8]) -> RefBytes {
    RefBytes(Bytes::copy_from_slice(b))
}

/// Representative lengths spanning both inline (0, 15, 23) and heap
/// (24, 31, 41) paths. 23 = `INLINE_CAP`; 24 forces heap.
const SAMPLE_LENS: &[usize] = &[
    0,
    15,
    super::super::super::INLINE_CAP,
    super::super::super::INLINE_CAP + 1,
    41,
];

fn sample_bytes(len: usize) -> Vec<u8> {
    // Distinct non-zero pattern so a length-mismatch or truncation in
    // the encoding is visible in the diff.
    (0..len).map(|i| ((i * 7 + 1) & 0xFF) as u8).collect()
}

/// Bounded hex dump for failure messages.
fn hex(bytes: &[u8]) -> String {
    const CAP: usize = 64;
    let n = bytes.len().min(CAP);
    let mut s = String::new();
    for b in &bytes[..n] {
        s.push_str(&format!("{b:02x} "));
    }
    if bytes.len() > CAP {
        s.push_str("...");
    }
    s.trim_end().to_string()
}

/// Byte comparison that prints both dumps and the first differing offset.
fn assert_bytes_eq(actual: &[u8], expected: &[u8], what: &str) {
    if actual == expected {
        return;
    }
    let offset = actual
        .iter()
        .zip(expected.iter())
        .position(|(a, b)| a != b)
        .unwrap_or(actual.len().min(expected.len()));
    panic!(
        "{what}: first difference at offset {offset}, lengths {} (actual) vs {} (expected); \
         actual hex {}; expected hex {}",
        actual.len(),
        expected.len(),
        hex(actual),
        hex(expected)
    );
}

/// LEB128 varint at `off`: (value, encoded width).
fn varint_at(bytes: &[u8], off: usize) -> (u64, usize) {
    let mut value = 0u64;
    let mut shift = 0u32;
    for (i, byte) in bytes[off..].iter().enumerate() {
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return (value, i + 1);
        }
        shift += 7;
    }
    panic!(
        "no varint terminator at offset {off}; input hex {}",
        hex(bytes)
    );
}

#[test]
fn postcard_encoding_matches_bytes_byte_for_byte() {
    for &len in SAMPLE_LENS {
        let bytes = sample_bytes(len);
        let kb = KeyBytes::from_slice(&bytes);
        let kb_enc = to_bytes(&kb).expect("postcard serialize KeyBytes");
        let ref_enc = to_bytes(&ref_bytes(&bytes)).expect("postcard serialize RefBytes");
        assert_bytes_eq(
            kb_enc.as_ref(),
            ref_enc.as_ref(),
            &format!("postcard byte mismatch at len={len}"),
        );
    }
}

/// A postcard byte blob is a LEB128 length prefix followed by the payload: the
/// same structural fact the WAL body relies on, so a key can never be encoded
/// as an inline-representation-dependent shape.
#[test]
fn postcard_encoding_carries_a_length_prefix_then_the_bytes() {
    for &len in SAMPLE_LENS {
        let bytes = sample_bytes(len);
        let enc = to_bytes(&KeyBytes::from_slice(&bytes)).expect("postcard serialize");
        let (prefix, width) = varint_at(&enc, 0);
        assert_eq!(prefix, len as u64, "length prefix at len={len}");
        assert_bytes_eq(
            &enc[width..],
            &bytes,
            &format!("payload after the {width}-byte length prefix at len={len}"),
        );
    }
}

#[test]
fn rmp_serde_encoding_matches_bytes_byte_for_byte() {
    for &len in SAMPLE_LENS {
        let bytes = sample_bytes(len);
        let kb = KeyBytes::from_slice(&bytes);
        let kb_enc = rmp_serde::to_vec(&kb).expect("rmp serialize KeyBytes");
        let ref_enc = rmp_serde::to_vec(&ref_bytes(&bytes)).expect("rmp serialize RefBytes");
        assert_bytes_eq(
            &kb_enc,
            &ref_enc,
            &format!("rmp-serde byte mismatch at len={len}"),
        );
    }
}

#[test]
fn postcard_roundtrip_preserves_value_for_both_reprs() {
    for &len in SAMPLE_LENS {
        let bytes = sample_bytes(len);
        let original = KeyBytes::from_slice(&bytes);
        let enc = to_bytes(&original).expect("serialize");
        let back: KeyBytes = from_bytes(&enc, DECODE_BUDGET).expect("deserialize");
        assert_eq!(
            back.as_slice(),
            original.as_slice(),
            "roundtrip mismatch at len={len}"
        );
        assert_eq!(back, original, "Eq mismatch after roundtrip at len={len}");
        assert_bytes_eq(
            to_bytes(&back).expect("re-serialize").as_ref(),
            enc.as_ref(),
            &format!("encoder must stay canonical at len={len}"),
        );
    }
}

#[test]
fn rmp_serde_roundtrip_preserves_value_for_both_reprs() {
    for &len in SAMPLE_LENS {
        let bytes = sample_bytes(len);
        let original = KeyBytes::from_slice(&bytes);
        let enc = rmp_serde::to_vec(&original).expect("serialize");
        let back: KeyBytes = rmp_serde::from_slice(&enc).expect("deserialize");
        assert_eq!(back, original, "rmp roundtrip Eq mismatch at len={len}");
    }
}

#[test]
fn keybytes_decodes_what_bytes_encoded_and_vice_versa() {
    // Cross-decode: bytes serialized as `RefBytes` must deserialize as
    // `KeyBytes`, and vice versa. This is the strict on-disk/wire
    // compatibility guarantee a later alias flip relies on.
    for &len in SAMPLE_LENS {
        let bytes = sample_bytes(len);

        let ref_enc = to_bytes(&ref_bytes(&bytes)).expect("serialize reference Bytes");
        let from_ref: KeyBytes = from_bytes(&ref_enc, DECODE_BUDGET).expect("decode as KeyBytes");
        assert_eq!(from_ref.as_slice(), &bytes[..], "Bytes->KeyBytes len={len}");

        let kb = KeyBytes::from_slice(&bytes);
        let kb_enc = to_bytes(&kb).expect("serialize KeyBytes");
        let from_kb: RefBytes =
            from_bytes(&kb_enc, DECODE_BUDGET).expect("decode as reference Bytes");
        assert_eq!(from_kb.0.as_ref(), &bytes[..], "KeyBytes->Bytes len={len}");
    }
}
