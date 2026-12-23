use crate::descriptor::IndexDescriptor;
use crate::kind::{
    IndexKind, StemLanguage, VectorBackendRef, VectorConfig, VectorMetric, VectorQuantization,
};
use crate::persistence::{decode_persisted_indexes, PersistedIndexes};
use crate::{MetaEnvelope, ENVELOPE_MAGIC, ENVELOPE_VERSION};
use serde::Deserialize;
use shamir_types::codecs::basic::postcard::{from_bytes, to_bytes};
use smallvec::SmallVec;

/// `[magic: 4][version: u16][written_at_nanos: u64]` — the envelope's fixed
/// header, so the payload starts here in both generations.
const HEADER_LEN: usize = 14;

/// Decode ceiling for the round-trip oracles; every fixture here is smaller.
const MAX_BYTES: usize = 64 * 1024;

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

/// Consume one field of real writer bytes with the real Postcard decoder.
fn skip_field<T>(rest: &mut &[u8])
where
    T: for<'de> Deserialize<'de>,
{
    let (_value, tail) =
        postcard::take_from_bytes::<T>(rest).expect("walk the real writer bytes field by field");
    *rest = tail;
}

/// Offset of the `IndexKind` variant tag inside real writer bytes, derived by
/// walking the descriptor's field sequence (`id`, `name`, `name_interned`,
/// `paths`, then `kind`) with the real decoder — never a hand-computed offset.
fn kind_tag_offset(bytes: &[u8]) -> usize {
    let mut rest = &bytes[HEADER_LEN..];
    skip_field::<u32>(&mut rest);
    skip_field::<u32>(&mut rest);
    skip_field::<u32>(&mut rest);
    skip_field::<String>(&mut rest);
    skip_field::<u64>(&mut rest);
    skip_field::<SmallVec<[Vec<u64>; 2]>>(&mut rest);
    bytes.len() - rest.len()
}

#[test]
fn serde_round_trip_btree() {
    let k = IndexKind::Btree { unique: true };
    let bytes = to_bytes(&k).expect("postcard encode");
    let got: IndexKind = from_bytes(&bytes, MAX_BYTES).expect("postcard decode");
    assert!(matches!(got, IndexKind::Btree { unique: true }));
}

#[test]
fn serde_round_trip_vector() {
    let k = IndexKind::Vector(Box::new(VectorConfig {
        dim: 384,
        metric: VectorMetric::Cosine,
        backend: VectorBackendRef::InProcessHnsw {
            ef_construct: 200,
            m: 16,
        },
        quantization: None,
    }));
    let bytes = to_bytes(&k).expect("postcard encode");
    let got: IndexKind = from_bytes(&bytes, MAX_BYTES).expect("postcard decode");
    match got {
        IndexKind::Vector(c) => assert_eq!(c.dim, 384),
        _ => panic!("wrong variant"),
    }
}

// ----- V5.2 (#411) VectorQuantization -----

#[test]
fn vector_quantization_from_dsl() {
    assert_eq!(
        VectorQuantization::from_dsl("sq8"),
        Some(VectorQuantization::Sq8)
    );
    assert_eq!(
        VectorQuantization::from_dsl("SQ8"),
        Some(VectorQuantization::Sq8)
    );
    assert_eq!(
        VectorQuantization::from_dsl("Sq8"),
        Some(VectorQuantization::Sq8)
    );
    assert_eq!(VectorQuantization::from_dsl("pq"), None);
    assert_eq!(VectorQuantization::from_dsl(""), None);
}

#[test]
fn vector_quantization_sq8_ordinal_zero() {
    // Variant ordinals are persisted (Postcard writes them as a varint): Sq8
    // MUST remain ordinal 0 (append-only).
    let bytes = to_bytes(&VectorQuantization::Sq8).expect("postcard encode");
    let ordinal: u32 = from_bytes(&bytes, MAX_BYTES).expect("tag as a varint");
    assert_eq!(ordinal, 0, "Sq8 must remain ordinal 0");
}

