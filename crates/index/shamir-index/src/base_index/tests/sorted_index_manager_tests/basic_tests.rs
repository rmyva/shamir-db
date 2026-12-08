//! Basic tests for `SortedIndexManager`:
//! register / drop_index, lifecycle hooks, lookups, persistence.

use std::sync::Arc;

use bytes::Bytes;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_types::core::interner::InternerKey;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use crate::base_index::sorted_index_manager::{SortedIndexDefinition, SortedIndexManager};
use crate::state::IndexState;

use super::helpers::{enc_i64, enc_str, fresh_mgr, record_with_int, record_with_str};

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn register_makes_has_indexes_true() {
    let (_, mgr) = fresh_mgr().await;
    assert!(!mgr.has_indexes());
    mgr.register(SortedIndexDefinition::new(101, vec![201]))
        .await
        .unwrap();
    assert!(mgr.has_indexes());
}

#[tokio::test]
async fn find_by_field_returns_matching_definition() {
    let (_, mgr) = fresh_mgr().await;
    mgr.register(SortedIndexDefinition::new(101, vec![201, 202]))
        .await
        .unwrap();
    mgr.register(SortedIndexDefinition::new(102, vec![203]))
        .await
        .unwrap();

    let def = mgr.find_by_field(&[201, 202]).expect("found");
    assert_eq!(def.name_interned, 101);
    assert!(mgr.find_by_field(&[999]).is_none());
}

#[tokio::test]
async fn on_record_created_then_lookup_range_inclusive() {
    let (_, mgr) = fresh_mgr().await;
    mgr.register(SortedIndexDefinition::new(101, vec![201]))
        .await
        .unwrap();

    // Seed 10 records with scores 0..10.
    let mut ids = Vec::new();
    for score in 0..10i64 {
        let id = RecordId::new();
        let rec = record_with_int(201, score);
        mgr.on_record_created(&id, &rec, 1).await.unwrap();
        ids.push((score, id));
    }

    // Range [3 ..= 6] → 4 records.
    let result = mgr
        .lookup_range(101, Some(&enc_i64(3)), Some(&enc_i64(6)))
        .await
        .unwrap();
    assert_eq!(result.len(), 4);
    // Verify only the right ids are in the result set.
    for (score, id) in &ids {
        let expected = (3..=6).contains(score);
        assert_eq!(result.contains(id), expected, "score {score}");
    }
}

#[tokio::test]
async fn lookup_range_open_lower_bound() {
    let (_, mgr) = fresh_mgr().await;
    mgr.register(SortedIndexDefinition::new(101, vec![201]))
        .await
        .unwrap();
    for score in 1..=5i64 {
        let id = RecordId::new();
        let rec = record_with_int(201, score);
        mgr.on_record_created(&id, &rec, 1).await.unwrap();
    }

    // (-∞ .. 3] → 1, 2, 3.
    let result = mgr
        .lookup_range(101, None, Some(&enc_i64(3)))
        .await
        .unwrap();
    assert_eq!(result.len(), 3);
}

#[tokio::test]
async fn lookup_range_open_upper_bound() {
    let (_, mgr) = fresh_mgr().await;
    mgr.register(SortedIndexDefinition::new(101, vec![201]))
        .await
        .unwrap();
    for score in 1..=5i64 {
        let id = RecordId::new();
        let rec = record_with_int(201, score);
        mgr.on_record_created(&id, &rec, 1).await.unwrap();
    }

    // [3 .. ∞) → 3, 4, 5.
    let result = mgr
        .lookup_range(101, Some(&enc_i64(3)), None)
        .await
        .unwrap();
    assert_eq!(result.len(), 3);
}

#[tokio::test]
async fn lookup_range_fully_unbounded_returns_all() {
    let (_, mgr) = fresh_mgr().await;
    mgr.register(SortedIndexDefinition::new(101, vec![201]))
        .await
        .unwrap();
    for score in 1..=7i64 {
        let id = RecordId::new();
        let rec = record_with_int(201, score);
        mgr.on_record_created(&id, &rec, 1).await.unwrap();
    }
    let result = mgr.lookup_range(101, None, None).await.unwrap();
    assert_eq!(result.len(), 7);
}

