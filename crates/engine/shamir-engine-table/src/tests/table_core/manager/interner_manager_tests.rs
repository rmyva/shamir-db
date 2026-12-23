use crate::interner_manager::InternerManager;
use async_trait::async_trait;
use bytes::Bytes;
use shamir_engine_repo::meta::MetaKey;
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{RecordKey, Store};
// The retired generation is reproduced as an UNFRAMED payload (no magic, no
// version) through the current encoder: the missing frame is what every old
// file has in common, and it is what the loaders refuse.
use shamir_types::codecs::basic::postcard;
use shamir_types::core::interner::{
    process_resident_bytes, InternerError, InternerKey, InternerQuota, InternerQuotaKind,
    ProcessBudgetUsage, ProcessInternerBudget, ProcessInternerQuota, UserKey,
};
use shamir_types::types::record_id::RecordId;
use std::sync::Arc;

async fn create_manager() -> InternerManager {
    InternerManager::new(Arc::new(InMemoryStore::new()))
}

/// Seed persisted delta chunks through the PRODUCTION writer
/// ([`InternerManager::save_new_keys`]) on a throwaway manager, so every
/// seeded chunk carries exactly the bytes `persist()` would write — the
/// test never hand-builds the on-disk framing.
async fn seed_chunks(store: &Arc<dyn Store>, chunks: &[Vec<(InternerKey, UserKey)>]) {
    let seeder = InternerManager::new(Arc::clone(store));
    let _ = seeder.get().await.expect("seeder hydrates an empty store");
    for chunk in chunks {
        seeder.save_new_keys(chunk).await.expect("seed chunk");
    }
}

/// A chunk record key for chunk `idx`, mirroring the production layout
/// (`"i.d" + 9-digit zero-padded index`).
fn chunk_key(idx: usize) -> RecordKey {
    RecordId::system(&format!("i.d{idx:09}")).to_bytes().into()
}

#[tokio::test]
async fn test_interner_lazy_loading() {
    let manager = create_manager().await;

    let interner = manager.get().await.unwrap();
    assert_eq!(interner.len(), 0);

    let interner2 = manager.get().await.unwrap();
    assert!(std::ptr::eq(interner, interner2));
}

#[tokio::test]
async fn test_interner_save_new_keys() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let manager1 = InternerManager::new(Arc::clone(&store));
    let manager2 = InternerManager::new(store);

    let interner1 = manager1.get().await.unwrap();
    let result1 = interner1.touch_ind("name").unwrap();
    let result1_id = result1.key().id();
    let new_keys = vec![(result1.into_key(), UserKey::from_str("name"))];
    manager1.save_new_keys(&new_keys).await.unwrap();

    let interner2 = manager2.get().await.unwrap();
    let result2 = interner2.touch_ind("name").unwrap();

    assert_eq!(result1_id, result2.key().id());
}

#[tokio::test]
async fn test_interner_persistence() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let manager1 = InternerManager::new(Arc::clone(&store));

    let interner1 = manager1.get().await.unwrap();
    let name_key = interner1.touch_ind("name").unwrap();
    let age_key = interner1.touch_ind("age").unwrap();
    let new_keys = vec![
        (name_key.key().clone(), UserKey::from_str("name")),
        (age_key.key().clone(), UserKey::from_str("age")),
    ];
    manager1.save_new_keys(&new_keys).await.unwrap();

    let manager2 = InternerManager::new(store);
    let interner2 = manager2.get().await.unwrap();

    assert_eq!(interner2.len(), 2);
    assert_eq!(
        interner2.touch_ind("name").unwrap().key().id(),
        name_key.key().id()
    );
    assert_eq!(
        interner2.touch_ind("age").unwrap().key().id(),
        age_key.key().id()
    );
}

#[tokio::test]
async fn test_interner_empty_save() {
    let manager = create_manager().await;

    let result = manager.save_new_keys(&[]).await;
    assert!(result.is_ok());
}

#[tokio::test]
async fn test_interner_multiple_saves() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let manager = InternerManager::new(store);

    let interner = manager.get().await.unwrap();

    let key1 = interner.touch_ind("key1").unwrap();
    manager
        .save_new_keys(&[(key1.into_key(), UserKey::from_str("key1"))])
        .await
        .unwrap();

    let key2 = interner.touch_ind("key2").unwrap();
    manager
        .save_new_keys(&[(key2.into_key(), UserKey::from_str("key2"))])
        .await
        .unwrap();

    assert_eq!(interner.len(), 2);
}

