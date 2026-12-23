//! Wire-format oracles for the Postcard (`SDP1`) MetaEnvelope, task #2208
//! lane 2.
//!
//! Every expected byte string comes from a REAL encoder — the envelope's own
//! `encode` or the shared `shamir_types` Postcard helper applied to the same
//! value — or from the family's pinned structural facts (magic word, payload
//! schema version, the fixed 14-byte header). The one exception is the removed
//! `SDB2` generation's fixture, which is a fixed byte array because nothing in
//! the tree can encode that format any more. No hand-typed payload hex beyond
//! it, no hand arithmetic on payload sizes. Every byte comparison reports
//! actual, expected and the first differing offset.

use serde::{Deserialize, Serialize};
use shamir_types::codecs::basic::postcard::to_bytes as postcard_bytes;

use crate::meta_envelope::{
    MetaEnvelope, MetaError, ENVELOPE_HEADER_LEN, ENVELOPE_MAGIC, ENVELOPE_VERSION,
    LEGACY_BINCODE_MAGIC, MAX_ENVELOPE_BYTES,
};

/// Bounded hex preview for failure messages.
fn hex(bytes: &[u8]) -> String {
    const CAP: usize = 96;
    let take = bytes.len().min(CAP);
    let mut text = String::with_capacity(take * 2 + 8);
    text.push('[');
    for byte in &bytes[..take] {
        text.push_str(&format!("{byte:02x}"));
    }
    if bytes.len() > take {
        text.push_str(&format!("...(+{} bytes)", bytes.len() - take));
    }
    text.push(']');
    text
}

/// Byte equality with actual/expected hex and the first differing offset.
fn assert_same_bytes(case: &str, actual: &[u8], expected: &[u8]) {
    if actual == expected {
        return;
    }
    let shared = actual.len().min(expected.len());
    let offset = (0..shared)
        .find(|index| actual[*index] != expected[*index])
        .unwrap_or(shared);
    panic!(
        "{case}: bytes differ at offset {offset} (actual {} byte(s), expected {} byte(s)): \
         actual={} expected={}",
        actual.len(),
        expected.len(),
        hex(actual),
        hex(expected)
    );
}

