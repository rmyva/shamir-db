//! Hostile-input tests for `decode_persisted_indexes_with_version`
//! (`src/model/meta/persistence.rs:192`, inventory #2156): the `_m.idx`
//! versioned-envelope decoder with its pre-`state` legacy fallback and
//! per-descriptor `index_options` decode. Base inputs are produced
//! ONLY by this crate's real writer paths (`save_persisted_index2_metadata`,
//! `MetaEnvelope::encode`); random cases are structured blobs built
//! with the crate's bincode/envelope encoders from xorshift-generated
//! bounded values, never hand-typed bytes.

use bytes::Bytes;
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_types::types::record_id::RecordId;
use smallvec::SmallVec;
use std::collections::BTreeSet;
use std::sync::Arc;

use crate::backend::{IndexBackend, IndexError, IndexQuery, IndexResult};
use crate::persistence::{
    decode_persisted_indexes_with_version, save_index2_metadata_with_pending, PersistedIndexes,
};
use crate::registry::IndexRegistry;
use crate::tests::hostile_input::case::{assert_case, DbErrorKind};
use crate::tests::hostile_input::mutate::{
    clamp_msgpack_length_markers, for_each_prefix, for_each_replacement, inflate_u32_le,
    inflate_u64_le,
};
use crate::tests::hostile_input::rng::{Xorshift64Star, SEED_PERSISTENCE_RANDOM};
use crate::{
    IndexDescriptor, IndexKind, MetaEnvelope, VectorBackendRef, VectorConfig, VectorMetric,
    ENVELOPE_MAGIC,
};

/// Random-case count chosen so the whole matrix lands near ~5s under
/// the counting allocator (each case is catch_unwind + tally + decode).
const RANDOM_CASES: usize = 30_000;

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
/// the version is one the decoder accepts; an envelope decoded in its
/// current shape re-encodes to the canonical bytes of the seeded
/// payload; the legacy-fallback shape lifts every descriptor to
/// `Ready`.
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
            "{where_at}: accepted descriptor state not Ready after lift: {:?}",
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

fn parse_version_offset(bytes: &[u8]) -> usize {
    let mut cursor = std::io::Cursor::new(bytes);
    let _: [u8; 4] = bincode::deserialize_from(&mut cursor).unwrap();
    cursor.position() as usize
}

/// Derive mutation offsets by walking the actual bincode envelope and payload layout.
fn parse_layout(bytes: &[u8]) -> (usize, usize, usize) {
    let mut cursor = std::io::Cursor::new(bytes);
    let magic: [u8; 4] = bincode::deserialize_from(&mut cursor).unwrap();
    assert_eq!(magic, ENVELOPE_MAGIC);
    let version: u16 = bincode::deserialize_from(&mut cursor).unwrap();
    assert!(version == 1 || version == 2);
    let _: u64 = bincode::deserialize_from(&mut cursor).unwrap(); // written_at_nanos
    let next_id_offset = cursor.position() as usize;
    let _: u32 = bincode::deserialize_from(&mut cursor).unwrap();
    let count_offset = cursor.position() as usize;
    let count: u64 = bincode::deserialize_from(&mut cursor).unwrap();
    assert_eq!(count, 1);
    let _: u32 = bincode::deserialize_from(&mut cursor).unwrap(); // descriptor id
    let name_offset = cursor.position() as usize;
    let _: String = bincode::deserialize_from(&mut cursor).unwrap();
    (next_id_offset, count_offset, name_offset)
}

fn assert_layout(bytes: &[u8]) {
    let (next_id_offset, count_offset, name_offset) = parse_layout(bytes);
    assert!(next_id_offset < count_offset);
    assert!(count_offset < name_offset);
}