/// Incremental persist writes one chunk per call, reload reconstructs
/// the identical dictionary (every id → name mapping preserved).
#[tokio::test]
async fn test_interner_incremental_persist_then_reload() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let manager = InternerManager::new(Arc::clone(&store));

    let interner = manager.get().await.unwrap();
    let mut expected: Vec<(u64, String)> = Vec::new();
    for i in 0..50usize {
        let name = format!("field_{i}");
        let t = interner.touch_ind(&name).unwrap();
        expected.push((t.key().id(), name));
        // Persist after every touch — exercises the per-op call path.
        manager.persist().await.unwrap();
    }

    // Reload into a fresh manager wired to the same store.
    let manager2 = InternerManager::new(store);
    let interner2 = manager2.get().await.unwrap();
    assert_eq!(interner2.len(), expected.len());
    for (id, name) in &expected {
        let key = interner2.make_key(*id);
        let got = interner2.get_str(&key).expect("id must resolve to name");
        assert_eq!(&*got, name.as_str(), "id {} mismapped", id);
        // Reverse: name → id round-trips.
        let id2 = interner2.get_ind(name).expect("name must intern");
        assert_eq!(id2.id(), *id, "name {} mismapped", name);
    }
}

/// OLD-format single-blob written under `MetaKey::Internals` is the retired
/// bincode generation. Per the no-in-place-upgrade policy it must be REFUSED
/// with a typed error — never decoded as a "chunk -1" seed and never
/// silently skipped (skipping would hydrate a truncated dictionary and
/// re-mint ids over already-occupied ones).
#[tokio::test]
async fn old_bincode_legacy_blob_is_refused() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());

    // The retired bytes: a bare `Vec<(InternerKey, UserKey)>` with no frame,
    // which is exactly what `MetaKey::Internals` held before chunking. The
    // loader refuses that key outright, so the content is the current
    // encoder's — the refusal is a property of the key, not of the bytes.
    let legacy_entries = vec![
        (InternerKey::new(1), UserKey::from_str("alpha")),
        (InternerKey::new(2), UserKey::from_str("beta")),
    ];
    let bytes = postcard::to_bytes(&legacy_entries).unwrap();
    store
        .set(MetaKey::Internals.as_record_id().to_bytes().into(), bytes)
        .await
        .unwrap();

    let manager = InternerManager::new(store);
    match manager.get().await {
        Err(DbError::Codec(message)) => {
            assert!(
                message.contains("old interner format") && message.contains("export"),
                "refusal must name the old format and the export/import path, got: {message}"
            );
        }
        Err(other) => panic!("expected a typed DbError::Codec refusal, got {other:?}"),
        Ok(_) => panic!("an old-format interner blob must be refused, not loaded"),
    }
    assert!(
        manager.interner_cell().get().is_none(),
        "a refused blob must leave the interner cell uninitialised"
    );
}

/// Concurrent touch + persist must converge to a consistent state:
/// every interned id resolves to its name after reload.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn test_interner_concurrent_touch_and_persist() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let manager = InternerManager::new(Arc::clone(&store));

    // Force initial load so all clones share the same interner.
    let _ = manager.get().await.unwrap();

    let mut handles = Vec::new();
    for t in 0..4usize {
        let mgr = manager.clone();
        handles.push(tokio::spawn(async move {
            let mut names = Vec::new();
            for i in 0..100usize {
                let name = format!("t{}_f{}", t, i);
                let interner = mgr.get().await.unwrap();
                let touch = interner.touch_ind(&name).unwrap();
                names.push((touch.key().id(), name));
                mgr.persist().await.unwrap();
            }
            names
        }));
    }

    let mut all_pairs: Vec<(u64, String)> = Vec::new();
    for h in handles {
        all_pairs.extend(h.await.unwrap());
    }

    // Reload and verify every name we touched still resolves to its id.
    let manager2 = InternerManager::new(store);
    let interner2 = manager2.get().await.unwrap();
    assert_eq!(interner2.len(), 400);
    for (id, name) in &all_pairs {
        let key = interner2.make_key(*id);
        let got = interner2
            .get_str(&key)
            .unwrap_or_else(|| panic!("id {} (name {}) not found after reload", id, name));
        assert_eq!(&*got, name.as_str());
    }
}

