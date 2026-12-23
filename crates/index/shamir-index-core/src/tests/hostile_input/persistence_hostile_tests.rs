//! Hostile-input tests for `decode_persisted_indexes_with_version`
//! (`src/model/meta/persistence.rs`, inventory #2156): the `SDP1` envelope with
//! its per-descriptor `index_options` decode. Base inputs are produced ONLY by
//! this crate's real writer paths (`save_persisted_index2_metadata`,
//! `MetaEnvelope::encode`); random cases are structured blobs built with the
//! crate's Postcard encoders from xorshift-generated bounded values, never
//! hand-typed bytes. Bodies from the removed `SDB2` bincode generation are
//! fixed pre-#2208 fixtures and must be REFUSED.
//!
//! Layout offsets are derived by walking the ACTUAL writer bytes with the real
//! Postcard decoder (magic, version and timestamp are fixed-width fields at the
//! envelope's documented offsets), never by hand arithmetic.

use bytes::Bytes;
use serde::Deserialize;
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_types::types::record_id::RecordId;
use smallvec::SmallVec;
use std::collections::BTreeSet;
use std::sync::Arc;

use crate::backend::{IndexBackend, IndexError, IndexQuery, IndexResult};
use crate::meta_envelope::ENVELOPE_HEADER_LEN;
use crate::persistence::{
    decode_persisted_indexes_with_version, save_index2_metadata_with_pending, PersistedIndexes,
};
use crate::registry::IndexRegistry;
use crate::tests::hostile_input::case::{assert_case, DbErrorKind};
use crate::tests::hostile_input::mutate::{
    clamp_msgpack_length_markers, for_each_prefix, for_each_replacement, overwrite_varint,
    VARINT_MAX_U32, VARINT_TWO,
};
use crate::tests::hostile_input::rng::{Xorshift64Star, SEED_PERSISTENCE_RANDOM};
use crate::{
    IndexDescriptor, IndexKind, MetaEnvelope, VectorBackendRef, VectorConfig, VectorMetric,
    ENVELOPE_MAGIC,
};

/// Random-case count chosen so the whole matrix lands near ~5s under
/// the counting allocator (each case is catch_unwind + tally + decode).
const RANDOM_CASES: usize = 30_000;

/// Offset of the payload schema version inside the fixed envelope header.
const VERSION_OFFSET: usize = ENVELOPE_MAGIC.len();

fn meta_key_indexes() -> RecordId {
    RecordId::system("_m.idx")
}

/// Minimal backend so the fixture can go through the production registry
/// save path (`save_index2_metadata_with_pending`), which writes each
/// vector descriptor's `options` blob with the crate's own
/// `index_options::write` — the fixture itself never hand-encodes options.
struct HostileSeedBackend(IndexDescriptor);

#[async_trait::async_trait]
impl IndexBackend for HostileSeedBackend {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn descriptor(&self) -> &IndexDescriptor {
        &self.0
    }
    async fn lookup(&self, _: IndexQuery) -> Result<IndexResult, IndexError> {
        Ok(IndexResult::Set(BTreeSet::new()))
    }
    async fn rebuild(&self, _: Arc<dyn Store>) -> Result<(), IndexError> {
        Ok(())
    }
    async fn drop_all(&self) -> Result<(), IndexError> {
        Ok(())
    }
}

fn seed_persisted_with_state(state: crate::IndexState) -> PersistedIndexes {
    let mut descriptor = IndexDescriptor::new(
        71,
        "hostile_seed_idx",
        710,
        SmallVec::new(),
        IndexKind::Vector(Box::new(VectorConfig {
            dim: 3,
            metric: VectorMetric::Cosine,
            backend: VectorBackendRef::InProcessHnsw {
                ef_construct: 64,
                m: 16,
            },
            quantization: Some(crate::kind::VectorQuantization::Sq8),
        })),
    );
    // Options bytes come from the crate's own options writer through the
    // production registry save path (`persist_bytes` below) — left empty
    // here on purpose; the save path fills them.
    descriptor.state = state;
    PersistedIndexes {
        next_id: 72,
        descriptors: vec![descriptor],
    }
}

fn seed_persisted() -> PersistedIndexes {
    seed_persisted_with_state(crate::IndexState::Ready)
}