#[tokio::test]
async fn lookup_range_handles_negative_values() {
    let (_, mgr) = fresh_mgr().await;
    mgr.register(SortedIndexDefinition::new(101, vec![201]))
        .await
        .unwrap();
    let scores = [-50, -10, -1, 0, 1, 10, 50];
    for &s in &scores {
        let id = RecordId::new();
        let rec = record_with_int(201, s);
        mgr.on_record_created(&id, &rec, 1).await.unwrap();
    }

    // [-10 ..= 10] → five matches: -10, -1, 0, 1, 10.
    let result = mgr
        .lookup_range(101, Some(&enc_i64(-10)), Some(&enc_i64(10)))
        .await
        .unwrap();
    assert_eq!(result.len(), 5);
}

#[tokio::test]
async fn lookup_range_strings_lexicographic() {
    let (_, mgr) = fresh_mgr().await;
    mgr.register(SortedIndexDefinition::new(101, vec![201]))
        .await
        .unwrap();
    let words = ["alpha", "beta", "gamma", "delta", "epsilon"];
    for w in &words {
        let id = RecordId::new();
        let rec = record_with_str(201, w);
        mgr.on_record_created(&id, &rec, 1).await.unwrap();
    }

    // ["beta" ..= "gamma"] → beta, delta, epsilon, gamma (lex order).
    let result = mgr
        .lookup_range(101, Some(&enc_str("beta")), Some(&enc_str("gamma")))
        .await
        .unwrap();
    assert_eq!(result.len(), 4);
}

#[tokio::test]
async fn lookup_min_returns_smallest() {
    let (_, mgr) = fresh_mgr().await;
    mgr.register(SortedIndexDefinition::new(101, vec![201]))
        .await
        .unwrap();
    let mut min_id_for_score = None;
    for score in [50, 10, 30, 5, 20] {
        let id = RecordId::new();
        let rec = record_with_int(201, score);
        mgr.on_record_created(&id, &rec, 1).await.unwrap();
        if score == 5 {
            min_id_for_score = Some(id);
        }
    }
    let got = mgr.lookup_min(101).await.unwrap();
    assert_eq!(got, min_id_for_score);
}

#[tokio::test]
async fn lookup_min_empty_index_returns_none() {
    let (_, mgr) = fresh_mgr().await;
    mgr.register(SortedIndexDefinition::new(101, vec![201]))
        .await
        .unwrap();
    let got = mgr.lookup_min(101).await.unwrap();
    assert!(got.is_none());
}

#[tokio::test]
async fn lookup_first_k_in_value_order() {
    let (_, mgr) = fresh_mgr().await;
    mgr.register(SortedIndexDefinition::new(101, vec![201]))
        .await
        .unwrap();
    let mut score_to_id = Vec::new();
    for score in [50, 10, 30, 5, 20, 40] {
        let id = RecordId::new();
        let rec = record_with_int(201, score);
        mgr.on_record_created(&id, &rec, 1).await.unwrap();
        score_to_id.push((score, id));
    }
    let got = mgr.lookup_first_k(101, 3).await.unwrap();
    assert_eq!(got.len(), 3);
    // Expect the three records with scores 5, 10, 20 — in that order.
    let mut expected = score_to_id.clone();
    expected.sort_by_key(|(s, _)| *s);
    let expected_ids: Vec<RecordId> = expected.iter().take(3).map(|(_, id)| *id).collect();
    assert_eq!(got, expected_ids);
}

// ── task #537: record-id tie-breaker on lookup_range_first_k_page ──────────

/// Build a RecordId whose 16 bytes are all `b` — gives a deterministic,
/// controllable byte ordering for tie-breaker tests (unlike time-based ids).
fn rid_byte(b: u8) -> RecordId {
    RecordId([b; 16])
}

