use crate::descriptor::IndexDescriptor;
use crate::kind::{
    FunctionalConfig, IndexKind, TokenizerKind, VectorBackendRef, VectorConfig, VectorMetric,
};
use crate::persistence::{
    add_to_dropping_index2, clear_from_dropping_index2, legacy_indexes_need_rebuild,
    load_dropping_index2, load_index2_metadata, load_legacy_index_version, save_index2_metadata,
    save_legacy_index_version, PersistedIndexes, LEGACY_INDEX_FORMAT_VERSION,
};
use crate::tests::runtime::registry_tests::DummyBackend;
use crate::MetaEnvelope;
use bytes::Bytes;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_types::types::record_id::RecordId;
use smallvec::SmallVec;
use std::sync::Arc;

// The meta key tag "_m.idx" is byte-identical to MetaKey::Indexes.tag() in the engine.
fn meta_key_indexes() -> RecordId {
    RecordId::system("_m.idx")
}

#[tokio::test]
async fn p34_12_index2_envelope_version_tracks_fts_functional_membership() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let registry = crate::IndexRegistry::new();
    let vector = IndexDescriptor::new(
        71,
        "vector_only",
        710,
        SmallVec::new(),
        IndexKind::Vector(Box::new(VectorConfig {
            dim: 3,
            metric: VectorMetric::Cosine,
            backend: VectorBackendRef::InProcessHnsw {
                ef_construct: 64,
                m: 16,
            },
            quantization: None,
        })),
    );
    registry
        .insert(Arc::new(DummyBackend(vector.clone())))
        .await
        .unwrap();

    save_index2_metadata(&registry, &store).await.unwrap();
    let (v, persisted) = load_index2_metadata(&store).await.unwrap().unwrap();
    assert_eq!(v, 1);
    assert!(MetaEnvelope::<PersistedIndexes>::open(
        &store
            .get(meta_key_indexes().to_bytes().into())
            .await
            .unwrap()
    )
    .is_ok());
    assert_eq!(persisted.descriptors.len(), 1);
    assert!(matches!(
        persisted.descriptors[0].kind,
        IndexKind::Vector(_)
    ));

    let fts = IndexDescriptor::new(
        72,
        "fts",
        720,
        SmallVec::new(),
        IndexKind::Fts {
            tokenizer: TokenizerKind::Whitespace,
            language: None,
        },
    );
    registry.insert(Arc::new(DummyBackend(fts))).await.unwrap();
    save_index2_metadata(&registry, &store).await.unwrap();
    let (v, persisted) = load_index2_metadata(&store).await.unwrap().unwrap();
    assert_eq!(v, 2);
    assert!(matches!(
        MetaEnvelope::<PersistedIndexes>::open(
            &store
                .get(meta_key_indexes().to_bytes().into())
                .await
                .unwrap()
        ),
        Err(crate::MetaError::UnsupportedVersion(2))
    ));
    assert!(persisted
        .descriptors
        .iter()
        .any(|d| matches!(d.kind, IndexKind::Vector(_))));
    assert!(persisted
        .descriptors
        .iter()
        .any(|d| matches!(d.kind, IndexKind::Fts { .. })));

    let functional = IndexDescriptor::new(
        73,
        "functional",
        730,
        SmallVec::new(),
        IndexKind::Functional(Box::new(FunctionalConfig {
            expr: crate::expr::IndexExpr::Lower(Box::new(crate::expr::IndexExpr::Field(vec![730]))),
        })),
    );
    registry
        .insert(Arc::new(DummyBackend(functional)))
        .await
        .unwrap();
    save_index2_metadata(&registry, &store).await.unwrap();
    let (v, persisted) = load_index2_metadata(&store).await.unwrap().unwrap();
    assert_eq!(v, 2);
    assert!(persisted
        .descriptors
        .iter()
        .any(|d| matches!(d.kind, IndexKind::Functional(_))));

    assert!(registry.remove_by_id(72).await.is_some());
    save_index2_metadata(&registry, &store).await.unwrap();
    let (v, persisted) = load_index2_metadata(&store).await.unwrap().unwrap();
    assert_eq!(v, 2);
    assert!(persisted
        .descriptors
        .iter()
        .any(|d| matches!(d.kind, IndexKind::Functional(_))));
    assert!(!persisted
        .descriptors
        .iter()
        .any(|d| matches!(d.kind, IndexKind::Fts { .. })));

    assert!(registry.remove_by_id(73).await.is_some());
    save_index2_metadata(&registry, &store).await.unwrap();
    let (v, persisted) = load_index2_metadata(&store).await.unwrap().unwrap();
    assert_eq!(v, 1);
    assert_eq!(persisted.descriptors.len(), 1);
    assert!(matches!(
        persisted.descriptors[0].kind,
        IndexKind::Vector(_)
    ));
}