fn seed_persisted_v2() -> PersistedIndexes {
    let mut persisted = seed_persisted();
    // The envelope writer carries whatever options bytes the fixture set;
    // this v2 fixture opts out of the options blob entirely, so the
    // quantization must be None too (decode of empty options yields None).
    persisted.descriptors[0].options.clear();
    if let IndexKind::Vector(config) = &mut persisted.descriptors[0].kind {
        config.quantization = None;
    }
    persisted
}

/// Persists `persisted` through the PRODUCTION registry save path
/// (`save_index2_metadata_with_pending`, which runs the crate's
/// `index_options::write` over every vector descriptor) and reads the
/// exact stored bytes back out of the store.
fn persist_bytes(persisted: PersistedIndexes) -> Vec<u8> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async move {
        let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
        let registry = IndexRegistry::new();
        registry.set_next_id(persisted.next_id);
        for descriptor in persisted.descriptors {
            registry
                .insert(Arc::new(HostileSeedBackend(descriptor)))
                .await
                .unwrap();
        }
        save_index2_metadata_with_pending(&registry, &store, None)
            .await
            .unwrap();
        store
            .get(meta_key_indexes().to_bytes().into())
            .await
            .unwrap()
            .to_vec()
    })
}

/// Canonical re-encode of a payload through the crate's envelope
/// encoder with the timestamp fixed to zero (canonical-byte control).
fn canonical_bytes(version: u16, persisted: &PersistedIndexes) -> Vec<u8> {
    MetaEnvelope {
        magic: ENVELOPE_MAGIC,
        version,
        written_at_nanos: 0,
        payload: persisted.clone(),
    }
    .encode()
    .unwrap()
}

/// Invariants every ACCEPTED decode must satisfy (no silent misparse):
/// the version is one the decoder accepts, the seed's `Ready` state survives,
/// and a v2 decode re-encodes to the seeded canonical bytes.
fn assert_accepted(
    where_at: &str,
    version: u16,
    persisted: PersistedIndexes,
    seeded_canonical: &[u8],
) {
    assert!(
        version == 1 || version == 2,
        "{where_at}: accepted version {version} outside 1..=2"
    );
    for descriptor in &persisted.descriptors {
        assert!(
            descriptor.state == crate::IndexState::Ready,
            "{where_at}: accepted descriptor state changed: {:?}",
            descriptor.state
        );
    }
    if version == 2 {
        let round_tripped = canonical_bytes(2, &persisted);
        assert_eq!(
            round_tripped, seeded_canonical,
            "{where_at}: v2 decode is not the canonical seeded payload"
        );
    }
}

/// Consume one field of ACTUAL writer bytes with the real Postcard decoder.
fn take_field<T>(rest: &mut &[u8]) -> T
where
    T: for<'de> Deserialize<'de>,
{
    let (value, tail) =
        postcard::take_from_bytes::<T>(rest).expect("walk the real writer bytes field by field");
    *rest = tail;
    value
}

/// Width of the Postcard varint at `offset` in actual writer bytes.
fn varint_width_at(bytes: &[u8], offset: usize) -> usize {
    let mut rest = &bytes[offset..];
    let _: u32 = take_field(&mut rest);
    bytes.len() - offset - rest.len()
}

/// Field boundaries of the `_m.idx` blob, derived by walking the ACTUAL writer
/// bytes: `[magic: 4][version: u16][written_at_nanos: u64]` then the Postcard
/// payload `PersistedIndexes { next_id: u32, descriptors: Vec<IndexDescriptor> }`
/// whose single descriptor is `id, name, name_interned, paths, kind,
/// created_at_nanos, options, state`, in that order.
struct Layout {
    next_id: usize,
    count: usize,
    count_len: usize,
    name: usize,
}