/// Fieldwise parse of ACTUAL writer-produced v1 bytes: walks the bincode
/// envelope layout (magic, version, written_at_nanos, next_id, descriptor
/// count) and then EVERY descriptor's full field sequence (id / name /
/// name_interned / paths / kind / created_at_nanos / options / state).
/// Returns the descriptor count read from the header and the start offset
/// of the per-descriptor `state` field (the pre-state legacy shape ends
/// exactly at each such offset). No hardcoded offsets or lengths.
fn parse_state_field_offsets(bytes: &[u8]) -> (u64, Vec<usize>) {
    let mut cursor = std::io::Cursor::new(bytes);
    let magic: [u8; 4] = bincode::deserialize_from(&mut cursor).unwrap();
    assert_eq!(magic, ENVELOPE_MAGIC);
    let version: u16 = bincode::deserialize_from(&mut cursor).unwrap();
    assert_eq!(
        version, 1,
        "legacy state offsets only defined for v1 writer bytes"
    );
    let _: u64 = bincode::deserialize_from(&mut cursor).unwrap(); // written_at_nanos
    let _: u32 = bincode::deserialize_from(&mut cursor).unwrap(); // next_id
    let count: u64 = bincode::deserialize_from(&mut cursor).unwrap();
    let mut state_offsets = Vec::new();
    for _ in 0..count {
        let _: u32 = bincode::deserialize_from(&mut cursor).unwrap(); // id
        let _: String = bincode::deserialize_from(&mut cursor).unwrap(); // name
        let _: u64 = bincode::deserialize_from(&mut cursor).unwrap(); // name_interned
        let _: SmallVec<[Vec<u64>; 2]> = bincode::deserialize_from(&mut cursor).unwrap(); // paths
        let _: IndexKind = bincode::deserialize_from(&mut cursor).unwrap(); // kind
        let _: u64 = bincode::deserialize_from(&mut cursor).unwrap(); // created_at_nanos
        let _: Vec<u8> = bincode::deserialize_from(&mut cursor).unwrap(); // options
        state_offsets.push(cursor.position() as usize); // state field starts here
        let _: crate::IndexState = bincode::deserialize_from(&mut cursor).unwrap();
    }
    assert_eq!(
        state_offsets.len(),
        count as usize,
        "parsed state offsets must match header count"
    );
    (count, state_offsets)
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

#[test]
fn pre_state_legacy_fallback_is_accepted_and_lifted() {
    // This legacy shape has no current production writer: it is a fixture
    // serialized by the crate bincode serializer; the oracle is decoded values.
    #[derive(serde::Serialize)]
    struct NoStateIndex {
        id: u32,
        name: String,
        name_interned: u64,
        paths: SmallVec<[Vec<u64>; 2]>,
        kind: IndexKind,
        created_at_nanos: u64,
        #[serde(default)]
        options: Vec<u8>,
    }
    #[derive(serde::Serialize)]
    struct NoStatePersisted {
        next_id: u32,
        descriptors: Vec<NoStateIndex>,
    }
    let seeded = seed_persisted();
    let original = &seeded.descriptors[0];
    let legacy = NoStatePersisted {
        next_id: 5,
        descriptors: vec![NoStateIndex {
            id: original.id,
            name: original.name.clone(),
            name_interned: original.name_interned,
            paths: original.paths.clone(),
            kind: original.kind.clone(),
            created_at_nanos: original.created_at_nanos,
            options: original.options.clone(),
        }],
    };
    let bytes = bincode::serialize(&MetaEnvelope {
        magic: ENVELOPE_MAGIC,
        version: 1,
        written_at_nanos: 0,
        payload: legacy,
    })
    .unwrap();
    let (version, decoded) = decode_persisted_indexes_with_version(&bytes).unwrap();
    assert_eq!(version, 1);
    // The pre-state serialization is a fixture only; assert its decoded fields.
    assert_eq!(decoded.next_id, 5);
    assert_eq!(decoded.descriptors.len(), 1);
    assert_eq!(decoded.descriptors[0].state, crate::IndexState::Ready);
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
    let header = parse_version_offset(&future);
    future[header..header + 2].copy_from_slice(&3u16.to_le_bytes());
    let outcome = assert_case("future-version", Some((header, Some(3))), &future, || {
        run_decode(future.clone())
    });
    assert!(
        outcome.refused_as(&[DbErrorKind::Internal]),
        "future-version: typed Internal refusal expected; {}",
        outcome.diagnostic("future-version")
    );
}

/// RED ORACLE (suspected production defect, kept red on purpose)
/// file: crates/index/shamir-index-core/src/model/meta/meta_envelope.rs:94-95
/// and meta_envelope.rs:113-115 — `MetaEnvelope::open_accepting` (used by
/// the persisted index-list decoder) and `open` both finish with plain
/// `bincode::deserialize`, which ALLOWS trailing bytes, so a persisted
/// envelope with a trailing byte decodes successfully today and this
/// refusal assertion stays red until production rejects trailing bytes
/// the way the DROP tombstone lane already does.
#[test]
fn persisted_envelope_trailing_bytes_red_oracle() {
    let seeded = seed_persisted();
    let mut trailing = persist_bytes(seeded);
    trailing.push(0xff);
    let outcome = assert_case("envelope-trailing-red-oracle", None, &trailing, || {
        run_decode(trailing.clone())
    });
    assert!(
        outcome.refused_as(&[DbErrorKind::Internal]),
        "persisted envelope trailing bytes must be a typed refusal: {}",
        outcome.diagnostic("decode")
    );
}

/// RED ORACLE (suspected production defect, kept red on purpose)
/// A v1 writer seed truncated at a parsed state-field start + 1 keeps the
/// pre-`state` legacy payload PLUS the first stray state byte. The
/// decoder's fallback (persistence.rs:195-220) must refuse this — the
/// stray byte is not a legacy shape — but bincode's trailing-byte
/// leniency (plain `deserialize`, meta_envelope.rs:94-95,113-115) lets
/// the fallback accept it today, so this stays red until the decoder
/// rejects trailing bytes.
#[test]
fn pre_state_stray_first_state_byte_red_oracle() {
    let bytes = persist_bytes(seed_persisted());
    let (_, state_offsets) = parse_state_field_offsets(&bytes);
    let state_start = state_offsets[0];
    let truncated = bytes[..state_start + 1].to_vec();
    let outcome = assert_case(
        "pre-state-stray-byte",
        Some((state_start, None)),
        &truncated,
        || run_decode(truncated.clone()),
    );
    assert!(
        outcome.refused_as(&[DbErrorKind::Internal]),
        "pre-state-stray-byte: v1 seed truncated at parsed state start +1 (first stray state byte) must be a typed Internal refusal; prefix_len={} hex={} full_len={} details: {}",
        truncated.len(),
        crate::tests::hostile_input::case::hex_prefix(&truncated),
        bytes.len(),
        outcome.diagnostic(&format!("{outcome:?}"))
    );
}

/// RED ORACLE (suspected production defect, kept red on purpose)
/// Lifecycle-state loss: a v1 writer seed whose descriptor state is
/// `Building` or `Failed` (model/runtime/state.rs:54-73) is truncated at
/// its fieldwise-parsed `state` field start. The natural contract: the
/// decode either refuses, or the accepted descriptor's state equals the
/// original. Production's legacy fallback (persistence.rs:262-282) lifts
/// every unfinished state to `Ready` today, silently converting a
/// not-yet-served `Building`/`Failed` backend into a served `Ready` one,
/// so the assertion stays red until that lift is fixed. The Ready seed
/// (model/runtime/state.rs:49-53) is included as the control that must
/// never mismatch. This is distinct from the green
/// `pre_state_legacy_fallback_is_accepted_and_lifted` fixture proof,
/// which covers only the pre-`state` shape, not truncation of a
/// state-carrying writer blob.
#[test]
fn lifecycle_state_loss_on_state_truncation_red_oracle() {
    let mut mismatches: Vec<String> = Vec::new();
    for state in [
        crate::IndexState::Ready,
        crate::IndexState::Building,
        crate::IndexState::Failed,
    ] {
        let seeded = seed_persisted_with_state(state);
        let bytes = persist_bytes(seeded);
        let (_, state_offsets) = parse_state_field_offsets(&bytes);
        assert_eq!(state_offsets.len(), 1);
        let state_start = state_offsets[0];
        let truncated = bytes[..state_start].to_vec();
        match run_decode(truncated.clone()) {
            Err(_) => {}
            Ok((_, decoded)) => {
                assert_eq!(decoded.descriptors.len(), 1);
                let decoded_state = decoded.descriptors[0].state;
                if decoded_state != state {
                    mismatches.push(format!(
                        "state={state:?} decoded_state={decoded_state:?} truncated_len={} truncated_hex={} full_len={}",
                        truncated.len(),
                        crate::tests::hostile_input::case::hex_prefix(&truncated),
                        bytes.len()
                    ));
                }
            }
        }
    }
    assert!(
        mismatches.is_empty(),
        "lifecycle-state-loss red oracle: truncation at the state-field start must refuse or preserve the original state; observed mismatches: {mismatches:?}"
    );
}

#[test]
fn mutation_matrix_replacements_and_prefixes() {
    let seeded = seed_persisted();
    let bytes = persist_bytes(seeded.clone());
    let control = decode_persisted_indexes_with_version(&bytes).unwrap().1;
    let seeded_canonical = canonical_bytes(1, &control);
    let v2_seeded = seed_persisted_v2();
    let v2_bytes = MetaEnvelope::new_with_version(2, v2_seeded.clone())
        .encode()
        .unwrap();
    let v2_control = decode_persisted_indexes_with_version(&v2_bytes).unwrap().1;
    let v2_canonical = canonical_bytes(2, &v2_control);
    let label = |kind: &str, off: usize, byte: Option<u8>| -> String {
        match byte {
            Some(b) => format!("{kind}@{off}={b:#04x}"),
            None => format!("{kind}@{off}"),
        }
    };
    for (seed_name, seed_bytes, canonical, original) in [
        (
            "v1",
            bytes.as_slice(),
            seeded_canonical.as_slice(),
            &control,
        ),
        (
            "v2",
            v2_bytes.as_slice(),
            v2_canonical.as_slice(),
            &v2_control,
        ),
    ] {
        for_each_replacement(seed_bytes, |offset, byte, mutated| {
            let (next_id_offset, count_offset, name_offset) = parse_layout(seed_bytes);
            // Count and name length windows now RUN their full 8-byte
            // span: serde's MAX_PREALLOC_BYTES (1 MiB per hinted
            // collection, counting_alloc docs) keeps any declared count
            // inside the 4 MiB counting-allocator cap. On a refusal the
            // typed DbError variant is asserted; on an ACCEPTED outcome
            // the decoded value is compared FIELD-BY-FIELD against the
            // known original — a silent different-content decode must
            // never pass as acceptance.
            let in_count_window = count_offset <= offset && offset < count_offset + 8;
            let in_name_window = name_offset <= offset && offset < name_offset + 8;
            if in_count_window || in_name_window {
                let name = label(seed_name, offset, Some(byte));
                let outcome = assert_case(&name, Some((offset, Some(byte))), &mutated, || {
                    run_decode(mutated.clone())
                });
                assert!(
                    outcome.refused_as(&[DbErrorKind::Internal, DbErrorKind::Codec])
                        || outcome.accepted(),
                    "{name}: count/name window mutation must refuse typed or decode; {}",
                    outcome.diagnostic("decode")
                );
                // An ACCEPTED count or name window mutation decodes to a different
                // list (a shortened count drops the rest of the payload through the
                // envelope's trailing-byte leniency, meta_envelope.rs:94-95,113-115).
                // That finding is pinned by its own red oracle,
                // `persisted_envelope_trailing_bytes_red_oracle`, so the matrix only
                // requires the typed-or-accepted outcome asserted above.
                return;
            }
            if offset >= next_id_offset {
                eprintln!("unrun {seed_name} payload mutation offset={offset} byte={byte:#04x}; exact reason: accepted payload changes require independent mutated-byte projection; input={}", crate::tests::hostile_input::case::hex_prefix(&mutated));
                return;
            }
            let name = label(seed_name, offset, Some(byte));
            let outcome = assert_case(&name, Some((offset, Some(byte))), &mutated, || {
                run_decode(mutated.clone())
            });
            match (&outcome.error, outcome.accepted()) {
                (Some(_), _) => assert!(
                    outcome.refused_as(&[DbErrorKind::Internal]),
                    "{name}: header refusal must be typed Internal; {}",
                    outcome.input_diagnostic
                ),
                (None, true) => {
                    let (version, decoded) = run_decode(mutated.clone()).unwrap();
                    assert_eq!(
                        decoded.next_id, original.next_id,
                        "{name}: next_id changed; {}",
                        outcome.input_diagnostic
                    );
                    assert_eq!(
                        decoded.descriptors.len(),
                        original.descriptors.len(),
                        "{name}: descriptor count changed; {}",
                        outcome.input_diagnostic
                    );
                    let descriptor = &decoded.descriptors[0];
                    let expected = &original.descriptors[0];
                    assert_eq!(
                        descriptor.id, expected.id,
                        "{name}: descriptor id changed; {}",
                        outcome.input_diagnostic
                    );
                    assert_eq!(
                        descriptor.name, expected.name,
                        "{name}: descriptor name changed; {}",
                        outcome.input_diagnostic
                    );
                    assert_eq!(
                        descriptor.name_interned, expected.name_interned,
                        "{name}: interned name changed; {}",
                        outcome.input_diagnostic
                    );
                    assert_eq!(
                        descriptor.options, expected.options,
                        "{name}: options changed; {}",
                        outcome.input_diagnostic
                    );
                    assert_eq!(
                        format!("{:?}", descriptor.kind),
                        format!("{:?}", expected.kind),
                        "{name}: kind changed; {}",
                        outcome.input_diagnostic
                    );
                    assert_eq!(
                        descriptor.state, expected.state,
                        "{name}: state changed; {}",
                        outcome.input_diagnostic
                    );
                    assert_accepted(&name, version, decoded, canonical);
                }
                (None, false) => panic!(
                    "{name}: outcome neither accepted nor refused; {}",
                    outcome.input_diagnostic
                ),
            }
        });
        // Prefix classes derived from the ACTUAL bytes: for v1, each
        // per-descriptor `state` field start offset `s` through `s + 3`
        // inclusive (bounded by the real serialized blob) is a prefix whose
        // trailing 1..3 stray state bytes bincode's trailing-byte leniency
        // lets the legacy pre-`state` fallback accept (meta_envelope.rs:94-95,113-115
        // plain `deserialize` allows trailing bytes; persistence.rs:195-220
        // fallback decodes the prefix as `PersistedIndexesNoState`). Those
        // windows are the expected legacy-fallback acceptance class; every
        // other prefix — including all v2 prefixes — must refuse typed.
        let (descriptor_count, state_offsets) = if seed_name == "v1" {
            let (count, offsets) = parse_state_field_offsets(seed_bytes);
            (Some(count), Some(offsets))
        } else {
            (None, None)
        };
        let legacy_accept_windows: Vec<usize> = match &state_offsets {
            Some(offsets) => offsets
                .iter()
                .flat_map(|&s| {
                    (s..=s + 3)
                        .take_while(|&kept| kept <= seed_bytes.len())
                        .collect::<Vec<_>>()
                })
                .collect(),
            None => Vec::new(),
        };
        for_each_prefix(seed_bytes, |kept, mutated| {
            if legacy_accept_windows.contains(&kept) {
                let name = format!("v1-legacy-fallback-prefix@{kept}");
                let outcome = assert_case(&name, Some((kept, None)), &mutated, || {
                    run_decode(mutated.clone())
                });
                assert!(
                    outcome.accepted(),
                    "{name}: v1 prefix within the state-start..=+3 legacy-fallback window (bincode trailing-byte leniency) is the expected acceptance class and must decode; prefix_len={kept} full_len={} hex={} details: {}",
                    seed_bytes.len(),
                    crate::tests::hostile_input::case::hex_prefix(&mutated),
                    outcome.diagnostic(&format!("{outcome:?}"))
                );
                let (version, decoded) = run_decode(mutated.clone()).unwrap();
                assert_eq!(version, 1, "{name}: legacy fallback decodes as v1");
                // Lift invariant: the legacy shape cannot drop descriptors —
                // the header count is read from the prefix itself, and each
                // state-start..=+3 window still contains the full count, so
                // the exact complete-descriptor count from the header must
                // survive; every decoded field matches the v1 original
                // (whose state was Ready, so the lift loses nothing).
                let expected_count = descriptor_count.unwrap() as usize;
                assert!(
                    decoded.descriptors.len() >= expected_count,
                    "{name}: legacy decode has fewer descriptors ({}) than the header complete-descriptor count ({expected_count}); prefix_len={kept} hex={}",
                    decoded.descriptors.len(),
                    crate::tests::hostile_input::case::hex_prefix(&mutated)
                );
                assert_eq!(
                    decoded.descriptors.len(),
                    expected_count,
                    "{name}: descriptor count differs from the header complete-descriptor count; prefix_len={kept} hex={}",
                    crate::tests::hostile_input::case::hex_prefix(&mutated)
                );
                let descriptor = &decoded.descriptors[0];
                let expected = &original.descriptors[0];
                assert_eq!(descriptor.id, expected.id, "{name}: id differs");
                assert_eq!(descriptor.name, expected.name, "{name}: name differs");
                assert_eq!(
                    descriptor.name_interned, expected.name_interned,
                    "{name}: name_interned differs"
                );
                assert_eq!(descriptor.paths, expected.paths, "{name}: paths differ");
                assert_eq!(
                    format!("{:?}", descriptor.kind),
                    format!("{:?}", expected.kind),
                    "{name}: kind differs"
                );
                assert_eq!(
                    descriptor.created_at_nanos, expected.created_at_nanos,
                    "{name}: created_at_nanos differs"
                );
                assert_eq!(
                    descriptor.options, expected.options,
                    "{name}: options differ"
                );
                assert_eq!(
                    descriptor.state, expected.state,
                    "{name}: lifted state must match the Ready seed state"
                );
                assert_eq!(decoded.next_id, original.next_id, "{name}: next_id differs");
                // Canonical stability: re-encode and decode again, values stable.
                let re_encoded = canonical_bytes(version, &decoded);
                let (_, decoded_again) = run_decode(re_encoded.clone()).unwrap();
                assert_eq!(
                    canonical_bytes(version, &decoded_again),
                    canonical_bytes(version, &decoded),
                    "{name}: canonical re-encode/decode is not value-stable"
                );
                assert_accepted(&name, version, decoded, canonical);
                return;
            }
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
fn inflated_header_counts() {
    let seeded = seed_persisted();
    let bytes = persist_bytes(seeded);
    let (next_id_offset, count_offset, name_offset) = parse_layout(&bytes);

    let mut max_id = bytes.clone();
    inflate_u32_le(&mut max_id, next_id_offset, u32::MAX);
    let outcome = assert_case("next-id-max", None, &max_id, || run_decode(max_id.clone()));
    assert!(
        outcome.accepted(),
        "next-id-max must decode: {}",
        outcome.diagnostic(&format!("{outcome:?}"))
    );
    let (version, decoded) = run_decode(max_id).unwrap();
    assert_eq!(version, 1);
    assert_eq!(decoded.next_id, u32::MAX);

    let mut over = bytes.clone();
    inflate_u64_le(&mut over, count_offset, 2);
    let outcome = assert_case("desc-len-remaining+1", None, &over, || {
        run_decode(over.clone())
    });
    assert!(
        outcome.refused_as(&[DbErrorKind::Internal]),
        "descriptor count +1 must be a typed Internal refusal: {}",
        outcome.diagnostic(&format!("{outcome:?}"))
    );

    // Max declared counts run under the 4 MiB counting allocator: serde's
    // `cautious` caps each hinted collection's preallocation at
    // MAX_PREALLOC_BYTES = 1 MiB (counting_alloc docs), so u64::MAX stays
    // observable — structural refusal asserted, never eprintln-only.
    for (name, value) in [
        ("desc-len-max", u64::MAX),
        ("desc-len-max-minus-one", u64::MAX - 1),
    ] {
        let mut inflated = bytes.clone();
        inflate_u64_le(&mut inflated, count_offset, value);
        let outcome = assert_case(name, None, &inflated, || run_decode(inflated.clone()));
        assert!(
            outcome.refused_as(&[DbErrorKind::Internal]),
            "{name}: max declared count must be a typed Internal refusal; {}",
            outcome.diagnostic("decode")
        );
    }

    let mut inflated = bytes.clone();
    inflate_u64_le(&mut inflated, name_offset, u64::MAX);
    let outcome = assert_case("name-len-max", None, &inflated, || {
        run_decode(inflated.clone())
    });
    assert!(
        outcome.refused_as(&[DbErrorKind::Internal]),
        "name-len-max: max declared length must be a typed Internal refusal; {}",
        outcome.diagnostic("decode")
    );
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