/// Audit §2.6 regression: a corrupt delta chunk must be a FATAL open error,
/// not a silent skip-and-continue. Before the fix, a corrupt chunk was
/// logged and skipped — continuing with a truncated dictionary means minting
/// new ids over already-occupied ones, silently corrupting every old record
/// referencing those ids. Now `get()` must return `Err`.
#[tokio::test]
async fn corrupt_delta_chunk_is_fatal() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());

    // Write ONE valid chunk (one entry) so the dictionary has state.
    let valid_chunk = vec![(InternerKey::new(1), UserKey::from_str("alpha"))];
    seed_chunks(&store, &[valid_chunk]).await;

    // Write a SECOND chunk that is garbage (not a valid chunk body).
    let corrupt_key = chunk_key(1);
    store
        .set(
            corrupt_key,
            Bytes::from_static(b"NOT_A_VALID_INTERNER_CHUNK"),
        )
        .await
        .unwrap();

    // Loading must FAIL — the corrupt chunk cannot be silently skipped.
    let manager = InternerManager::new(store);
    let result = manager.get().await;
    assert!(
        result.is_err(),
        "corrupt interner chunk must be fatal, not silently skipped (audit §2.6)"
    );
    let err = format!("{}", result.unwrap_err());
    assert!(
        err.contains("§2.6") || err.contains("corrupt") || err.contains("deserialize"),
        "error must indicate corruption is fatal, got: {err}"
    );
}

/// Audit §2.6 regression: a corrupt (or merely old) blob under
/// `MetaKey::Internals` must be a FATAL open error, never "empty
/// dictionary". Turning it into an empty seed would let the chunk scan find
/// nothing, and the interner would start from zero, re-minting ids over old
/// records.
#[tokio::test]
async fn corrupt_legacy_blob_is_fatal() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());

    // Write a corrupt legacy blob under MetaKey::Internals.
    store
        .set(
            MetaKey::Internals.as_record_id().to_bytes().into(),
            Bytes::from_static(b"CORRUPT_LEGACY_BLOB_GARBAGE"),
        )
        .await
        .unwrap();

    // Loading must FAIL.
    let manager = InternerManager::new(store);
    let result = manager.get().await;
    assert!(
        result.is_err(),
        "corrupt legacy interner blob must be fatal, not silently emptied (audit §2.6)"
    );
}

// ═══════════════════════════════════════════════════════════════════════
// F-27a (#820) — fault-injection seam: prove `InternerManager::persist()`
// itself can genuinely fail (a real I/O error from the backing `Store`),
// which is the precondition `admin_schema.rs`'s new catalogue-rollback
// path (the compensating `save_table_meta(&rec_prev)` added alongside
// `interner_mgr.persist()`) guards against. There is no existing
// error-injection hook on `InternerManager`/`Interner` themselves — the
// simplest reachable seam is a `Store` wrapper whose `set` (the exact
// call `persist()` makes to write a new delta chunk) returns `Err`,
// mirroring the `PausableInfoStore` wrapper pattern already established
// in `crate::tests::stale_index_tests` for injecting faults at the
// `Store` boundary.
// ═══════════════════════════════════════════════════════════════════════

type TestStream =
    std::pin::Pin<Box<dyn futures::Stream<Item = Result<Vec<(RecordKey, Bytes)>, DbError>> + Send>>;

/// A `Store` wrapper whose `set` unconditionally fails. Every other
/// operation (including `get`, needed by `InternerManager::get()`'s
/// initial load) delegates straight through to the inner store.
struct FailingSetStore {
    inner: Arc<dyn Store>,
}

impl FailingSetStore {
    fn new(inner: Arc<dyn Store>) -> Self {
        Self { inner }
    }
}

