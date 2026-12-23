//! Task #2202 — index-level tests: CREATE INDEX driven through the forced
//! parallel backfill scan (small row counts, `TEST_FORCE_PARALLEL_BACKFILL`)
//! must observe the same acceptance semantics as the serial build:
//!
//!   * a UNIQUE index over a table with a duplicate value fails the build
//!     with the SAME `UniqueIndexCreationFailed` error as today, and the
//!     failed build leaves NO live (let alone Ready) index — with the
//!     composed-stream merge the `?` in the consuming loop stops before any
//!     state flip and dropping the scan cancels every remaining chunk, so no
//!     worker can outlive the failed build;
//!   * regular and sorted builds complete Ready/live, backfilled from the
//!     same record set the serial scan yields (the stream-level identity is
//!     pinned in `parallel_backfill_stream_tests`);
//!   * with EXPLICIT record keys placing a duplicate pair in DIFFERENT split
//!     ranges (cluster 0x00 vs 0xFF), the incremental duplicate validation
//!     fails the build with the exact established error tuple (SUM of the
//!     duplicate groups' record counts) BEFORE any index registration.
//!
//! Global-seam note: `TEST_FORCE_PARALLEL_BACKFILL` is crate-global
//! `#[cfg(test)]` state; every test here is `#[serial_test::serial]`.

use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;

use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{RecordKey, Store};
use shamir_tx::{MvccStore, RepoTxGate};
use shamir_types::core::interner::InternerKey;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use crate::table_manager::accessors::chunked_snapshot_scan::TEST_SPLIT_OVER_CALLS;
use crate::table_manager::backfill_record_scan::TEST_FORCE_PARALLEL_BACKFILL;
use crate::table_manager::TableManager;

async fn make_mvcc_table() -> (TableManager, Arc<MvccStore>) {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let history: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let base = TableManager::create("t".into(), data, info).await.unwrap();
    let gate = Arc::new(RepoTxGate::fresh());
    let mvcc = Arc::new(MvccStore::new(history, Arc::clone(&gate)));
    (base.with_mvcc_store(Arc::clone(&mvcc)), mvcc)
}

async fn intern_field(tbl: &TableManager, field: &str) -> InternerKey {
    let interner = tbl.interner().get().await.unwrap();
    let key = interner.touch_ind(field).unwrap().into_key();
    tbl.interner().persist().await.unwrap();
    key
}

async fn insert_with_value(tbl: &TableManager, field: &str, value: &str) -> RecordId {
    let key = intern_field(tbl, field).await;
    let mut m = new_map();
    m.insert(key, InnerValue::Str(value.to_string()));
    tbl.insert(&InnerValue::Map(m)).await.unwrap()
}

/// Deterministic skewed 16-byte `RecordId`: cluster byte 0x00 / 0x80 / 0xFF
/// (bottom / middle / top of the key space), with `index` in the last byte —
/// EXPLICIT key placement (never generated ids), so duplicate rows provably
/// land in DIFFERENT split ranges.
fn skewed_record_id(cluster: u8, index: u8) -> RecordId {
    let mut bytes = [0u8; 16];
    bytes[0] = cluster;
    bytes[15] = index;
    RecordId(bytes)
}

/// Insert `{field: value}` under an EXPLICIT record id (direct MVCC write;
/// explicit keys — never generated ones — so the duplicate pair provably
/// lands in DIFFERENT split ranges).
async fn insert_with_explicit_id(
    mvcc: &Arc<MvccStore>,
    field_key: &InternerKey,
    id: RecordId,
    value: &str,
) {
    let mut m = new_map();
    m.insert(field_key.clone(), InnerValue::Str(value.to_string()));
    mvcc.set_versioned(
        RecordKey::from_slice(id.as_bytes()),
        InnerValue::Map(m).to_bytes().unwrap(),
    )
    .await
    .unwrap();
}