#[test]
fn serde_round_trip_vector_with_sq8() {
    // NOTE: `VectorConfig.quantization` is `#[serde(skip)]` (see the struct
    // doc) — the codec does NOT persist the quantization mode in #411. The
    // round-trip therefore yields `None`; the mode is carried by the WIRE
    // op (`CreateIndexOp.vector_quantization`) and threaded into the
    // adapter at create time, NOT by the persisted IndexDescriptor.
    // Snapshot codec for quantization is #412.
    let k = IndexKind::Vector(Box::new(VectorConfig {
        dim: 128,
        metric: VectorMetric::Cosine,
        backend: VectorBackendRef::InProcessHnsw {
            ef_construct: 200,
            m: 16,
        },
        quantization: Some(VectorQuantization::Sq8),
    }));
    let bytes = to_bytes(&k).expect("postcard encode");
    let got: IndexKind = from_bytes(&bytes, MAX_BYTES).expect("postcard decode");
    match got {
        IndexKind::Vector(c) => {
            assert_eq!(c.dim, 128);
            // #[serde(skip)] → quantization is NOT persisted; round-trip
            // yields None. This is by design (see VectorConfig doc).
            assert_eq!(c.quantization, None);
        }
        _ => panic!("wrong variant"),
    }
}

/// DDL round-trip: the wire string `"sq8"` parses through `from_dsl` into
/// `VectorConfig.quantization == Some(Sq8)`, and `None`/unknown → `None`
/// (legacy f32 path). This mirrors what `table_manager_index_mgmt.rs`
/// does at create-index time.
#[test]
fn ddl_roundtrip_sq8_into_vector_config() {
    let q = VectorQuantization::from_dsl("sq8");
    let cfg = VectorConfig {
        dim: 128,
        metric: VectorMetric::Cosine,
        backend: VectorBackendRef::InProcessHnsw {
            ef_construct: 200,
            m: 16,
        },
        quantization: q,
    };
    assert_eq!(cfg.quantization, Some(VectorQuantization::Sq8));

    // Unknown / None → None (legacy f32 path).
    let cfg_none = VectorConfig {
        dim: 128,
        metric: VectorMetric::Cosine,
        backend: VectorBackendRef::InProcessHnsw {
            ef_construct: 200,
            m: 16,
        },
        quantization: VectorQuantization::from_dsl("unknown"),
    };
    assert!(cfg_none.quantization.is_none());
}

#[test]
fn vector_backend_persisted_indexes_golden_bytes() {
    let persisted = PersistedIndexes {
        next_id: 2,
        descriptors: vec![IndexDescriptor {
            id: 1,
            name: "v".to_string(),
            name_interned: 1,
            paths: SmallVec::new(),
            kind: IndexKind::Vector(Box::new(VectorConfig {
                dim: 3,
                metric: VectorMetric::Cosine,
                backend: VectorBackendRef::InProcessHnsw {
                    ef_construct: 200,
                    m: 16,
                },
                quantization: None,
            })),
            created_at_nanos: 0,
            options: Vec::new(),
            state: crate::state::IndexState::Ready,
        }],
    };
    let envelope = MetaEnvelope {
        magic: ENVELOPE_MAGIC,
        version: ENVELOPE_VERSION,
        written_at_nanos: 0,
        payload: persisted.clone(),
    };
    let bytes = envelope.encode().expect("encode");

    // Structural facts of the `SDP1` generation, then the payload region
    // against the shared Postcard encoder applied to the same value: two
    // independent encoders must agree byte for byte.
    assert_same_bytes("magic", &bytes[..4], &ENVELOPE_MAGIC);
    assert_same_bytes(
        "payload schema version",
        &bytes[4..6],
        &ENVELOPE_VERSION.to_le_bytes(),
    );
    assert_same_bytes(
        "written_at_nanos",
        &bytes[6..HEADER_LEN],
        &0u64.to_le_bytes(),
    );
    let expected_payload = to_bytes(&persisted).expect("postcard payload");
    assert_same_bytes("payload region", &bytes[HEADER_LEN..], &expected_payload);

    let decoded = decode_persisted_indexes(&bytes).expect("production decode");
    assert!(matches!(
        &decoded.descriptors[0].kind,
        IndexKind::Vector(config) if matches!(config.backend, VectorBackendRef::InProcessHnsw { .. })
    ));
}