#[async_trait]
impl Store for FailingSetStore {
    async fn insert(&self, value: Bytes) -> DbResult<RecordKey> {
        self.inner.insert(value).await
    }
    async fn set(&self, _key: RecordKey, _value: Bytes) -> DbResult<bool> {
        Err(DbError::Storage(
            "FailingSetStore: injected write failure".to_string(),
        ))
    }
    async fn get(&self, key: RecordKey) -> DbResult<Bytes> {
        self.inner.get(key).await
    }
    async fn remove(&self, key: RecordKey) -> DbResult<bool> {
        self.inner.remove(key).await
    }
    fn iter_stream(&self, batch_size: usize) -> TestStream {
        self.inner.iter_stream(batch_size)
    }
    fn scan_prefix_stream(&self, prefix: Bytes, batch_size: usize) -> TestStream {
        self.inner.scan_prefix_stream(prefix, batch_size)
    }
    fn iter_range_stream(
        &self,
        start_inclusive: Option<Bytes>,
        end_inclusive: Option<Bytes>,
        batch_size: usize,
    ) -> TestStream {
        self.inner
            .iter_range_stream(start_inclusive, end_inclusive, batch_size)
    }
    fn iter_range_stream_reverse(
        &self,
        start_inclusive: Option<Bytes>,
        end_inclusive: Option<Bytes>,
        batch_size: usize,
    ) -> TestStream {
        self.inner
            .iter_range_stream_reverse(start_inclusive, end_inclusive, batch_size)
    }
}

/// Core regression: once a new key has been interned (so `persist()` has
/// a genuine non-empty delta to write), a `set` failure on the backing
/// store surfaces as an `Err` from `persist()` — this is the exact
/// failure `admin_schema.rs`'s 3 DDL handlers now roll the catalogue back
/// on, instead of leaving the just-written NEW schema durably persisted
/// while its interned path ids never made it to disk.
#[tokio::test]
async fn persist_fails_when_backing_store_set_fails() {
    let inner: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let failing_store: Arc<dyn Store> = Arc::new(FailingSetStore::new(Arc::clone(&inner)));
    let manager = InternerManager::new(failing_store);

    // Intern a new key so `persist()` has a real delta (an empty delta is
    // a documented no-op short-circuit, which would trivially "succeed"
    // and not exercise the failure path at all).
    let interner = manager.get().await.unwrap();
    interner.touch_ind("new_field").unwrap();

    let result = manager.persist().await;
    assert!(
        result.is_err(),
        "persist() must surface the backing store's set() failure, got: {result:?}"
    );

    // The failed write must NOT have advanced the high-water mark — a
    // later retry against a healthy store must still see the delta as
    // pending (this is what makes the retry path recoverable rather than
    // silently losing the never-persisted key forever).
    assert_eq!(
        manager.persisted_high_water(),
        0,
        "a failed persist() must not advance last_persisted_len"
    );
}

/// RV-TYPES-2A1AB215 regression: hydration seeds the cursor from the end of the contiguous
/// hydrated ID prefix, not tuple count. A fresh allocation beyond that cursor must survive reload.
#[tokio::test]
async fn rv_types_2a1ab215_hydrated_cursor_is_contiguous_prefix() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());

    // Three chunks with a duplicate-recapture history and a permanent
    // gap at id 2: 4 tuples total, max ID 3.
    let chunks: Vec<Vec<(InternerKey, UserKey)>> = vec![
        vec![
            (InternerKey::new(1), UserKey::from_str("a")),
            (InternerKey::new(3), UserKey::from_str("c")),
        ],
        vec![(InternerKey::new(3), UserKey::from_str("c"))],
        vec![(InternerKey::new(3), UserKey::from_str("c"))],
    ];
    seed_chunks(&store, &chunks).await;

    // The persisted cursor is the contiguous hydrated prefix (1), not max ID.
    let manager1 = InternerManager::new(Arc::clone(&store));
    let interner1 = manager1.get().await.unwrap();
    assert_eq!(
        manager1.persisted_high_water(),
        1,
        "hydration cursor stops before sparse hole, not tuple count"
    );

    // Allocate above the hydrated gap and persist; reopen must still resolve it.
    let touch = interner1.touch_ind("delta").unwrap();
    assert_eq!(touch.key().id(), 4);
    manager1.persist().await.unwrap();

    // Second reopen: the id-4 mapping must resolve. This assertion guards
    // against treating the tuple count or sparse max as the safe cursor.
    let manager2 = InternerManager::new(store);
    let interner2 = manager2.get().await.unwrap();
    let got = interner2
        .get_str(&InternerKey::new(4))
        .expect("id 4 must be persisted and resolve after reopen");
    assert_eq!(&*got, "delta");
}