#[tokio::test]
#[serial_test::serial]
async fn unique_duplicate_under_parallel_backfill_fails_and_leaves_no_ready_index() {
    let (tbl, mvcc) = make_mvcc_table().await;
    for v in ["a@x", "b@x", "a@x", "c@x"] {
        insert_with_value(&tbl, "email", v).await;
    }
    mvcc.drain_to_history().await.unwrap();
    // The error carries `name_interned.to_string()` — the interned u64 ID of
    // the index NAME rendered as a string, not the human name. Capture the
    // expected ID via the same interner before CREATE.
    let expected_name_id = intern_field(&tbl, "email_uniq").await.id().to_string();
    TEST_FORCE_PARALLEL_BACKFILL.store(true, Relaxed);
    TEST_SPLIT_OVER_CALLS.store(0, Relaxed);
    let result = tbl.create_unique_index("email_uniq", &["email"]).await;
    TEST_FORCE_PARALLEL_BACKFILL.store(false, Relaxed);
    assert!(
        TEST_SPLIT_OVER_CALLS.load(Relaxed) >= 1,
        "the failing build must have run the parallel chunked branch"
    );
    // Same error SHAPE and VALUES as today, regardless of which chunk found
    // the duplicate. The exact tuple is pinned against the construction in
    // `shamir-index/src/base_index/index_manager_unique/create.rs`:
    // `index_def.name_interned.to_string()`, the SUM of record counts over
    // the duplicate groups (here one group of two rows → 2), and the fixed
    // generic sample (hash keys cannot be decoded back to values).
    match result {
        Err(DbError::UniqueIndexCreationFailed(name, count, sample)) => {
            assert_eq!(
                name, expected_name_id,
                "error must carry the interned index-name ID string"
            );
            assert_eq!(count, 2, "one two-row duplicate group → summed count 2");
            assert_eq!(
                sample, "<duplicate indexed values>",
                "sample is the fixed generic placeholder, not decoded values"
            );
        }
        other => panic!("expected UniqueIndexCreationFailed, got: {other:?}"),
    }
    // A failed build leaves no Ready index (no live registration at all).
    assert!(
        !tbl.unique_index_exists("email_uniq").await,
        "failed unique build must not leave a live index"
    );
    assert!(
        tbl.index_manager_ref()
            .iter_unique_indexes()
            .next()
            .is_none(),
        "unique index_manager snapshot must be empty after the failed build"
    );
    assert!(
        tbl.index_manager_ref().iter_indexes().next().is_none(),
        "regular family must be untouched by the failed unique build"
    );
}

#[tokio::test]
#[serial_test::serial]
async fn regular_index_forced_parallel_build_is_ready_and_live() {
    let (tbl, mvcc) = make_mvcc_table().await;
    for i in 0..6 {
        insert_with_value(&tbl, "tag", &format!("v{i}")).await;
    }
    mvcc.drain_to_history().await.unwrap();
    TEST_FORCE_PARALLEL_BACKFILL.store(true, Relaxed);
    let result = tbl.create_index("tag_idx", &["tag"]).await;
    TEST_FORCE_PARALLEL_BACKFILL.store(false, Relaxed);
    result.expect("regular index build over the parallel scan must succeed");
    assert!(tbl.index_exists("tag_idx").await);
    let defs: Vec<_> = tbl.index_manager_ref().iter_indexes().collect();
    assert_eq!(defs.len(), 1, "exactly one regular index registered");
    assert!(
        matches!(defs[0].state, shamir_index::state::IndexState::Ready),
        "the finished build must be Ready, got {:?}",
        defs[0].state
    );
}

#[tokio::test]
#[serial_test::serial]
async fn sorted_index_forced_parallel_build_is_ready_and_live() {
    let (tbl, mvcc) = make_mvcc_table().await;
    for i in 0..6 {
        insert_with_value(&tbl, "score", &format!("s{i}")).await;
    }
    mvcc.drain_to_history().await.unwrap();
    TEST_FORCE_PARALLEL_BACKFILL.store(true, Relaxed);
    let result = tbl
        .create_sorted_index_with_include("score_idx", &["score"], Vec::new())
        .await;
    TEST_FORCE_PARALLEL_BACKFILL.store(false, Relaxed);
    result.expect("sorted index build over the parallel scan must succeed");
    assert!(
        tbl.sorted_index_exists("score_idx").await,
        "sorted index must be live after the build"
    );
    assert!(
        !tbl.sorted_indexes().iter_indexes().is_empty(),
        "sorted index snapshot must contain the finished build"
    );
}