fn parse_layout(bytes: &[u8]) -> Layout {
    assert_eq!(
        &bytes[..4],
        &ENVELOPE_MAGIC,
        "walker precondition: this blob must be the current generation, got {:?}",
        &bytes[..4]
    );
    let version = u16::from_le_bytes([bytes[VERSION_OFFSET], bytes[VERSION_OFFSET + 1]]);
    assert!(
        version == 1 || version == 2,
        "walker precondition: payload schema version {version}"
    );

    let mut rest = &bytes[ENVELOPE_HEADER_LEN..];
    let next_id = bytes.len() - rest.len();
    let _: u32 = take_field(&mut rest); // next_id
    let count = bytes.len() - rest.len();
    let declared: u32 = take_field(&mut rest);
    assert_eq!(
        declared, 1,
        "walker precondition: one descriptor in the seed"
    );
    let count_len = bytes.len() - rest.len() - count;
    let _: u32 = take_field(&mut rest); // descriptor id
    let name = bytes.len() - rest.len();
    let name_value: String = take_field(&mut rest);
    let name_len = varint_width_at(bytes, name);
    assert_eq!(
        bytes.len() - rest.len() - name,
        name_len + name_value.len(),
        "walker precondition: the name field is one length prefix plus its bytes"
    );
    Layout {
        next_id,
        count,
        count_len,
        name,
    }
}

fn assert_layout(bytes: &[u8]) {
    let layout = parse_layout(bytes);
    assert!(layout.next_id < layout.count);
    assert!(layout.count < layout.name);
}

fn run_decode(bytes: Vec<u8>) -> Result<(u16, PersistedIndexes), DbError> {
    decode_persisted_indexes_with_version(&bytes)
}

/// Structured-random payload: bounded counts, names and options
/// serialized through the crate's own encoders, so no hostile count
/// sits in the uncatchable mid-band allocation-abort window.
fn structured_persisted(rng: &mut Xorshift64Star) -> (u16, PersistedIndexes) {
    let count = rng.next_len(4);
    let mut descriptors = Vec::new();
    for _ in 0..=count {
        let name_len = rng.next_len(24);
        let mut name_bytes = vec![0u8; name_len];
        rng.fill_bytes(&mut name_bytes);
        let name: String = name_bytes
            .into_iter()
            .map(|b| char::from(b' ' + (b % 64)))
            .collect();
        let mut options = vec![0u8; rng.next_len(32)];
        rng.fill_bytes(&mut options);
        clamp_msgpack_length_markers(&mut options);
        let kind = if rng.next_u64() & 1 == 0 {
            IndexKind::Btree {
                unique: rng.next_u64() & 1 == 0,
            }
        } else {
            IndexKind::Vector(Box::new(VectorConfig {
                dim: (rng.next_u64() % 64) as u32,
                metric: VectorMetric::L2,
                backend: VectorBackendRef::InProcessHnsw {
                    ef_construct: 16,
                    m: 8,
                },
                quantization: None,
            }))
        };
        let mut descriptor = IndexDescriptor::new(
            (rng.next_u64() & 0xFFFF) as u32,
            name.as_str(),
            rng.next_u64(),
            SmallVec::new(),
            kind,
        );
        descriptor.options = options;
        descriptors.push(descriptor);
    }
    let persisted = PersistedIndexes {
        next_id: (rng.next_u64() & 0xFFFF) as u32,
        descriptors,
    };
    let version = if rng.next_u64() & 1 == 0 { 1 } else { 2 };
    (version, persisted)
}

/// Structured-random hostile blob: a real envelope around a bounded
/// payload, with a randomized header (magic/version) half the time.
fn structured_blob(rng: &mut Xorshift64Star) -> (Vec<u8>, Vec<u8>) {
    let (version, payload) = structured_persisted(rng);
    let expected_canonical = canonical_bytes(version, &payload);
    let mut blob = MetaEnvelope::new_with_version(version, payload)
        .encode()
        .unwrap();
    if rng.next_u64() & 1 == 0 {
        let mut header = [0u8; 6];
        rng.fill_bytes(&mut header);
        blob[..6].copy_from_slice(&header);
    }
    (blob, expected_canonical)
}