/// An `IndexKind` variant ordinal that no longer exists must be a typed decode
/// refusal, not a misparse of whatever follows it.
#[test]
fn unknown_index_kind_ordinal_fails_decode() {
    let persisted = PersistedIndexes {
        next_id: 2,
        descriptors: vec![IndexDescriptor::new(
            1,
            "v",
            1,
            SmallVec::new(),
            IndexKind::Vector(Box::new(VectorConfig {
                dim: 3,
                metric: VectorMetric::Cosine,
                backend: VectorBackendRef::InProcessHnsw {
                    ef_construct: 200,
                    m: 16,
                },
                quantization: None,
            })),
        )],
    };
    let mut bytes = MetaEnvelope {
        magic: ENVELOPE_MAGIC,
        version: ENVELOPE_VERSION,
        written_at_nanos: 0,
        payload: persisted,
    }
    .encode()
    .expect("encode");

    let tag = kind_tag_offset(&bytes);
    assert_eq!(
        bytes[tag], 3,
        "precondition: the live `IndexKind::Vector` ordinal is the walked tag"
    );
    bytes[tag] = 9;
    assert!(
        matches!(
            MetaEnvelope::<PersistedIndexes>::open_exact(&bytes),
            Err(crate::MetaError::Decode(_))
        ),
        "an out-of-range variant ordinal must refuse at the envelope level, got {:?}",
        MetaEnvelope::<PersistedIndexes>::open_exact(&bytes).err()
    );
    assert!(matches!(
        decode_persisted_indexes(&bytes),
        Err(shamir_storage::error::DbError::Internal(_))
    ));
}

// ----- StemLanguage ordinal stability -----

#[test]
fn stem_language_english_ordinal_zero() {
    let bytes = to_bytes(&StemLanguage::English).expect("postcard encode");
    let ordinal: u32 = from_bytes(&bytes, MAX_BYTES).expect("tag as a varint");
    assert_eq!(ordinal, 0, "English must remain ordinal 0");
}

#[test]
fn stem_language_russian_ordinal_one() {
    let bytes = to_bytes(&StemLanguage::Russian).expect("postcard encode");
    let ordinal: u32 = from_bytes(&bytes, MAX_BYTES).expect("tag as a varint");
    assert_eq!(ordinal, 1, "Russian must remain ordinal 1");
}

// ----- StemLanguage::from_dsl -----

#[test]
fn from_dsl_full_names() {
    assert_eq!(
        StemLanguage::from_dsl("english"),
        Some(StemLanguage::English)
    );
    assert_eq!(
        StemLanguage::from_dsl("russian"),
        Some(StemLanguage::Russian)
    );
    assert_eq!(StemLanguage::from_dsl("french"), Some(StemLanguage::French));
    assert_eq!(StemLanguage::from_dsl("german"), Some(StemLanguage::German));
    assert_eq!(
        StemLanguage::from_dsl("spanish"),
        Some(StemLanguage::Spanish)
    );
    assert_eq!(StemLanguage::from_dsl("arabic"), Some(StemLanguage::Arabic));
    assert_eq!(StemLanguage::from_dsl("tamil"), Some(StemLanguage::Tamil));
}

#[test]
fn from_dsl_two_letter_codes() {
    assert_eq!(StemLanguage::from_dsl("en"), Some(StemLanguage::English));
    assert_eq!(StemLanguage::from_dsl("ru"), Some(StemLanguage::Russian));
    assert_eq!(StemLanguage::from_dsl("fr"), Some(StemLanguage::French));
    assert_eq!(StemLanguage::from_dsl("de"), Some(StemLanguage::German));
    assert_eq!(StemLanguage::from_dsl("es"), Some(StemLanguage::Spanish));
    assert_eq!(StemLanguage::from_dsl("nl"), Some(StemLanguage::Dutch));
    assert_eq!(StemLanguage::from_dsl("sv"), Some(StemLanguage::Swedish));
    assert_eq!(StemLanguage::from_dsl("no"), Some(StemLanguage::Norwegian));
    assert_eq!(StemLanguage::from_dsl("da"), Some(StemLanguage::Danish));
    assert_eq!(StemLanguage::from_dsl("fi"), Some(StemLanguage::Finnish));
    assert_eq!(StemLanguage::from_dsl("hu"), Some(StemLanguage::Hungarian));
    assert_eq!(StemLanguage::from_dsl("ro"), Some(StemLanguage::Romanian));
    assert_eq!(StemLanguage::from_dsl("tr"), Some(StemLanguage::Turkish));
    assert_eq!(StemLanguage::from_dsl("el"), Some(StemLanguage::Greek));
    assert_eq!(StemLanguage::from_dsl("ar"), Some(StemLanguage::Arabic));
    assert_eq!(StemLanguage::from_dsl("ta"), Some(StemLanguage::Tamil));
    assert_eq!(StemLanguage::from_dsl("pt"), Some(StemLanguage::Portuguese));
    assert_eq!(StemLanguage::from_dsl("it"), Some(StemLanguage::Italian));
}

#[test]
fn from_dsl_unknown_returns_none() {
    assert_eq!(StemLanguage::from_dsl("klingon"), None);
    assert_eq!(StemLanguage::from_dsl(""), None);
    assert_eq!(StemLanguage::from_dsl("EN"), None); // case-sensitive
}