/// ASC first page WITH a tie-breaker: rows tied on the seek value are skipped
/// ONLY when their record_id is `<= after_id`; ties strictly past it are
/// returned. Without a tie-breaker (`after_id = None`) ALL ties are skipped
/// (backward-compatible behavior). This is the core #537 index-layer fix.
#[tokio::test]
async fn lookup_range_first_k_page_asc_tiebreaker_skips_only_up_to_id() {
    let (_, mgr) = fresh_mgr().await;
    mgr.register(SortedIndexDefinition::new(101, vec![201]))
        .await
        .unwrap();

    // Three rows tied at value 20 with controlled ascending ids, plus a 30.
    let id20_a = rid_byte(0x10);
    let id20_b = rid_byte(0x20);
    let id20_c = rid_byte(0x30);
    let id30 = rid_byte(0x40);
    for (id, score) in [(id20_a, 20i64), (id20_b, 20), (id20_c, 20), (id30, 30)] {
        mgr.on_record_created(&id, &record_with_int(201, score), 1)
            .await
            .unwrap();
    }

    let seek = enc_i64(20);

    // No tie-breaker → skip ALL three 20s (today's behavior); only 30 left.
    let (ids, _) = mgr
        .lookup_range_first_k_page(101, &seek, None, None, 10, true)
        .await
        .unwrap();
    assert_eq!(ids, vec![id30], "no tie-breaker must skip all ties");

    // Tie-breaker = id20_b → skip 20a, 20b (<= b); return 20c then 30.
    let (ids, _) = mgr
        .lookup_range_first_k_page(101, &seek, None, Some(&id20_b), 10, true)
        .await
        .unwrap();
    assert_eq!(
        ids,
        vec![id20_c, id30],
        "tie-breaker must return only ties strictly past after_id"
    );
}

/// DESC mirror: ties skipped only when record_id `>= after_id`; ties strictly
/// below it (walking high→low) are returned.
#[tokio::test]
async fn lookup_range_first_k_page_desc_tiebreaker_skips_only_from_id() {
    let (_, mgr) = fresh_mgr().await;
    mgr.register(SortedIndexDefinition::new(101, vec![201]))
        .await
        .unwrap();

    let id20_a = rid_byte(0x10);
    let id20_b = rid_byte(0x20);
    let id20_c = rid_byte(0x30);
    let id10 = rid_byte(0x05);
    for (id, score) in [(id20_a, 20i64), (id20_b, 20), (id20_c, 20), (id10, 10)] {
        mgr.on_record_created(&id, &record_with_int(201, score), 1)
            .await
            .unwrap();
    }

    let seek = enc_i64(20);

    // No tie-breaker → skip all three 20s; only 10 remains (DESC).
    let (ids, _) = mgr
        .lookup_range_first_k_page(101, &seek, None, None, 10, false)
        .await
        .unwrap();
    assert_eq!(ids, vec![id10], "no tie-breaker must skip all ties (DESC)");

    // Tie-breaker = id20_b → skip 20c, 20b (>= b); return 20a then 10 (DESC).
    let (ids, _) = mgr
        .lookup_range_first_k_page(101, &seek, None, Some(&id20_b), 10, false)
        .await
        .unwrap();
    assert_eq!(
        ids,
        vec![id20_a, id10],
        "DESC tie-breaker must return only ties strictly below after_id"
    );
}

#[tokio::test]
async fn lookup_first_k_zero_returns_empty() {
    let (_, mgr) = fresh_mgr().await;
    mgr.register(SortedIndexDefinition::new(101, vec![201]))
        .await
        .unwrap();
    let id = RecordId::new();
    let rec = record_with_int(201, 42);
    mgr.on_record_created(&id, &rec, 1).await.unwrap();
    let got = mgr.lookup_first_k(101, 0).await.unwrap();
    assert!(got.is_empty());
}

#[tokio::test]
async fn lookup_max_returns_largest() {
    let (_, mgr) = fresh_mgr().await;
    mgr.register(SortedIndexDefinition::new(101, vec![201]))
        .await
        .unwrap();
    let mut max_id_for_score = None;
    for score in [50, 10, 30, 5, 20] {
        let id = RecordId::new();
        let rec = record_with_int(201, score);
        mgr.on_record_created(&id, &rec, 1).await.unwrap();
        if score == 50 {
            max_id_for_score = Some(id);
        }
    }
    let got = mgr.lookup_max(101).await.unwrap();
    assert_eq!(got, max_id_for_score);
}