#[test]
fn accepted_round_trip_and_canonical_control() {
    let seeded = seed_persisted();
    let bytes = persist_bytes(seeded.clone());
    assert_layout(&bytes);
    // The vector descriptor's quantization must have been written into
    // the options blob by the save path and decoded back; assert ALL
    // relevant decoded fields, not a projection.
    let (version, decoded) = decode_persisted_indexes_with_version(&bytes).unwrap();
    let expected = &seeded.descriptors[0];
    assert_eq!(version, 1);
    assert_eq!(decoded.next_id, 72);
    assert_eq!(decoded.descriptors.len(), 1);
    let descriptor = &decoded.descriptors[0];
    assert_eq!(descriptor.id, expected.id);
    assert_eq!(descriptor.name, expected.name);
    assert_eq!(descriptor.name_interned, expected.name_interned);
    assert_eq!(descriptor.created_at_nanos, expected.created_at_nanos);
    assert_eq!(descriptor.paths, expected.paths);
    assert_eq!(descriptor.state, crate::IndexState::Ready);
    assert!(
        !descriptor.options.is_empty(),
        "save path must write a non-empty options blob"
    );
    match &decoded.descriptors[0].kind {
        IndexKind::Vector(config) => {
            assert_eq!(
                config.quantization,
                Some(crate::kind::VectorQuantization::Sq8)
            );
            let expected_config = match &expected.kind {
                IndexKind::Vector(config) => config,
                other => panic!("unexpected seed kind {other:?}"),
            };
            assert_eq!(config.dim, expected_config.dim);
            assert_eq!(config.metric, expected_config.metric);
            match (&config.backend, &expected_config.backend) {
                (
                    crate::kind::VectorBackendRef::InProcessHnsw { ef_construct, m },
                    crate::kind::VectorBackendRef::InProcessHnsw {
                        ef_construct: ef_expected,
                        m: m_expected,
                    },
                ) => {
                    assert_eq!(ef_construct, ef_expected);
                    assert_eq!(m, m_expected);
                }
            }
        }
        other => panic!("unexpected kind {other:?}"),
    }
    // Canonical stability: re-encode the decoded value and compare with a
    // seed rebuilt with the writer-produced options bytes (everything else
    // must equal the seed field-for-field).
    let mut seed_with_written_options = seeded.clone();
    seed_with_written_options.descriptors[0].options = descriptor.options.clone();
    assert_eq!(
        canonical_bytes(version, &decoded),
        canonical_bytes(version, &seed_with_written_options),
        "round-trip is not canonical-byte stable"
    );
}

#[test]
fn v2_writer_seed_round_trip() {
    let seeded = seed_persisted_v2();
    // v1 bytes are produced by the save writer. v2 uses the envelope
    // writer directly because the production save path selects v2 only
    // for identity-v2 descriptors, which this fixture does not contain.
    let bytes = MetaEnvelope::new_with_version(2, seeded.clone())
        .encode()
        .unwrap();
    let (version, decoded) = decode_persisted_indexes_with_version(&bytes).unwrap();
    assert_eq!(version, 2);
    assert_eq!(canonical_bytes(2, &decoded), canonical_bytes(2, &seeded));
}

/// The removed `SDB2` envelope of the pre-#2208 generation, exactly as bincode
/// 1.3 wrote it for a pre-`state` descriptor list:
/// `{ next_id: 8, descriptors: [ { id: 7, name: "users_email",
/// name_interned: 42, paths: [[1, 2, 3]], kind: IndexKind::Btree { unique:
/// false }, created_at_nanos: 1_700_000_000_000, options: [] } ] }`.
///
/// bincode 1.3 fixint layout: `u32` = 4 bytes LE, `u64` = 8 bytes LE,
/// sequence/`String`/`Vec` length = `u64` LE prefix, enum variant = `u32` LE.
const LEGACY_PRE_STATE_SDB2: &[u8] = &[
    b'S', b'D', b'B', b'2', // magic "SDB2"
    0x01, 0x00, // version = 1 (u16 LE)
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // written_at_nanos = 0 (u64 LE)
    0x08, 0x00, 0x00, 0x00, // payload next_id = 8 (u32 LE)
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // descriptor count = 1
    0x07, 0x00, 0x00, 0x00, // id = 7 (u32 LE)
    0x0b, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // name length = 11
    b'u', b's', b'e', b'r', b's', b'_', b'e', b'm', b'a', b'i', b'l', // "users_email"
    0x2a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // name_interned = 42 (u64 LE)
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // paths length = 1
    0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // path[0] length = 3
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // path[0][0] = 1 (u64 LE)
    0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // path[0][1] = 2 (u64 LE)
    0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // path[0][2] = 3 (u64 LE)
    0x00, 0x00, 0x00, 0x00, // kind = IndexKind::Btree (variant index 0, u32 LE)
    0x00, // unique = false
    0x00, 0x68, 0xe5, 0xcf, 0x8b, 0x01, 0x00, 0x00, // created_at_nanos = 1_700_000_000_000
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // options = [] (length 0)
];