#[tokio::test]
async fn round_trip_save_load() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let registry = crate::IndexRegistry::new();
    // Allocate IDs to advance counter.
    let _ = registry.allocate_id();
    let _ = registry.allocate_id();

    save_index2_metadata(&registry, &store).await.unwrap();
    let loaded = load_index2_metadata(&store).await.unwrap().unwrap().1;
    assert_eq!(loaded.next_id, 3);
    assert!(loaded.descriptors.is_empty());
}

#[tokio::test]
async fn round_trip_with_descriptors() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let _registry = crate::IndexRegistry::new();

    // Simulate: 2 descriptors persisted (via save, not through registry —
    // just testing save/load serialization).
    let d1 = IndexDescriptor::new(
        1,
        "fts_body",
        100,
        SmallVec::new(),
        IndexKind::Fts {
            tokenizer: TokenizerKind::Whitespace,
            language: None,
        },
    );
    let d2 = IndexDescriptor::new(
        2,
        "lower_email",
        200,
        SmallVec::new(),
        IndexKind::Functional(Box::new(FunctionalConfig {
            expr: crate::expr::IndexExpr::Lower(Box::new(crate::expr::IndexExpr::Field(vec![200]))),
        })),
    );

    // Save manually constructed PersistedIndexes.
    let p = PersistedIndexes {
        next_id: 3,
        descriptors: vec![d1, d2],
    };
    let envelope = MetaEnvelope::new(p);
    let bytes = envelope.encode().unwrap();
    let key = meta_key_indexes();
    store
        .set(key.to_bytes().into(), Bytes::from(bytes))
        .await
        .unwrap();

    let loaded = load_index2_metadata(&store).await.unwrap().unwrap().1;
    assert_eq!(loaded.next_id, 3);
    assert_eq!(loaded.descriptors.len(), 2);
    assert_eq!(loaded.descriptors[0].name, "fts_body");
    assert_eq!(loaded.descriptors[1].name, "lower_email");
}

#[tokio::test]
async fn load_missing_returns_none() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let loaded = load_index2_metadata(&store).await.unwrap();
    assert!(loaded.is_none());
}

// ============================================================================
// S9 — legacy index format version
// ============================================================================

#[tokio::test]
async fn legacy_version_missing_returns_zero() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let v = load_legacy_index_version(&store).await.unwrap();
    assert_eq!(v, 0, "missing version marker must return 0");
}

#[tokio::test]
async fn legacy_version_save_load_roundtrip() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    save_legacy_index_version(&store).await.unwrap();
    let v = load_legacy_index_version(&store).await.unwrap();
    assert_eq!(v, LEGACY_INDEX_FORMAT_VERSION);
}

#[tokio::test]
async fn legacy_needs_rebuild_when_missing() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    assert!(
        legacy_indexes_need_rebuild(&store).await.unwrap(),
        "pre-S9 data (no version marker) must trigger rebuild"
    );
}

#[tokio::test]
async fn legacy_no_rebuild_when_current() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    save_legacy_index_version(&store).await.unwrap();
    assert!(
        !legacy_indexes_need_rebuild(&store).await.unwrap(),
        "current version must NOT trigger rebuild"
    );
}

#[tokio::test]
async fn legacy_rebuild_when_old_version() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    // Simulate an old version (1) in the store.
    let key = RecordId::system("_m.idx.lfv");
    let old_ver: u32 = 1;
    store
        .set(
            key.to_bytes().into(),
            Bytes::from(old_ver.to_le_bytes().to_vec()),
        )
        .await
        .unwrap();
    assert!(
        legacy_indexes_need_rebuild(&store).await.unwrap(),
        "old version must trigger rebuild"
    );
}

// ============================================================================
// #1051 / #1204 / #2208 — index2 DROP tombstone format generations
// ============================================================================

/// What the pre-#1051 writer produced for `vec![10u32, 20u32]`: bincode 1.3's
/// fixint layout — a `u64` LE sequence length prefix, then `u32` LE elements.
const LEGACY_BARE_DROP_TWO: &[u8] = &[
    0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // sequence length = 2
    0x0a, 0x00, 0x00, 0x00, // first id = 10 (u32 LE)
    0x14, 0x00, 0x00, 0x00, // second id = 20 (u32 LE)
];

/// The same pre-#1051 shape for `vec![7u32]`.
const LEGACY_BARE_DROP_ONE: &[u8] = &[
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // sequence length = 1
    0x07, 0x00, 0x00, 0x00, // id = 7 (u32 LE)
];