#[tokio::test]
async fn lookup_max_empty_index_returns_none() {
    let (_, mgr) = fresh_mgr().await;
    mgr.register(SortedIndexDefinition::new(101, vec![201]))
        .await
        .unwrap();
    let got = mgr.lookup_max(101).await.unwrap();
    assert!(got.is_none());
}

#[tokio::test]
async fn lookup_last_k_in_value_desc_order() {
    let (_, mgr) = fresh_mgr().await;
    mgr.register(SortedIndexDefinition::new(101, vec![201]))
        .await
        .unwrap();
    let mut score_to_id = Vec::new();
    for score in [50, 10, 30, 5, 20, 40] {
        let id = RecordId::new();
        let rec = record_with_int(201, score);
        mgr.on_record_created(&id, &rec, 1).await.unwrap();
        score_to_id.push((score, id));
    }
    let got = mgr.lookup_last_k(101, 3).await.unwrap();
    assert_eq!(got.len(), 3);
    // Expect the three records with scores 50, 40, 30 — in that order.
    let mut expected = score_to_id.clone();
    expected.sort_by_key(|(s, _)| std::cmp::Reverse(*s));
    let expected_ids: Vec<RecordId> = expected.iter().take(3).map(|(_, id)| *id).collect();
    assert_eq!(got, expected_ids);
}

#[tokio::test]
async fn lookup_last_k_zero_returns_empty() {
    let (_, mgr) = fresh_mgr().await;
    mgr.register(SortedIndexDefinition::new(101, vec![201]))
        .await
        .unwrap();
    let id = RecordId::new();
    let rec = record_with_int(201, 42);
    mgr.on_record_created(&id, &rec, 1).await.unwrap();
    let got = mgr.lookup_last_k(101, 0).await.unwrap();
    assert!(got.is_empty());
}

#[tokio::test]
async fn lookup_last_k_more_than_present_returns_all_in_desc() {
    let (_, mgr) = fresh_mgr().await;
    mgr.register(SortedIndexDefinition::new(101, vec![201]))
        .await
        .unwrap();
    let mut ids_by_score = Vec::new();
    for score in [3, 1, 2] {
        let id = RecordId::new();
        let rec = record_with_int(201, score);
        mgr.on_record_created(&id, &rec, 1).await.unwrap();
        ids_by_score.push((score, id));
    }
    let got = mgr.lookup_last_k(101, 100).await.unwrap();
    assert_eq!(got.len(), 3);
    let mut expected = ids_by_score.clone();
    expected.sort_by_key(|(s, _)| std::cmp::Reverse(*s));
    let expected_ids: Vec<RecordId> = expected.iter().map(|(_, id)| *id).collect();
    assert_eq!(got, expected_ids);
}

#[tokio::test]
async fn on_record_updated_moves_the_entry() {
    let (_, mgr) = fresh_mgr().await;
    mgr.register(SortedIndexDefinition::new(101, vec![201]))
        .await
        .unwrap();
    let id = RecordId::new();
    let old = record_with_int(201, 10);
    let new = record_with_int(201, 100);
    mgr.on_record_created(&id, &old, 1).await.unwrap();
    mgr.on_record_updated(&id, &old, &new, 2).await.unwrap();

    // Old slot is empty; new slot contains the id.
    let r_old = mgr
        .lookup_range(101, Some(&enc_i64(10)), Some(&enc_i64(10)))
        .await
        .unwrap();
    assert!(r_old.is_empty(), "old entry must have been removed");
    let r_new = mgr
        .lookup_range(101, Some(&enc_i64(100)), Some(&enc_i64(100)))
        .await
        .unwrap();
    assert!(r_new.contains(&id), "new entry must be present");
}