/// The trailing field `IndexDescriptor` gained after that shape:
/// `state: IndexState::Ready`, whose bincode encoding is the enum variant index
/// `0` as a `u32` LE.
const LEGACY_STATE_READY: [u8; 4] = [0x00; 4];

/// The pre-`state` shadow shape (#2208 removed its forward-compat fallback):
/// such a blob carried the `SDB2` magic of the bincode generation, so it is
/// refused as an unsupported old format before any payload byte is read — in
/// BOTH its current-shape and pre-`state`-shadow form. The alpha has no
/// in-place upgrade path; data is exported with the previous release.
#[test]
fn sdb2_bincode_bodies_are_typed_old_format_refusals() {
    // The current shape is the same legacy body plus the trailing `state`
    // field: the only difference between the two pre-#2208 generations.
    let current_shape = [LEGACY_PRE_STATE_SDB2, &LEGACY_STATE_READY[..]].concat();

    for (name, bytes) in [
        ("pre-state-bincode", LEGACY_PRE_STATE_SDB2.to_vec()),
        ("current-state-bincode", current_shape),
    ] {
        let outcome = assert_case(name, None, &bytes, || run_decode(bytes.clone()));
        assert!(
            outcome.refused_as(&[DbErrorKind::Internal]),
            "{name}: an SDB2 body must be a typed Internal refusal; {}",
            outcome.diagnostic("decode")
        );
        let text = run_decode(bytes).unwrap_err().to_string();
        for needle in ["unsupported old format", "export", "import"] {
            assert!(
                text.contains(needle),
                "{name}: old-format refusal must name the remedy: {needle:?} missing from {text:?}"
            );
        }
    }
}

#[test]
fn bad_magic_and_future_version_refused_typed() {
    let seeded = seed_persisted();
    let mut magic_break = persist_bytes(seeded.clone());
    magic_break[0] = b'X';
    let outcome = assert_case("bad-magic", None, &magic_break, || {
        run_decode(magic_break.clone())
    });
    assert!(
        outcome.refused_as(&[DbErrorKind::Internal]),
        "bad-magic: typed Internal refusal expected; {}",
        outcome.diagnostic("bad-magic")
    );

    let mut future = persist_bytes(seeded.clone());
    future[VERSION_OFFSET..VERSION_OFFSET + 2].copy_from_slice(&3u16.to_le_bytes());
    let outcome = assert_case(
        "future-version",
        Some((VERSION_OFFSET, Some(3))),
        &future,
        || run_decode(future.clone()),
    );
    assert!(
        outcome.refused_as(&[DbErrorKind::Internal]),
        "future-version: typed Internal refusal expected; {}",
        outcome.diagnostic("future-version")
    );
}

/// GREEN regression (strict production path): the `_m.idx` payload is the
/// WHOLE record, so it is read through the exact door — a persisted envelope
/// with a trailing byte is refused as a typed Internal error instead of
/// silently decoding the payload prefix.
#[test]
fn persisted_envelope_trailing_bytes_strictly_refused() {
    let seeded = seed_persisted();
    let mut trailing = persist_bytes(seeded);
    trailing.push(0xff);
    let outcome = assert_case("envelope-trailing", None, &trailing, || {
        run_decode(trailing.clone())
    });
    assert!(
        outcome.refused_as(&[DbErrorKind::Internal]),
        "persisted envelope trailing bytes must be a typed refusal: {}",
        outcome.diagnostic("decode")
    );
}