/// The retired #1204 one-byte version tag `0x81` in front of
/// `bincode(Vec::<(u32, String, Option<String>)>::new())` — an empty list, i.e.
/// bincode's eight-byte zero length prefix.
const LEGACY_1204_VERSION_TAG: &[u8] = &[
    0x81, // the retired version byte
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // sequence length = 0
];

/// What the pre-#1204 writer produced for
/// `vec![(1u32, "lower_name".to_string(), Some("op-1".to_string())),
/// (2u32, "upper_name".to_string(), None)]`: bincode 1.3 fixint (`u64` LE
/// sequence and `String` lengths, `u32` LE id, one-byte `Option` tag).
const LEGACY_DROP_TUPLE_TWO: &[u8] = &[
    0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // sequence length = 2
    0x01, 0x00, 0x00, 0x00, // id = 1 (u32 LE)
    0x0a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // name length = 10
    b'l', b'o', b'w', b'e', b'r', b'_', b'n', b'a', b'm', b'e', // "lower_name"
    0x01, // Some
    0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // op_id length = 4
    b'o', b'p', b'-', b'1', // "op-1"
    0x02, 0x00, 0x00, 0x00, // id = 2 (u32 LE)
    0x0a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // name length = 10
    b'u', b'p', b'p', b'e', b'r', b'_', b'n', b'a', b'm', b'e', // "upper_name"
    0x00, // None
];

/// The legacy steady-state empty blob: `bincode(Vec::new())`, an eight-byte
/// zero sequence length.
const LEGACY_DROP_TUPLE_EMPTY: &[u8] = &[0x00; 8];

/// What the pre-#1204 writer produced for
/// `vec![(99u32, String::new(), None)]` — the one-entry body whose first byte
/// is bincode's `u64` length-1 prefix' low byte `0x01`.
const LEGACY_DROP_TUPLE_ONE_EMPTY_NAME: &[u8] = &[
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // sequence length = 1
    0x63, 0x00, 0x00, 0x00, // id = 99 (u32 LE)
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, // name length = 0
    0x00, // None
];

/// Every pre-#2208 DROP tombstone body is an unsupported old format (#2208
/// removed the bincode decoders): the tombstone now carries a four-byte magic,
/// and nothing else is decoded. The pre-#1051 bare `Vec<u32>` shape is refused
/// by the same dispatch, so this test keeps its original expectation while its
/// reason changed.
#[tokio::test]
async fn p1051_old_format_index2_drop_tombstone_now_errors() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());

    let key = RecordId::system("_m.idx.drop").to_bytes();
    let bytes = Bytes::from(LEGACY_BARE_DROP_TWO.to_vec());
    store.set(key.into(), bytes).await.unwrap();

    let result = load_dropping_index2(&store).await;
    assert!(
        result.is_err(),
        "pre-#1051 bare Vec<u32> tombstone must fail closed, got: {:?}",
        result
    );
}

/// #2208: a single-entry pre-#1051 `Vec<u32>` tombstone must fail closed too,
/// not just the two-entry case above — since #2208 the refusal is decided by
/// the four-byte magic dispatch, so no legacy body decodes at any length.
#[tokio::test]
async fn p1051_old_format_single_entry_index2_drop_tombstone_now_errors() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());

    let key = RecordId::system("_m.idx.drop").to_bytes();
    let bytes = Bytes::from(LEGACY_BARE_DROP_ONE.to_vec());
    store.set(key.into(), bytes).await.unwrap();

    let result = load_dropping_index2(&store).await;
    assert!(
        result.is_err(),
        "single-entry pre-#1051 tombstone must fail closed too, got: {:?}",
        result
    );
}

/// #1051: a NEW-format index2 DROP tombstone round-trips its name and op_id
/// through `add_to_dropping_index2` / `load_dropping_index2`.
#[tokio::test]
async fn p1051_new_format_index2_drop_tombstone_round_trips_name_and_op_id() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());

    let op_id = RecordId::new();
    add_to_dropping_index2(5, "lower_name".to_string(), Some(op_id.to_string()), &store)
        .await
        .unwrap();
    add_to_dropping_index2(6, "upper_name".to_string(), None, &store)
        .await
        .unwrap();

    let loaded = load_dropping_index2(&store).await.unwrap();
    assert_eq!(
        loaded,
        vec![
            (5, "lower_name".to_string(), Some(op_id.to_string())),
            (6, "upper_name".to_string(), None),
        ],
        "new-format tombstone must round-trip name and op_id exactly"
    );
}

// ============================================================================
// #2208 — index2 DROP tombstone magic envelope
// ============================================================================