#[tokio::test]
async fn on_record_updated_with_same_value_is_noop() {
    let (_, mgr) = fresh_mgr().await;
    mgr.register(SortedIndexDefinition::new(101, vec![201]))
        .await
        .unwrap();
    let id = RecordId::new();
    let rec = record_with_int(201, 10);
    mgr.on_record_created(&id, &rec, 1).await.unwrap();
    // Identical "old" and "new" — same encoded value, skip.
    mgr.on_record_updated(&id, &rec, &rec, 2).await.unwrap();

    let r = mgr
        .lookup_range(101, Some(&enc_i64(10)), Some(&enc_i64(10)))
        .await
        .unwrap();
    assert_eq!(r.len(), 1, "entry must still be there once");
}

#[tokio::test]
async fn on_record_deleted_removes_entry() {
    let (_, mgr) = fresh_mgr().await;
    mgr.register(SortedIndexDefinition::new(101, vec![201]))
        .await
        .unwrap();
    let id = RecordId::new();
    let rec = record_with_int(201, 42);
    mgr.on_record_created(&id, &rec, 1).await.unwrap();
    mgr.on_record_deleted(&id, &rec, 2).await.unwrap();
    let r = mgr
        .lookup_range(101, Some(&enc_i64(42)), Some(&enc_i64(42)))
        .await
        .unwrap();
    assert!(r.is_empty(), "entry must have been removed on delete");
}

#[tokio::test]
async fn missing_field_is_skipped_silently() {
    let (_, mgr) = fresh_mgr().await;
    mgr.register(SortedIndexDefinition::new(101, vec![201]))
        .await
        .unwrap();
    let id = RecordId::new();
    // Record has field 202, not the indexed field 201.
    let mut m = new_map();
    m.insert(InternerKey::new(202), InnerValue::Int(99));
    let rec = InnerValue::Map(m);
    // Must not error; just no entry written.
    mgr.on_record_created(&id, &rec, 1).await.unwrap();
    let r = mgr.lookup_range(101, None, None).await.unwrap();
    assert!(
        r.is_empty(),
        "no entry for record missing the indexed field"
    );
}

#[tokio::test]
async fn drop_index_removes_definition_and_entries() {
    let (_, mgr) = fresh_mgr().await;
    mgr.register(SortedIndexDefinition::new(101, vec![201]))
        .await
        .unwrap();
    for score in 1..=5i64 {
        let id = RecordId::new();
        let rec = record_with_int(201, score);
        mgr.on_record_created(&id, &rec, 1).await.unwrap();
    }
    let dropped = mgr.drop_index(101, None, None).await.unwrap();
    assert!(dropped);
    assert!(!mgr.has_indexes());
    // Re-register the same name — should start empty.
    mgr.register(SortedIndexDefinition::new(101, vec![201]))
        .await
        .unwrap();
    let r = mgr.lookup_range(101, None, None).await.unwrap();
    assert!(r.is_empty(), "no entries after drop+re-register");
}

#[tokio::test]
async fn drop_index_nonexistent_returns_false() {
    let (_, mgr) = fresh_mgr().await;
    assert!(!mgr.drop_index(9999, None, None).await.unwrap());
}

#[tokio::test]
async fn definitions_reload_on_fresh_manager() {
    // Create, register, then build a NEW manager backed by the same
    // info_store — definitions should reload.
    let info_store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    {
        let mgr = SortedIndexManager::new(Arc::clone(&info_store))
            .await
            .unwrap();
        mgr.register(SortedIndexDefinition::new(101, vec![201, 202]))
            .await
            .unwrap();
        mgr.register(SortedIndexDefinition::new(102, vec![300]))
            .await
            .unwrap();
    }

    let mgr2 = SortedIndexManager::new(Arc::clone(&info_store))
        .await
        .unwrap();
    assert!(mgr2.has_indexes());
    assert!(mgr2.find_by_field(&[201, 202]).is_some());
    assert!(mgr2.find_by_field(&[300]).is_some());
}