/// Task #2202 (reviewer finding #4): a duplicate pair placed by EXPLICIT
/// record keys in DIFFERENT split ranges (one row clustered at the very
/// bottom of the key space, one at the very top — never generated ids) must
/// fail the unique build with the exact established error tuple —
/// `UniqueIndexCreationFailed(name_interned.to_string(), 2,
/// "<duplicate indexed values>")` — and leave NO index registered in ANY
/// family.
#[tokio::test]
#[serial_test::serial]
async fn duplicate_pair_in_different_split_ranges_fails_before_registration() {
    let (tbl, mvcc) = make_mvcc_table().await;
    let field_key = intern_field(&tbl, "tag").await;
    let id_low = skewed_record_id(0x00, 1);
    let id_high = skewed_record_id(0xFF, 2);
    insert_with_explicit_id(&mvcc, &field_key, id_low, "dup").await;
    insert_with_explicit_id(&mvcc, &field_key, id_high, "dup").await;
    mvcc.drain_to_history().await.unwrap();
    // The explicit-id writes bypass `insert`, so the cheap record counter is
    // set to the true row count (2) — the estimate `split_over` needs for a
    // real multi-chunk split (chunk count = min(4·workers, 2) = 2, so the
    // duplicate pair provably sits in two different chunks).
    tbl.counter().set(2).await.unwrap();

    // The error's first field is the interned index-NAME id as a string.
    let expected_name_id = intern_field(&tbl, "tag_uniq").await.id().to_string();
    TEST_FORCE_PARALLEL_BACKFILL.store(true, Relaxed);
    TEST_SPLIT_OVER_CALLS.store(0, Relaxed);
    let result = tbl.create_unique_index("tag_uniq", &["tag"]).await;
    TEST_FORCE_PARALLEL_BACKFILL.store(false, Relaxed);

    assert!(
        TEST_SPLIT_OVER_CALLS.load(Relaxed) >= 1,
        "the failing build must run the parallel chunked branch"
    );
    match result {
        Err(DbError::UniqueIndexCreationFailed(name, count, sample)) => {
            assert_eq!(
                name, expected_name_id,
                "error must carry the interned index-name ID string"
            );
            assert_eq!(
                count, 2,
                "the single duplicate group's summed record count is 2"
            );
            assert_eq!(
                sample, "<duplicate indexed values>",
                "sample is the fixed generic placeholder"
            );
        }
        other => panic!("expected UniqueIndexCreationFailed, got: {other:?}"),
    }
    // No registration in ANY family — the build failed BEFORE registering.
    assert!(
        !tbl.unique_index_exists("tag_uniq").await,
        "failed unique build must not leave a live index"
    );
    assert!(
        tbl.index_manager_ref()
            .iter_unique_indexes()
            .next()
            .is_none(),
        "unique index_manager snapshot must be empty after the failed build"
    );
    assert!(
        tbl.index_manager_ref().iter_indexes().next().is_none(),
        "regular family must be untouched by the failed unique build"
    );
}

/// Task #2202 — duplicate-count identity: THREE rows carrying the SAME
/// indexed value, placed by EXPLICIT record ids across three key-space
/// clusters (0x00 / 0x80 / 0xFF — never generated ids), must fail the unique
/// build with the exact established tuple whose count is the SUM over the
/// duplicate group — `UniqueIndexCreationFailed(name_interned.to_string(),
/// 3, "<duplicate indexed values>")` — accumulated through the COMPLETE
/// scan, BEFORE any index registration.
#[tokio::test]
#[serial_test::serial]
async fn triple_duplicate_reports_full_summed_count() {
    let (tbl, mvcc) = make_mvcc_table().await;
    let field_key = intern_field(&tbl, "tag").await;
    let ids = [
        skewed_record_id(0x00, 1),
        skewed_record_id(0x80, 2),
        skewed_record_id(0xFF, 3),
    ];
    for id in &ids {
        insert_with_explicit_id(&mvcc, &field_key, *id, "dup").await;
    }
    mvcc.drain_to_history().await.unwrap();
    // Explicit-id writes bypass `insert`, so the cheap record counter is set
    // to the true row count (3) — the estimate `split_over` needs for a real
    // multi-chunk split.
    tbl.counter().set(3).await.unwrap();

    let expected_name_id = intern_field(&tbl, "tag_uniq").await.id().to_string();
    TEST_FORCE_PARALLEL_BACKFILL.store(true, Relaxed);
    TEST_SPLIT_OVER_CALLS.store(0, Relaxed);
    let result = tbl.create_unique_index("tag_uniq", &["tag"]).await;
    TEST_FORCE_PARALLEL_BACKFILL.store(false, Relaxed);

    assert!(
        TEST_SPLIT_OVER_CALLS.load(Relaxed) >= 1,
        "the failing build must run the parallel chunked branch"
    );
    match result {
        Err(DbError::UniqueIndexCreationFailed(name, count, sample)) => {
            assert_eq!(
                name, expected_name_id,
                "error must carry the interned index-name ID string"
            );
            assert_eq!(
                count, 3,
                "the summed record count over the duplicate group is 3"
            );
            assert_eq!(
                sample, "<duplicate indexed values>",
                "sample is the fixed generic placeholder"
            );
        }
        other => panic!("expected UniqueIndexCreationFailed, got: {other:?}"),
    }
    assert!(
        !tbl.unique_index_exists("tag_uniq").await,
        "failed unique build must not leave a live index"
    );
    assert!(
        tbl.index_manager_ref()
            .iter_unique_indexes()
            .next()
            .is_none(),
        "unique index_manager snapshot must be empty after the failed build"
    );
    assert!(
        tbl.index_manager_ref().iter_indexes().next().is_none(),
        "regular family must be untouched by the failed unique build"
    );
}