/// #2208: `add_to_dropping_index2` writes `[IDD1 | postcard(entries)]` — the
/// first four on-disk bytes are the generation's magic, not a length prefix.
#[tokio::test]
async fn p2208_write_path_carries_the_tombstone_magic() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    add_to_dropping_index2(1, "idx".to_string(), None, &store)
        .await
        .unwrap();

    let key = RecordId::system("_m.idx.drop").to_bytes();
    let bytes = store.get(key.into()).await.unwrap();
    assert_eq!(
        &bytes[..4],
        b"IDD1",
        "on-disk tombstone must start with the #2208 magic, got {:?}",
        &bytes[..bytes.len().min(4)]
    );
}

/// #1204/#2208: round-trips through the real add/load/clear path, with the
/// magic envelope in place end to end.
#[tokio::test]
async fn p2208_round_trip_magic_envelope() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let op_id = RecordId::new();
    add_to_dropping_index2(42, "vec_idx".to_string(), Some(op_id.to_string()), &store)
        .await
        .unwrap();
    add_to_dropping_index2(43, "fts_idx".to_string(), None, &store)
        .await
        .unwrap();

    let loaded = load_dropping_index2(&store).await.unwrap();
    assert_eq!(
        loaded,
        vec![
            (42, "vec_idx".to_string(), Some(op_id.to_string())),
            (43, "fts_idx".to_string(), None),
        ]
    );

    clear_from_dropping_index2(42, &store).await.unwrap();
    let loaded = load_dropping_index2(&store).await.unwrap();
    assert_eq!(loaded, vec![(43, "fts_idx".to_string(), None)]);
}

/// #1204: the retired one-byte version envelope is gone — a `[0x81 | bincode]`
/// body is an unsupported OLD format under #2208 and must fail closed with a
/// decode error, never decoded as if it were current.
#[tokio::test]
async fn p1204_version_byte_body_fails_closed() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let key = RecordId::system("_m.idx.drop").to_bytes();
    store
        .set(key.into(), Bytes::from(LEGACY_1204_VERSION_TAG.to_vec()))
        .await
        .unwrap();

    let result = load_dropping_index2(&store).await;
    assert!(
        result.is_err(),
        "a retired version-byte body must fail closed, got: {:?}",
        result
    );
}

/// #2208 policy: the pre-#1204 UNVERSIONED tombstone — the exact shape
/// `add_to_dropping_index2` wrote between #1051 and #1204 — is no longer
/// decoded. The alpha has no in-place upgrade path (design
/// bincode-to-postcard §3.1 removes every bincode durable decoder), so data from
/// a pre-#2208 binary is exported there and imported here.
#[tokio::test]
async fn old_unversioned_tuple_tombstone_is_refused() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let key = RecordId::system("_m.idx.drop").to_bytes();
    store
        .set(key.into(), Bytes::from(LEGACY_DROP_TUPLE_TWO.to_vec()))
        .await
        .unwrap();

    let error = load_dropping_index2(&store)
        .await
        .expect_err("a pre-#1204 body must be refused");
    let text = error.to_string();
    for needle in ["unsupported old", "export", "import"] {
        assert!(
            text.contains(needle),
            "old-format refusal must name the remedy: {needle:?} missing from {text:?}"
        );
    }
}

/// #2208: the legacy steady-state EMPTY blob (`bincode(Vec::new())`, what
/// `clear_from_dropping_index2` wrote pre-#1204) is refused like every other
/// old body — it is not "no in-progress drops" any more, because it is not this
/// generation's bytes.
#[tokio::test]
async fn old_unversioned_empty_tombstone_is_refused() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let key = RecordId::system("_m.idx.drop").to_bytes();
    store
        .set(key.into(), Bytes::from(LEGACY_DROP_TUPLE_EMPTY.to_vec()))
        .await
        .unwrap();

    assert!(load_dropping_index2(&store).await.is_err());
}

/// #2208: a genuine one-entry legacy body starts with `0x01` — the low byte of
/// bincode's `u64` length-1 prefix — which is exactly the ambiguity the #1204
/// one-byte tag had to dodge with `0x81`. The four-byte magic removes it: the
/// legacy body must be REFUSED, never misread as a current payload.
#[tokio::test]
async fn legacy_len_1_first_byte_does_not_match_the_magic() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let bytes = LEGACY_DROP_TUPLE_ONE_EMPTY_NAME;
    assert_eq!(
        bytes[0], 0x01,
        "precondition: a one-entry legacy tuple-vec's first byte is 0x01"
    );

    let key = RecordId::system("_m.idx.drop").to_bytes();
    store
        .set(key.into(), Bytes::from(bytes.to_vec()))
        .await
        .unwrap();

    assert!(
        load_dropping_index2(&store).await.is_err(),
        "legacy bytes {:?} must not decode as the current generation",
        &bytes[..bytes.len().min(8)]
    );
}