#[tokio::test]
async fn empty_manager_lookup_range_is_empty() {
    let (_, mgr) = fresh_mgr().await;
    mgr.register(SortedIndexDefinition::new(101, vec![201]))
        .await
        .unwrap();
    let r = mgr.lookup_range(101, None, None).await.unwrap();
    assert!(r.is_empty());
}

/// Regression: an `Eq` query against a string column whose value is
/// a prefix of another column's value must not match the longer one.
/// Pre-fix the encoder appended raw UTF-8 with no terminator, so
/// `prefix||"a"||rid_X` could sort within the bounds we built for
/// `"aa"` and vice versa — the range scan returned wrong records.
#[tokio::test]
async fn string_prefix_does_not_match_longer_value() {
    let (_, mgr) = fresh_mgr().await;
    mgr.register(SortedIndexDefinition::new(101, vec![201]))
        .await
        .unwrap();

    // Insert two records: one with value "a", one with value "aa".
    let rid_a = RecordId::new();
    let rid_aa = RecordId::new();
    mgr.on_record_created(&rid_a, &record_with_str(201, "a"), 1)
        .await
        .unwrap();
    mgr.on_record_created(&rid_aa, &record_with_str(201, "aa"), 1)
        .await
        .unwrap();

    // Range "a"..="a" (i.e. Eq("a")) must return only rid_a, NOT rid_aa.
    let bound_a = enc_str("a");
    let r = mgr
        .lookup_range(101, Some(&bound_a), Some(&bound_a))
        .await
        .unwrap();
    assert!(r.contains(&rid_a), "Eq(\"a\") missed rid_a");
    assert!(
        !r.contains(&rid_aa),
        "Eq(\"a\") incorrectly matched rid_aa — sorted index leaked across string boundary"
    );
    assert_eq!(
        r.len(),
        1,
        "Eq(\"a\") returned {} records, expected 1",
        r.len()
    );

    // Range "aa"..="aa" must return only rid_aa.
    let bound_aa = enc_str("aa");
    let r = mgr
        .lookup_range(101, Some(&bound_aa), Some(&bound_aa))
        .await
        .unwrap();
    assert_eq!(r.len(), 1);
    assert!(r.contains(&rid_aa));
}

// ---------------------------------------------------------------------------
// RV-INDEX-0577E3C4 / RV-INDEX-8F977BF5
// ---------------------------------------------------------------------------

/// Wraps a store and counts direct per-key writes vs batched transacts.
struct CountingStore {
    inner: Arc<dyn Store>,
    transacts: std::sync::atomic::AtomicUsize,
    direct_sets: std::sync::atomic::AtomicUsize,
    direct_removes: std::sync::atomic::AtomicUsize,
}

impl CountingStore {
    fn new(inner: Arc<dyn Store>) -> Self {
        Self {
            inner,
            transacts: std::sync::atomic::AtomicUsize::new(0),
            direct_sets: std::sync::atomic::AtomicUsize::new(0),
            direct_removes: std::sync::atomic::AtomicUsize::new(0),
        }
    }
}

type TestStream = std::pin::Pin<
    Box<
        dyn futures::Stream<
                Item = shamir_storage::error::DbResult<
                    Vec<(shamir_storage::types::RecordKey, bytes::Bytes)>,
                >,
            > + Send,
    >,
>;