/// Regression: filling a hole from hydrated state must trigger persistence
/// even though the new ID is below the hydrated max cursor.
#[tokio::test]
async fn hydration_gap_then_fill_persists_across_reopen() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    // Hydrate exactly [1, 3], with a missing id 2.
    seed_chunks(
        &store,
        &[vec![
            (InternerKey::new(1), UserKey::from_str("one")),
            (InternerKey::new(3), UserKey::from_str("three")),
        ]],
    )
    .await;
    let manager = InternerManager::new(Arc::clone(&store));
    let interner = manager.get().await.unwrap();
    assert_eq!(manager.persisted_high_water(), 1);

    interner.touch_with_id("two", 2).unwrap();
    manager.persist().await.unwrap();
    let reopened = InternerManager::new(store);
    let persisted = reopened.get().await.unwrap();
    assert_eq!(
        persisted.get_str(&InternerKey::new(2)).as_deref(),
        Some("two")
    );
    assert_eq!(
        persisted.get_str(&InternerKey::new(3)).as_deref(),
        Some("three")
    );
}

// ── RU8 (RV-TYPES-2EB39DFD): per-repo interner quota at load ───────────

fn manager_with_test_quota(store: Arc<dyn Store>) -> InternerManager {
    let mut manager = InternerManager::new(store);
    manager.set_quota_for_test(InternerQuota {
        max_names: 2,
        max_bytes: 1_048_576,
    });
    manager
}

/// The manager attaches the quota at hydration: metered touches beyond the
/// injected cap are rejected (counters are seeded from the store, and the
/// 80%-of-limit load warn fires inside `get()` — observability only).
#[tokio::test]
async fn rv_types_2eb39dfd_manager_attaches_quota_at_load() {
    let manager = manager_with_test_quota(Arc::new(InMemoryStore::new()));
    let interner = manager.get().await.unwrap();

    assert!(interner.touch_ind("first").unwrap().is_new());
    assert!(interner.touch_ind("second").unwrap().is_new());
    assert_eq!(interner.quota_usage().0, 2);
    assert!(interner.touch_ind("third").is_err());
}

/// Acceptance 7 analogue at the manager layer: names interned before the
/// cap was hit (here via the unmetered replication/seed/recovery path)
/// persist and survive a reopen, while the next METERED touch is rejected.
#[tokio::test]
async fn rv_types_2eb39dfd_touch_over_cap_persists_prefix_and_reopens() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let manager1 = manager_with_test_quota(Arc::clone(&store));
    let interner1 = manager1.get().await.unwrap();

    interner1.touch_ind("alpha").unwrap();
    interner1.touch_ind("beta").unwrap();
    // Exempt path: counted, never rejected.
    interner1.touch_ind_unmetered("gamma").unwrap();
    manager1.persist().await.unwrap();

    let manager2 = manager_with_test_quota(store);
    let interner2 = manager2.get().await.unwrap();
    assert_eq!(interner2.len(), 3);
    assert!(interner2.get_ind("alpha").is_some());
    assert!(interner2.get_ind("gamma").is_some());
    assert!(interner2.touch_ind("delta").is_err());
}

/// A quota error must not discard accepted prefix names: persist the
/// metered prefix and verify the rejected suffix was never inserted.
#[tokio::test]
async fn rv_types_2eb39dfd_rejected_name_absent_after_reopen() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let manager = manager_with_test_quota(Arc::clone(&store));
    let interner = manager.get().await.unwrap();

    let _ = interner.touch_ind("accepted-prefix").unwrap();
    let _ = interner.touch_ind("accepted-prefix-2").unwrap();
    let rejected = interner.touch_ind("rejected-suffix");
    assert!(matches!(
        rejected,
        Err(shamir_types::core::interner::InternerError::QuotaExceeded { .. })
    ));
    manager.persist().await.unwrap();

    let reopened = manager_with_test_quota(store);
    let persisted = reopened.get().await.unwrap();
    assert_eq!(persisted.generation(), 2);
    assert!(persisted.get_ind("accepted-prefix").is_some());
    assert!(persisted.get_ind("accepted-prefix-2").is_some());
    assert!(persisted.get_ind("rejected-suffix").is_none());
}

#[tokio::test]
async fn conflicting_chunk_mappings_are_fatal() {
    // Two persisted chunks that disagree about id 1 (first case) or give the
    // same name two ids (second case) must be a fatal hydration error: the
    // interner refuses to pick a winner instead of serving a dictionary where
    // one of the two mappings is silently wrong.
    for (id, name) in [(1, "different"), (2, "alpha")] {
        let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
        let first = vec![(InternerKey::new(1), UserKey::from_str("alpha"))];
        let second = vec![(InternerKey::new(id), UserKey::from_str(name))];
        seed_chunks(&store, &[first, second]).await;
        let manager = InternerManager::new(store);
        assert!(matches!(manager.get().await, Err(DbError::Codec(_))));
        assert!(manager.interner_cell().get().is_none());
    }
}