#[test]
fn mutation_matrix_replacements_and_prefixes() {
    let seeded = seed_persisted();
    let bytes = persist_bytes(seeded.clone());
    let control = decode_persisted_indexes_with_version(&bytes).unwrap().1;
    let v2_seeded = seed_persisted_v2();
    let v2_bytes = MetaEnvelope::new_with_version(2, v2_seeded.clone())
        .encode()
        .unwrap();
    let v2_control = decode_persisted_indexes_with_version(&v2_bytes).unwrap().1;
    let label = |kind: &str, off: usize, byte: Option<u8>| -> String {
        match byte {
            Some(b) => format!("{kind}@{off}={b:#04x}"),
            None => format!("{kind}@{off}"),
        }
    };
    for (seed_name, seed_bytes, original) in [
        ("v1", bytes.as_slice(), &control),
        ("v2", v2_bytes.as_slice(), &v2_control),
    ] {
        let layout = parse_layout(seed_bytes);
        for_each_replacement(seed_bytes, |offset, byte, mutated| {
            let name = label(seed_name, offset, Some(byte));
            let outcome = assert_case(&name, Some((offset, Some(byte))), &mutated, || {
                run_decode(mutated.clone())
            });
            if offset < ENVELOPE_HEADER_LEN {
                if offset < VERSION_OFFSET + 2 {
                    // Magic and payload schema version: nothing decodes.
                    assert!(
                        outcome.refused_as(&[DbErrorKind::Internal]),
                        "{name}: header refusal must be typed Internal; {}",
                        outcome.input_diagnostic
                    );
                    return;
                }
                // `written_at_nanos` is metadata only: the payload decodes
                // unchanged.
                assert!(
                    outcome.accepted(),
                    "{name}: a timestamp byte must not change decodability; {}",
                    outcome.diagnostic("decode")
                );
                let (version, decoded) = run_decode(mutated.clone()).unwrap();
                assert_eq!(
                    canonical_bytes(version, &decoded),
                    canonical_bytes(version, original),
                    "{name}: a timestamp byte changed the decoded metadata"
                );
                return;
            }
            // The descriptor-count prefix decides the parse shape: any other
            // count over-reads EOF or leaves trailing bytes — both typed
            // refusals, whatever the replacement byte.
            let count_window = layout.count..layout.count + layout.count_len;
            if count_window.contains(&offset) {
                assert!(
                    outcome.refused_as(&[DbErrorKind::Internal]),
                    "{name}: descriptor-count mutation must be a typed Internal refusal; {}",
                    outcome.diagnostic("decode")
                );
                return;
            }
            // Payload bytes: a mutation either refuses typed or decodes to a
            // value that must itself re-encode/decode to the SAME value — the
            // decoder must never be self-inconsistent.
            if outcome.accepted() {
                let (version, decoded) = run_decode(mutated.clone()).unwrap();
                let re_encoded = canonical_bytes(version, &decoded);
                let (version_again, decoded_again) = run_decode(re_encoded.clone()).unwrap();
                assert_eq!(
                    version_again, version,
                    "{name}: canonical re-encode changed the version"
                );
                assert_eq!(
                    canonical_bytes(version_again, &decoded_again),
                    re_encoded,
                    "{name}: canonical re-encode/decode is not value-stable"
                );
            } else {
                // A payload byte can also land in a descriptor's `options`
                // blob, whose MessagePack decode is a typed `Codec` refusal.
                assert!(
                    outcome.refused_as(&[DbErrorKind::Internal, DbErrorKind::Codec]),
                    "{name}: payload refusal must be typed (Internal or Codec); {}",
                    outcome.input_diagnostic
                );
            }
        });
        // Every proper prefix is refused typed: the header is fixed-width and
        // the payload is read through the exact door, so neither a half header
        // nor a half payload can decode.
        for_each_prefix(seed_bytes, |kept, mutated| {
            let name = label(seed_name, kept, None);
            let outcome = assert_case(&name, Some((kept, None)), &mutated, || {
                run_decode(mutated.clone())
            });
            assert!(
                outcome.refused_as(&[DbErrorKind::Internal]),
                "{name}: truncated blob must be a typed Internal refusal: {}",
                outcome.diagnostic(&format!("{outcome:?}"))
            );
        });
    }
}