#[async_trait::async_trait]
impl Store for CountingStore {
    async fn insert(
        &self,
        value: Bytes,
    ) -> shamir_storage::error::DbResult<shamir_storage::types::RecordKey> {
        self.inner.insert(value).await
    }
    async fn set(
        &self,
        key: shamir_storage::types::RecordKey,
        value: Bytes,
    ) -> shamir_storage::error::DbResult<bool> {
        self.direct_sets
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.inner.set(key, value).await
    }
    async fn get(
        &self,
        key: shamir_storage::types::RecordKey,
    ) -> shamir_storage::error::DbResult<Bytes> {
        self.inner.get(key).await
    }
    async fn remove(
        &self,
        key: shamir_storage::types::RecordKey,
    ) -> shamir_storage::error::DbResult<bool> {
        self.direct_removes
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.inner.remove(key).await
    }
    fn iter_stream(&self, batch_size: usize) -> TestStream {
        self.inner.iter_stream(batch_size)
    }
    fn scan_prefix_stream(&self, prefix: Bytes, batch_size: usize) -> TestStream {
        self.inner.scan_prefix_stream(prefix, batch_size)
    }
    async fn set_many(
        &self,
        items: Vec<(shamir_storage::types::RecordKey, Bytes)>,
    ) -> shamir_storage::error::DbResult<Vec<bool>> {
        self.inner.set_many(items).await
    }
    async fn remove_many(
        &self,
        keys: Vec<shamir_storage::types::RecordKey>,
    ) -> shamir_storage::error::DbResult<Vec<bool>> {
        self.inner.remove_many(keys).await
    }
    async fn transact(
        &self,
        ops: Vec<shamir_storage::types::KvOp>,
    ) -> shamir_storage::error::DbResult<()> {
        self.transacts
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.inner.transact(ops).await
    }
}

/// Old-code failure: the direct update path awaited one `set` and one
/// `remove` per changed key (two per-key round-trips, zero transacts).
/// The fix collapses the mixed remove-then-set batch into ONE `transact`.
#[tokio::test]
async fn rv_index_0577e3c4_direct_update_batches_into_one_transact() {
    let inner: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let counting = Arc::new(CountingStore::new(Arc::clone(&inner)));
    let mgr = SortedIndexManager::new(Arc::clone(&counting) as Arc<dyn Store>)
        .await
        .unwrap();
    mgr.register(SortedIndexDefinition::new(101, vec![201]))
        .await
        .unwrap();

    let id = RecordId::new();
    let old = record_with_int(201, 10);
    let new = record_with_int(201, 100);
    mgr.on_record_created(&id, &old, 1).await.unwrap();
    let sets_after_create = counting
        .direct_sets
        .load(std::sync::atomic::Ordering::SeqCst);
    let transacts_after_create = counting.transacts.load(std::sync::atomic::Ordering::SeqCst);

    mgr.on_record_updated(&id, &old, &new, 2).await.unwrap();

    assert_eq!(
        counting.transacts.load(std::sync::atomic::Ordering::SeqCst),
        transacts_after_create + 1,
        "the update must apply as ONE transact batch"
    );
    assert_eq!(
        counting
            .direct_sets
            .load(std::sync::atomic::Ordering::SeqCst),
        sets_after_create,
        "no per-key direct set may bypass the batch"
    );
    assert_eq!(
        counting
            .direct_removes
            .load(std::sync::atomic::Ordering::SeqCst),
        0,
        "no per-key direct remove may bypass the batch"
    );

    // Correctness: old slot empty, new slot present.
    let r_old = mgr
        .lookup_range(101, Some(&enc_i64(10)), Some(&enc_i64(10)))
        .await
        .unwrap();
    assert!(r_old.is_empty());
    let r_new = mgr
        .lookup_range(101, Some(&enc_i64(100)), Some(&enc_i64(100)))
        .await
        .unwrap();
    assert!(r_new.contains(&id));
}

/// Old-code failure: singular planners consumed `iter_indexes()`, which
/// deep-cloned every `SortedIndexDefinition` on every row. The borrowed
/// snapshot returns the shared node-local Arc with one refcount bump.
#[tokio::test]
async fn rv_index_8f977bf5_sorted_snapshot_shares_arc_without_cloning_defs() {
    let (_, mgr) = fresh_mgr().await;
    mgr.register(SortedIndexDefinition::new(101, vec![201]))
        .await
        .unwrap();
    mgr.register(SortedIndexDefinition::new(102, vec![202]))
        .await
        .unwrap();

    let snap = mgr.snapshot();
    let snap_again = mgr.snapshot();
    assert!(
        Arc::ptr_eq(&snap, &snap_again),
        "snapshot() must return the shared Arc, not a rebuilt Vec"
    );
    assert_eq!(snap.len(), 2);
    let names: Vec<u64> = snap.iter().map(|d| d.name_interned).collect();
    assert!(names.contains(&101) && names.contains(&102));
}