// ── Durable chunk generation: `[magic "SHIC"][version 1][postcard payload]` ──

/// Structural pin: the production writer opens every chunk with the declared
/// 4-byte magic and version byte. The literal magic is the pinned structural
/// fact of this family (it is what keeps a chunk distinguishable from an
/// unversioned old list); the payload after it is never hand-asserted.
#[tokio::test]
async fn chunk_header_is_magic_and_version() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    seed_chunks(
        &store,
        &[vec![(InternerKey::new(1), UserKey::from_str("alpha"))]],
    )
    .await;

    let raw = store.get(chunk_key(0)).await.expect("chunk 0 exists");
    let expected_prefix: [u8; 5] = [b'S', b'H', b'I', b'C', 1];
    assert!(
        raw.starts_with(&expected_prefix),
        "chunk header: actual={:02x?} expected={:02x?}",
        &raw[..raw.len().min(expected_prefix.len())],
        expected_prefix
    );
}

/// Old-file policy: a chunk body with no `SHIC` frame — the retired
/// generation's shape — must be refused with a typed error naming the
/// export/import path, never mis-decoded as a Postcard chunk.
#[tokio::test]
async fn old_bincode_chunk_is_refused() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let old_chunk = vec![(InternerKey::new(1), UserKey::from_str("alpha"))];
    let old_bytes = postcard::to_bytes(&old_chunk).unwrap();
    store
        .set(chunk_key(0), old_bytes.clone())
        .await
        .expect("seed old chunk");

    let manager = InternerManager::new(Arc::clone(&store));
    match manager.get().await {
        Err(DbError::Codec(message)) => {
            assert!(
                message.contains("old interner format") && message.contains("export"),
                "refusal must name the old format and the export/import path, got: {message}"
            );
        }
        Err(other) => panic!("expected a typed DbError::Codec refusal, got {other:?}"),
        Ok(_) => panic!("an old-format chunk must be refused, not decoded"),
    }
    assert_eq!(
        store.get(chunk_key(0)).await.unwrap().as_ref(),
        old_bytes.as_ref(),
        "a refused old-format chunk must not be rewritten"
    );
}

/// A trailing byte after a valid chunk payload is a typed refusal: the stored
/// body must be exactly the writer's output, never a longer string that
/// decodes to the same entries.
#[tokio::test]
async fn chunk_with_trailing_byte_is_refused() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    seed_chunks(
        &store,
        &[vec![(InternerKey::new(1), UserKey::from_str("alpha"))]],
    )
    .await;
    let mut body = store.get(chunk_key(0)).await.unwrap().to_vec();
    body.push(0xFF);
    store.set(chunk_key(0), Bytes::from(body)).await.unwrap();

    let manager = InternerManager::new(store);
    match manager.get().await {
        Err(DbError::Codec(message)) => assert!(
            message.contains("trailing"),
            "refusal must name the trailing bytes, got: {message}"
        ),
        Err(other) => panic!("expected a typed DbError::Codec refusal, got {other:?}"),
        Ok(_) => panic!("a chunk with trailing bytes must be refused"),
    }
}