#[test]
fn inflated_length_prefixes_refuse_typed() {
    let seeded = seed_persisted();
    let bytes = persist_bytes(seeded);
    let layout = parse_layout(&bytes);

    // A same-width `next_id` change decodes as the new value and moves nothing
    // else: varints are positional-free, so this proves the field boundary the
    // walker derived.
    let mut next_id = bytes.clone();
    overwrite_varint(&mut next_id, layout.next_id, &[0x7f]);
    let outcome = assert_case("next-id", None, &next_id, || run_decode(next_id.clone()));
    assert!(
        outcome.accepted(),
        "a same-width next_id change must decode: {}",
        outcome.diagnostic("decode")
    );
    let (version, decoded) = run_decode(next_id).unwrap();
    assert_eq!(version, 1);
    assert_eq!(decoded.next_id, 0x7f);

    // Count +1 (one entry too many) and the widest declared counts run under
    // the 4 MiB counting allocator: serde's `cautious` caps each hinted
    // collection's preallocation at MAX_PREALLOC_BYTES = 1 MiB, so the
    // structural refusal is observable — never an eprintln-only unrun band.
    for (name, varint) in [
        ("desc-len-two", VARINT_TWO.as_slice()),
        ("desc-len-max", VARINT_MAX_U32.as_slice()),
    ] {
        let mut inflated = bytes.clone();
        overwrite_varint(&mut inflated, layout.count, varint);
        let outcome = assert_case(name, None, &inflated, || run_decode(inflated.clone()));
        assert!(
            outcome.refused_as(&[DbErrorKind::Internal]),
            "{name}: inflated descriptor count must be a typed Internal refusal; {}",
            outcome.diagnostic("decode")
        );
    }

    // The per-descriptor NAME length is not pinned here: shortening it shifts
    // the following fields, which may legitimately land on another valid
    // parse. Those offsets are covered by `mutation_matrix_replacements_and_
    // prefixes`, which accepts such a decode only when it is value-stable.
}

#[test]
fn random_structured_inputs_refuse_or_round_trip() {
    let mut rng = Xorshift64Star::new(SEED_PERSISTENCE_RANDOM);
    for case_index in 0..RANDOM_CASES {
        let (blob, expected_canonical) = structured_blob(&mut rng);
        let outcome = assert_case("random", None, &blob, || run_decode(blob.clone()));
        match (&outcome.error, outcome.accepted()) {
            (Some(_), _) => assert!(
                outcome.refused_as(&[DbErrorKind::Internal, DbErrorKind::Codec]),
                "random case {case_index}: refusal must be typed (Internal or Codec); {}",
                outcome.input_diagnostic
            ),
            (None, true) => {
                let (version, decoded): (u16, PersistedIndexes) = run_decode(blob.clone()).unwrap();
                assert_eq!(
                    canonical_bytes(version, &decoded),
                    expected_canonical,
                    "random case {case_index}: accepted payload differs from independently generated structured value; {}",
                    outcome.input_diagnostic
                );
                assert_accepted(
                    &format!("random case {case_index}"),
                    version,
                    decoded,
                    &expected_canonical,
                );
            }
            (None, false) => {
                panic!(
                    "random case {case_index}: outcome neither accepted nor refused; {}",
                    outcome.input_diagnostic
                )
            }
        }
    }
}

#[test]
fn refusal_leaves_persisted_state_untouched() {
    let seeded = seed_persisted();
    let bytes = persist_bytes(seeded);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
        let key: shamir_storage::types::RecordKey = meta_key_indexes().to_bytes().into();
        store
            .set(key.clone(), Bytes::from(bytes.clone()))
            .await
            .unwrap();
        let control = decode_persisted_indexes_with_version(&bytes).unwrap().1;
        assert_eq!(control.descriptors.len(), 1);
        assert_eq!(control.descriptors[0].id, 71);
        assert_eq!(control.descriptors[0].name, "hostile_seed_idx");
        assert_eq!(control.descriptors[0].name_interned, 710);
        assert_eq!(control.next_id, 72);
        // Hostile rewrite of the same key, then refusal observation.
        let mut hostile = bytes.clone();
        hostile[0] = b'X';
        store
            .set(key.clone(), Bytes::from(hostile.clone()))
            .await
            .unwrap();
        let refused = decode_persisted_indexes_with_version(&hostile);
        assert!(refused.is_err(), "hostile blob must be refused");
        let other_key: shamir_storage::types::RecordKey =
            RecordId::system("_m.idx.other").to_bytes().into();
        let other_bytes = bytes.clone();
        store
            .set(other_key.clone(), Bytes::from(other_bytes.clone()))
            .await
            .unwrap();
        assert_eq!(
            store.get(other_key).await.unwrap().as_ref(),
            other_bytes.as_slice()
        );
        let stored = store.get(key.clone()).await.unwrap().to_vec();
        assert_eq!(stored, hostile, "refusal must not rewrite stored bytes");
        let decoded_again = decode_persisted_indexes_with_version(&bytes).unwrap().1;
        assert_eq!(decoded_again.descriptors[0].id, 71);
        assert_eq!(decoded_again.descriptors[0].name, "hostile_seed_idx");
    });
}