// ============================================================================
// #2205 — same-name direct-create race: `register` is add-if-ABSENT
// ============================================================================
//
// Pre-fix defect: `register` was last-write-wins on `name_interned` (the doc
// explicitly preserved the historical `DashMap::insert` replacement), and
// `mark_ready_at` flips by NAME. Two concurrent same-name registers could
// therefore let the second silently overwrite the first's (possibly still
// `Building`) definition, and the first build's publication flip could
// prematurely mark the FOREIGN definition `Ready`. `SortedIndexManager` is
// directly reachable (`TableManager::sorted_indexes()`), so the guard must
// live HERE, not only in TableManager's `RepoWritePermit`-serialized create.

#[tokio::test]
async fn same_name_sorted_register_rejected_until_first_build_publishes() {
    let (_, mgr) = fresh_mgr().await;

    // Register build A in the Building state (planner-invisible while its
    // backfill is in flight).
    let mut def_a = SortedIndexDefinition::new(9201, vec![301]);
    def_a.state = IndexState::Building;
    let epoch_a = def_a.instance_epoch;
    mgr.register(def_a)
        .await
        .expect("first register must succeed");

    // Same name, different shape: the direct loser. Pre-fix this returned
    // Ok and replaced build A's definition in place.
    let outcome = mgr
        .register(SortedIndexDefinition::new(9201, vec![302]))
        .await;
    assert!(
        matches!(&outcome, Err(shamir_storage::error::DbError::KeyExists(_))),
        "the same-name register must be rejected with DbError::KeyExists, got: {outcome:?}"
    );

    // Publish build A by NAME (mark_ready_at is name-keyed): only build A's
    // definition exists under this name, so only A's epoch/path may become
    // Ready — a foreign definition must never be published by A's flip.
    mgr.mark_ready_at(9201, 42)
        .await
        .expect("mark_ready_at must succeed");

    let registered = mgr
        .find_by_name_interned(9201)
        .expect("definition 9201 must remain registered");
    assert_eq!(
        registered.state,
        IndexState::Ready,
        "build A's definition must be Ready after mark_ready_at"
    );
    assert_eq!(
        registered.instance_epoch, epoch_a,
        "the Ready definition must still be build A's instance"
    );
    assert_eq!(
        registered.field_path,
        vec![301],
        "the Ready definition must still be build A's shape"
    );
}

/// Same-name duplicate over an existing READY definition: `register` must
/// reject with `DbError::KeyExists` and leave the incumbent untouched —
/// fields, `instance_epoch`, and `Ready` state all unchanged.
#[tokio::test]
async fn same_name_sorted_register_rejected_over_existing_ready_def() {
    let (_, mgr) = fresh_mgr().await;

    // Register build A at its default state (Ready — see `IndexState`'s
    // `#[default]`), i.e. a fully published, queryable index.
    let def_a = SortedIndexDefinition::new(9202, vec![311]);
    let epoch_a = def_a.instance_epoch;
    mgr.register(def_a)
        .await
        .expect("first (Ready) register must succeed");

    // Same name, different shape: the duplicate attempt. Pre-fix this
    // returned Ok and replaced build A's definition in place.
    let outcome = mgr
        .register(SortedIndexDefinition::new(9202, vec![312]))
        .await;
    assert!(
        matches!(&outcome, Err(shamir_storage::error::DbError::KeyExists(_))),
        "the same-name duplicate over a Ready index must be rejected with \
         DbError::KeyExists, got: {outcome:?}"
    );

    // The incumbent is untouched: same shape, same epoch, still Ready.
    let registered = mgr
        .find_by_name_interned(9202)
        .expect("definition 9202 must remain registered");
    assert_eq!(
        registered.field_path,
        vec![311],
        "the incumbent's shape must be unchanged"
    );
    assert_eq!(
        registered.instance_epoch, epoch_a,
        "the incumbent's instance_epoch must be unchanged"
    );
    assert_eq!(
        registered.state,
        IndexState::Ready,
        "the incumbent must remain Ready"
    );
}