#[tokio::test]
async fn process_budget_charges_persisted_dictionary_at_boot_and_releases_on_drop() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    seed_chunks(
        &store,
        &[vec![
            (InternerKey::new(1), UserKey::from_str("alpha")),
            (InternerKey::new(2), UserKey::from_str("beta")),
            (InternerKey::new(3), UserKey::from_str("gamma")),
        ]],
    )
    .await;

    let budget = Arc::new(ProcessInternerBudget::new(ProcessInternerQuota::new(4, 16)));

    {
        let manager = InternerManager::new(Arc::clone(&store))
            .with_process_budget_for_test(Arc::clone(&budget));
        let interner = manager.get().await.unwrap();
        assert_eq!(
            budget.usage(),
            ProcessBudgetUsage {
                names: 3,
                logical_bytes: 14,
                resident_bytes: process_resident_bytes(3, 14),
                max_names: 4,
                max_bytes: 16,
                rejections: 0,
            }
        );

        assert!(interner.touch_ind("dd").unwrap().is_new());
        assert_eq!(
            budget.usage(),
            ProcessBudgetUsage {
                names: 4,
                logical_bytes: 16,
                resident_bytes: process_resident_bytes(4, 16),
                max_names: 4,
                max_bytes: 16,
                rejections: 0,
            }
        );

        assert!(matches!(
            interner.touch_ind("ee"),
            Err(InternerError::QuotaExceeded {
                kind: InternerQuotaKind::Names,
                limit: 4,
                ..
            })
        ));
        assert_eq!(interner.len(), 4);
        assert!(interner.get_ind("ee").is_none());
        assert_eq!(
            budget.usage(),
            ProcessBudgetUsage {
                names: 4,
                logical_bytes: 16,
                resident_bytes: process_resident_bytes(4, 16),
                max_names: 4,
                max_bytes: 16,
                rejections: 1,
            }
        );
    }
    assert_eq!(
        budget.usage(),
        ProcessBudgetUsage {
            names: 0,
            logical_bytes: 0,
            resident_bytes: 0,
            max_names: 4,
            max_bytes: 16,
            rejections: 1,
        }
    );

    // Boot recovery re-derives counters after the "restart".
    {
        let manager = InternerManager::new(Arc::clone(&store))
            .with_process_budget_for_test(Arc::clone(&budget));
        let reopened = manager.get().await.unwrap();
        assert_eq!(reopened.len(), 3);
        assert_eq!(
            budget.usage(),
            ProcessBudgetUsage {
                names: 3,
                logical_bytes: 14,
                resident_bytes: process_resident_bytes(3, 14),
                max_names: 4,
                max_bytes: 16,
                rejections: 1,
            }
        );
    }
    assert_eq!(
        budget.usage(),
        ProcessBudgetUsage {
            names: 0,
            logical_bytes: 0,
            resident_bytes: 0,
            max_names: 4,
            max_bytes: 16,
            rejections: 1,
        }
    );
}

#[tokio::test]
async fn process_budget_refusal_at_boot_is_quota_error_and_leaves_cell_empty() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    seed_chunks(
        &store,
        &[vec![
            (InternerKey::new(1), UserKey::from_str("alpha")),
            (InternerKey::new(2), UserKey::from_str("beta")),
        ]],
    )
    .await;

    // Case A: names limit refuses hydration.
    let budget = Arc::new(ProcessInternerBudget::new(ProcessInternerQuota::new(1, 9)));
    let manager = InternerManager::new_labeled(Arc::clone(&store), "repo-a".to_string())
        .with_process_budget_for_test(Arc::clone(&budget));
    match manager.get().await {
        Err(DbError::InternerQuotaExceeded { repo, kind, limit }) => {
            assert_eq!(repo, "repo-a");
            assert_eq!(kind, InternerQuotaKind::Names);
            assert_eq!(limit, 1);
        }
        other => panic!(
            "expected InternerQuotaExceeded, got: {:?}",
            other.map(|_| ())
        ),
    }
    assert!(manager.interner_cell().get().is_none());
    assert_eq!(
        budget.usage(),
        ProcessBudgetUsage {
            names: 0,
            logical_bytes: 0,
            resident_bytes: 0,
            max_names: 1,
            max_bytes: 9,
            rejections: 1,
        }
    );

    // Case B: byte limit refuses hydration (9 logical > 8).
    let budget = Arc::new(ProcessInternerBudget::new(ProcessInternerQuota::new(10, 8)));
    let manager = InternerManager::new_labeled(Arc::clone(&store), "repo-a".to_string())
        .with_process_budget_for_test(Arc::clone(&budget));
    match manager.get().await {
        Err(DbError::InternerQuotaExceeded { repo, kind, limit }) => {
            assert_eq!(repo, "repo-a");
            assert_eq!(kind, InternerQuotaKind::Bytes);
            assert_eq!(limit, 8);
        }
        other => panic!(
            "expected InternerQuotaExceeded, got: {:?}",
            other.map(|_| ())
        ),
    }
    assert!(manager.interner_cell().get().is_none());
    assert_eq!(
        budget.usage(),
        ProcessBudgetUsage {
            names: 0,
            logical_bytes: 0,
            resident_bytes: 0,
            max_names: 10,
            max_bytes: 8,
            rejections: 1,
        }
    );
}
