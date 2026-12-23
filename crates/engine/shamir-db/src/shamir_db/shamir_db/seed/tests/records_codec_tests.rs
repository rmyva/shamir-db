//! Seed schema record codec (#2208 lane 5): the envelope is the `SDP1`
//! Postcard generation, the MessagePack payload inside it does not change.
//!
//! Expected bytes come from the production writer, from the MessagePack
//! encoder applied to the same records at test time, or from the family's
//! pinned structural facts (the envelope magic, the fixed 14-byte header, the
//! removed `SDB2` magic of the bincode generation). No hand-typed payload hex.

use shamir_engine::meta::{ENVELOPE_MAGIC, ENVELOPE_VERSION};
use shamir_types::codecs::basic::postcard::from_bytes as decode_postcard;
use shamir_types::types::value::QueryValue;

use crate::DbError;

use super::super::records_codec::{decode_schema_records, encode_schema_records};

/// `[magic: 4][version: u16][written_at_nanos: u64]` — the envelope's fixed
/// header. Both generations keep this width, so the payload starts here.
const HEADER_LEN: usize = 14;

fn sample_records() -> Vec<QueryValue> {
    vec![
        QueryValue::Str("app".to_string()),
        QueryValue::Int(9),
        QueryValue::List(vec![QueryValue::Int(1), QueryValue::Null]),
    ]
}

/// The payload BYTES are still MessagePack, but their carrier changed with the
/// `SDP1` envelope: the payload region is a Postcard `Vec<u8>` (varint length
/// prefix plus the raw MessagePack bytes), not MessagePack-framed records.
#[test]
fn payload_stays_messagepack_under_the_sdp1_envelope() {
    let records = sample_records();
    let bytes = encode_schema_records(&records).expect("encode");

    assert_eq!(
        &bytes[..4],
        &ENVELOPE_MAGIC,
        "envelope magic of a fresh seed schema blob (got {:?})",
        &bytes[..bytes.len().min(4)]
    );
    assert_eq!(
        u16::from_le_bytes([bytes[4], bytes[5]]),
        ENVELOPE_VERSION,
        "payload schema version"
    );
    let payload = &bytes[HEADER_LEN..];
    let carried: Vec<u8> = decode_postcard(payload, payload.len())
        .expect("envelope payload region must be the Postcard Vec<u8> carrier");
    let messagepack = rmp_serde::to_vec_named(&records).expect("msgpack encode");
    assert_eq!(
        carried, messagepack,
        "the carrier must hold exactly the MessagePack bytes of the records"
    );
    let direct: Vec<QueryValue> =
        rmp_serde::from_slice(&carried).expect("carried bytes must be plain MessagePack");
    assert_eq!(direct.len(), 3);
    assert_eq!(direct[0].as_str(), Some("app"));
    assert_eq!(direct[1].as_i64(), Some(9));
    assert!(
        rmp_serde::from_slice::<Vec<QueryValue>>(payload).is_err(),
        "the envelope payload region is Postcard-framed, not MessagePack-framed records \
         (got {:?})",
        &payload[..payload.len().min(8)]
    );

    let decoded = decode_schema_records(&bytes).expect("decode");
    assert_eq!(decoded.len(), records.len());
    assert_eq!(decoded[0].as_str(), Some("app"));
    assert_eq!(decoded[1].as_i64(), Some(9));
}

/// Bytes from the removed bincode generation (`SDB2`) are refused typed and
/// name the remedy: the alpha has no in-place upgrade path.
#[test]
fn sdb2_bincode_envelope_is_a_typed_old_format_refusal() {
    // Fixed legacy fixture: the SAME 14-byte header layout under the removed
    // magic. This crate has no bincode dependency, so the body is a stand-in —
    // the refusal is decided by the magic, before any payload byte is read.
    let mut old = Vec::new();
    old.extend_from_slice(b"SDB2");
    old.extend_from_slice(&ENVELOPE_VERSION.to_le_bytes());
    old.extend_from_slice(&0u64.to_le_bytes());
    old.extend_from_slice(&[0x91, 0xa1, b'a']);

    let error = decode_schema_records(&old).expect_err("old format must be refused");
    assert!(
        matches!(&error, DbError::Codec(_)),
        "old-format refusal must be a typed Codec error, got: {error:?}"
    );
    let text = error.to_string();
    for needle in ["unsupported old format", "export", "import"] {
        assert!(
            text.contains(needle),
            "old-format refusal must name the remedy: {needle:?} missing from {text:?}"
        );
    }
}

/// The MessagePack bytes are the WHOLE envelope payload, so a byte after them
/// is a typed refusal rather than an ignored suffix.
#[test]
fn trailing_byte_after_the_payload_is_refused() {
    let mut bytes = encode_schema_records(&sample_records()).expect("encode");
    bytes.push(0xff);
    assert!(
        decode_schema_records(&bytes).is_err(),
        "a trailing byte after the MessagePack payload must be refused"
    );
}