/// Payload shape mirroring what the envelope's callers store: tuples,
/// `Option`, fixed arrays, enums, `usize`, `f32` vectors and string maps.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
enum CallerKind {
    Empty,
    Named { n: u8 },
    Tuple(u16, u16),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct CallerShapes {
    version: u16,
    fence: Option<u64>,
    flags: [u8; 16],
    kind: CallerKind,
    next_id: usize,
    codes: Vec<f32>,
    labels: Vec<(String, u64)>,
}

fn sample_shapes() -> CallerShapes {
    CallerShapes {
        version: 3,
        fence: Some(1_234),
        flags: [7; 16],
        kind: CallerKind::Tuple(9, 300),
        next_id: 42,
        codes: vec![0.5, -1.25, 3.0],
        labels: vec![("english".to_string(), 11), ("russian".to_string(), 12)],
    }
}

fn encoded_payload<T: Serialize>(value: &T) -> Vec<u8> {
    postcard_bytes(value)
        .expect("the shared Postcard encoder must accept the payload")
        .to_vec()
}

/// The header is the format's structural contract: fixed width, little-endian
/// fields, payload starting at exactly `ENVELOPE_HEADER_LEN`.
#[test]
fn encode_writes_the_fixed_header_then_the_shared_postcard_payload() {
    assert_eq!(ENVELOPE_MAGIC, *b"SDP1", "envelope magic changed");
    assert_eq!(LEGACY_BINCODE_MAGIC, *b"SDB2", "legacy magic changed");
    assert_eq!(
        ENVELOPE_HEADER_LEN, 14,
        "header width changed: fixed-offset sniffers rely on 4+2+8"
    );

    const NANOS: u64 = 0x0102_0304_0506_0708;
    let payload = sample_shapes();
    let envelope = MetaEnvelope {
        magic: ENVELOPE_MAGIC,
        version: ENVELOPE_VERSION,
        written_at_nanos: NANOS,
        payload: payload.clone(),
    };
    let bytes = envelope.encode().expect("encode");

    let expected_payload = encoded_payload(&payload);
    let mut expected = Vec::new();
    expected.extend_from_slice(&ENVELOPE_MAGIC);
    expected.extend_from_slice(&ENVELOPE_VERSION.to_le_bytes());
    expected.extend_from_slice(&NANOS.to_le_bytes());
    expected.extend_from_slice(&expected_payload);

    assert_same_bytes("writer output", &bytes, &expected);
    assert_same_bytes("magic field", &bytes[..4], &ENVELOPE_MAGIC);
    assert_same_bytes(
        "version field",
        &bytes[4..6],
        &ENVELOPE_VERSION.to_le_bytes(),
    );
    assert_same_bytes(
        "written_at_nanos field",
        &bytes[6..ENVELOPE_HEADER_LEN],
        &NANOS.to_le_bytes(),
    );
    assert_same_bytes(
        "payload region",
        &bytes[ENVELOPE_HEADER_LEN..],
        &expected_payload,
    );
    assert_same_bytes(
        "re-encode of the same value",
        &envelope.encode().expect("encode"),
        &bytes,
    );
}

#[test]
fn caller_payload_shapes_round_trip_through_every_open_door() {
    let payload = sample_shapes();
    let bytes = MetaEnvelope::new(payload.clone()).encode().expect("encode");
    assert_same_bytes("magic of a new envelope", &bytes[..4], &ENVELOPE_MAGIC);

    assert_eq!(MetaEnvelope::<CallerShapes>::open(&bytes).unwrap(), payload);
    assert_eq!(
        MetaEnvelope::<CallerShapes>::open_exact(&bytes).unwrap(),
        payload
    );
    assert_eq!(
        MetaEnvelope::<CallerShapes>::open_accepting(&bytes, &[1, 2]).unwrap(),
        (ENVELOPE_VERSION, payload.clone())
    );
    assert_eq!(
        MetaEnvelope::<CallerShapes>::open_accepting_exact(&bytes, &[1, 2]).unwrap(),
        (ENVELOPE_VERSION, payload)
    );
}

/// Old-generation bytes for `payload = 5u64`: the removed `SDB2` envelope with
/// bincode 1.3's fixed-width encoding (same 14-byte header layout — magic,
/// `u16` LE version, `u64` LE timestamp — then the `u64` payload as 8 LE
/// bytes).
const LEGACY_U64_ENVELOPE: &[u8] = &[
    b'S', b'D', b'B', b'2', // magic "SDB2"
    0x01, 0x00, // version = 1 (u16 LE)
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // written_at_nanos = 0 (u64 LE)
    0x05, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // payload u64 = 5
];

#[test]
fn sdb2_bincode_envelope_is_a_typed_old_format_refusal() {
    let old = LEGACY_U64_ENVELOPE;
    // The payload region really is a valid old-generation encoding: the
    // refusal below is the magic dispatch, not garbage bytes.
    assert_same_bytes(
        "legacy payload region",
        &old[ENVELOPE_HEADER_LEN..],
        &5u64.to_le_bytes(),
    );

    assert!(
        matches!(
            MetaEnvelope::<u64>::open(old),
            Err(MetaError::OldFormat { magic }) if magic == LEGACY_BINCODE_MAGIC
        ),
        "expected OldFormat(SDB2) from open, got {:?}",
        MetaEnvelope::<u64>::open(old).err()
    );
    assert!(
        matches!(
            MetaEnvelope::<u64>::open_exact(old),
            Err(MetaError::OldFormat { .. })
        ),
        "expected OldFormat from open_exact, got {:?}",
        MetaEnvelope::<u64>::open_exact(old).err()
    );
    assert!(
        matches!(
            MetaEnvelope::<u64>::open_accepting(old, &[1, 2]),
            Err(MetaError::OldFormat { .. })
        ),
        "expected OldFormat from open_accepting, got {:?}",
        MetaEnvelope::<u64>::open_accepting(old, &[1, 2]).err()
    );
    assert!(
        matches!(
            MetaEnvelope::<u64>::open_accepting_exact(old, &[1, 2]),
            Err(MetaError::OldFormat { .. })
        ),
        "expected OldFormat from open_accepting_exact, got {:?}",
        MetaEnvelope::<u64>::open_accepting_exact(old, &[1, 2]).err()
    );

    let refusal = MetaEnvelope::<u64>::open(old)
        .expect_err("old format must be refused")
        .to_string();
    for needle in ["unsupported old format", "export", "import"] {
        assert!(
            refusal.contains(needle),
            "old-format refusal must name the remedy: {needle:?} missing from {refusal:?}"
        );
    }
}

/// Dispatch is by magic alone — never "try Postcard, then bincode".
#[test]
fn old_magic_is_refused_without_decoding_the_payload() {
    // The old 14-byte header alone, then a CURRENT-generation Postcard body:
    // the magic still decides, so the body is never interpreted.
    let mut postcard_body = LEGACY_U64_ENVELOPE[..ENVELOPE_HEADER_LEN].to_vec();
    postcard_body.extend_from_slice(&encoded_payload(&7u64));
    assert!(
        matches!(
            MetaEnvelope::<u64>::open(&postcard_body),
            Err(MetaError::OldFormat { .. })
        ),
        "a Postcard body under the old magic must still be an old-format refusal, got {:?}",
        MetaEnvelope::<u64>::open(&postcard_body).err()
    );

    let mut garbage_body = postcard_body.clone();
    garbage_body.truncate(ENVELOPE_HEADER_LEN);
    garbage_body.extend_from_slice(&[0xFF; 64]);
    assert!(
        matches!(
            MetaEnvelope::<u64>::open(&garbage_body),
            Err(MetaError::OldFormat { .. })
        ),
        "an undecodable body under the old magic must be an old-format refusal, got {:?}",
        MetaEnvelope::<u64>::open(&garbage_body).err()
    );
}

#[test]
fn unknown_magic_is_a_typed_bad_magic() {
    let mut bytes = MetaEnvelope::new(5u64).encode().expect("encode");
    bytes[..4].copy_from_slice(b"WAL2");
    match MetaEnvelope::<u64>::open(&bytes) {
        Err(MetaError::BadMagic { expected, got }) => {
            assert_same_bytes("expected magic", &expected, &ENVELOPE_MAGIC);
            assert_same_bytes("reported magic", &got, b"WAL2");
        }
        other => panic!("expected BadMagic(WAL2), got {other:?}"),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct WidePayload {
    format_version: u16,
    generation: u32,
    basename: String,
}

/// What `shamir-vector`'s snapshot version probe decodes: the leading field
/// only.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct VersionProbe {
    format_version: u16,
}

/// The probe door reads a payload PREFIX; the exact doors refuse a payload
/// that did not consume the whole region.
#[test]
fn probe_reads_a_payload_prefix_and_the_exact_doors_refuse_it() {
    let whole = WidePayload {
        format_version: 2,
        generation: 9,
        basename: "svi".to_string(),
    };
    let bytes = MetaEnvelope::new(whole.clone()).encode().expect("encode");

    let probe: VersionProbe = MetaEnvelope::open(&bytes).expect("probe prefix read");
    assert_eq!(probe, VersionProbe { format_version: 2 });
    let wide: WidePayload = MetaEnvelope::open(&bytes).expect("whole payload through open");
    assert_eq!(wide, whole);

    assert!(
        matches!(
            MetaEnvelope::<VersionProbe>::open_exact(&bytes),
            Err(MetaError::Decode(_))
        ),
        "a prefix type must not pass the exact door, got {:?}",
        MetaEnvelope::<VersionProbe>::open_exact(&bytes).err()
    );

    let truncated = &bytes[..bytes.len() - 1];
    assert!(
        matches!(
            MetaEnvelope::<WidePayload>::open(truncated),
            Err(MetaError::Decode(_))
        ),
        "a truncated payload must refuse on the probe door too, got {:?}",
        MetaEnvelope::<WidePayload>::open(truncated).err()
    );
    assert!(MetaEnvelope::<WidePayload>::open_exact(truncated).is_err());
}

#[test]
fn every_proper_prefix_is_refused_typed() {
    let bytes = MetaEnvelope::new("postcard payload".to_string())
        .encode()
        .expect("encode");
    for end in 0..bytes.len() {
        let cut = &bytes[..end];
        match MetaEnvelope::<String>::open_exact(cut) {
            Err(MetaError::Decode(_)) => {}
            Ok(value) => panic!(
                "prefix of {end}/{} byte(s) accepted as {value:?}: actual={}",
                bytes.len(),
                hex(cut)
            ),
            Err(other) => panic!(
                "prefix of {end}/{} byte(s) gave {other:?}, expected a typed Decode: actual={}",
                bytes.len(),
                hex(cut)
            ),
        }
    }
    assert!(
        matches!(
            MetaEnvelope::<String>::open_exact(&[]),
            Err(MetaError::Decode(_))
        ),
        "empty input must refuse"
    );
}

/// The input ceiling is checked BEFORE the magic dispatch, so an over-cap
/// blob is refused without inspecting a single header byte.
#[test]
fn input_over_the_envelope_cap_is_refused_before_decode() {
    let oversized = vec![0xA5u8; MAX_ENVELOPE_BYTES + 1];
    match MetaEnvelope::<u64>::open(&oversized) {
        Err(MetaError::TooLarge { len, max_bytes }) => {
            assert_eq!(len, MAX_ENVELOPE_BYTES + 1, "refused length");
            assert_eq!(max_bytes, MAX_ENVELOPE_BYTES, "refusal ceiling");
        }
        other => panic!("expected TooLarge, got {other:?}"),
    }
    assert!(
        matches!(
            MetaEnvelope::<u64>::open_exact(&oversized),
            Err(MetaError::TooLarge { .. })
        ),
        "the exact door enforces the same ceiling"
    );
}
