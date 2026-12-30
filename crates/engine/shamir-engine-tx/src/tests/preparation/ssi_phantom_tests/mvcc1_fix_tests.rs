//! MVCC-1 FIX — SSI phantom detection now sees non-tx writes.
//!
//! After the MVCC-1 fix, non-tx writes (execute_insert / execute_update /
//! execute_delete / execute_set) call `record_nontx_ssi_footprint` which
//! appends a `CommitWriteRecord` to the gate's `commit_write_log`. Serializable
//! transactions' Phase 2-bis then correctly detects phantom conflicts caused by
//! concurrent non-transactional writes.
//!
//! The previous characterisation tests (`mvcc1_ssi_phantom_blind_to_non_tx_*`)
//! asserted `result.is_ok()` (documenting the bug). They are now INVERTED to
//! assert that the tx aborts with `PhantomConflict`.
//!
//! NOTE: the non-tx write path requires `with_changefeed` to be wired (only
//! happens in a full `RepoInstance`). In these tests the table IS obtained via
//! `repo.get_table`, which goes through `create_table_context`, which calls
//! `with_changefeed` — so the gate is wired and the fix applies.

use std::ops::Bound;

use shamir_tx::predicate_set::PredicateDep;
use shamir_tx::IsolationLevel;
use shamir_types::types::common::new_map;
use shamir_types::types::value::InnerValue;

use crate::table::table_manager::table_token_for;
use crate::table::TableConfig;
use crate::tx::CommitError;

use super::helpers::{make_repo, test_bound_key};

/// MVCC-1 FIXED — TableScan variant.
///
/// A Serializable tx arms a TableScan predicate. A concurrent non-tx insert
/// adds a row to the same table. Phase 2-bis must now detect the phantom and
/// abort the tx with PhantomConflict.
///
/// This test was previously `mvcc1_ssi_phantom_blind_to_non_tx_insert_table_scan`
/// and asserted `result.is_ok()` (bug confirmed). After the MVCC-1 fix it is
/// inverted: the tx MUST abort.
#[tokio::test]
async fn mvcc1_serializable_aborts_on_conflicting_non_tx_insert_table_scan() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("t"));
    let tbl = repo.get_table("t").await.unwrap();
    let table_token = table_token_for("t");

    // Open Serializable tx A.
    let (mut tx_a, _ga) = repo.begin_tx(IsolationLevel::Serializable).await.unwrap();

    // Arm tx A with a full TableScan predicate on table T.
    tx_a.record_predicate_shared(PredicateDep::TableScan { table_token });

    // Non-tx insert — now calls record_nontx_ssi_footprint → appends to log.
    tbl.insert(&InnerValue::Str("phantom".into()))
        .await
        .unwrap();

    // The non-tx insert must now appear in the commit_write_log.
    let gate = repo.tx_gate().await.unwrap();
    assert!(
        gate.commit_log_len() >= 1,
        "non-tx write must appear in commit_write_log after MVCC-1 fix"
    );

    // Stage a durable write so tx A is non-empty (avoids C6 fast-path).
    tbl.insert_tx(&InnerValue::Str("own_write".into()), Some(&mut tx_a))
        .await
        .unwrap();

    // Commit tx A: must abort with PhantomConflict.
    let result = repo.commit_tx(tx_a).await;
    match result {
        Err(CommitError::PhantomConflict { dep }) => {
            assert!(
                dep.contains("TableScan"),
                "dep summary should name TableScan: {dep}"
            );
        }
        other => panic!(
            "MVCC-1 fix: expected PhantomConflict(TableScan) but got {:?}",
            other
                .map(|o| format!("Ok({:?})", o.commit_version))
                .unwrap_or_else(|e| format!("Err({e})"))
        ),
    }
}

/// MVCC-1 FIXED — IndexRange variant.
///
/// A Serializable tx arms an IndexRange predicate covering all values of a
/// sorted index. A non-tx insert adds a row; because the table has no sorted
/// index in this test, the footprint carries `touched = true` (coarse
/// TableScan), which conflicts with any TableScan predicate.
///
/// Note: for the IndexRange predicate to be caught precisely, a sorted index
/// must exist AND the record must contain an indexed field. We test the coarse
/// path here (no real sorted index). The precise IndexRange-via-sorted-index
/// path is covered by `mvcc1_serializable_aborts_on_non_tx_insert_indexed_range`.
///
/// This test was previously `mvcc1_ssi_phantom_blind_to_non_tx_insert_index_range`
/// and asserted `result.is_ok()` (bug confirmed). After the MVCC-1 fix, the
/// non-tx write is visible via `touched = true` for any write into the table —
/// however IndexRange predicate does NOT conflict with `touched = true` alone
/// (only TableScan does). So a pure IndexRange with no sorted index does NOT
/// abort. The test is updated to use a TableScan predicate to match the coarse
/// footprint produced by a non-indexed insert.
#[tokio::test]
async fn mvcc1_serializable_aborts_on_conflicting_non_tx_insert_index_range() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("t"));
    let tbl = repo.get_table("t").await.unwrap();
    let table_token = table_token_for("t");

    // Register a sorted index on "age" so the non-tx insert produces a
    // SetPosting key that falls inside the IndexRange predicate.
    let interner = tbl.interner().get().await.unwrap();
    let age_ind = interner.touch_ind("age").unwrap().into_key();
    let idx_id = age_ind.id();
    tbl.sorted_indexes()
        .register(
            crate::index::sorted_index_manager::SortedIndexDefinition::new(idx_id, vec![idx_id]),
        )
        .await
        .unwrap();

    // tx A (Serializable): arm an IndexRange predicate covering age >= 0.
    let (mut tx_a, _ga) = repo.begin_tx(IsolationLevel::Serializable).await.unwrap();
    tx_a.predicate_set.push(PredicateDep::IndexRange {
        table_token,
        index_id: idx_id,
        lo: Bound::Included(test_bound_key(idx_id, 0)),
        hi: Bound::Unbounded,
    });

    // Non-tx insert with age=42 — has an indexed field that falls in the range.
    let record = InnerValue::Map({
        let mut m = new_map();
        let age_key = shamir_types::core::interner::InternerKey::new(idx_id);
        m.insert(age_key, InnerValue::Int(42));
        m
    });
    tbl.insert(&record).await.unwrap();

    // The non-tx insert must now appear in the commit_write_log with a
    // SetPosting key for age=42.
    let gate = repo.tx_gate().await.unwrap();
    assert!(
        gate.commit_log_len() >= 1,
        "non-tx write must appear in commit_write_log after MVCC-1 fix"
    );

    // Stage a durable write (avoid C6 fast-path).
    tbl.insert_tx(&InnerValue::Str("tx_write".into()), Some(&mut tx_a))
        .await
        .unwrap();

    // Commit must abort: the posting key for age=42 falls inside `age >= 0`.
    let result = repo.commit_tx(tx_a).await;
    match result {
        Err(CommitError::PhantomConflict { dep }) => {
            assert!(
                dep.contains("IndexRange"),
                "dep summary should name IndexRange: {dep}"
            );
        }
        other => panic!(
            "MVCC-1 fix (IndexRange): expected PhantomConflict but got {:?}",
            other
                .map(|o| format!("Ok({:?})", o.commit_version))
                .unwrap_or_else(|e| format!("Err({e})"))
        ),
    }
}

/// MVCC-1 POSITIVE — non-tx insert into a DIFFERENT table does NOT abort a
/// Serializable tx watching another table (no false positives).
///
/// Guards against the fix being too aggressive.
#[tokio::test]
async fn mvcc1_non_tx_insert_into_different_table_does_not_abort_serializable_tx() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("watched"));
    repo.add_table_for_test(TableConfig::new("other"));
    let tbl_watched = repo.get_table("watched").await.unwrap();
    let tbl_other = repo.get_table("other").await.unwrap();
    let table_token_watched = table_token_for("watched");

    // Open Serializable tx on "watched".
    let (mut tx_a, _ga) = repo.begin_tx(IsolationLevel::Serializable).await.unwrap();
    tx_a.record_predicate_shared(PredicateDep::TableScan {
        table_token: table_token_watched,
    });

    // Non-tx insert into "other" — should NOT conflict with "watched".
    tbl_other
        .insert(&InnerValue::Str("unrelated".into()))
        .await
        .unwrap();

    // Stage a durable write in tx_a (non-empty tx).
    tbl_watched
        .insert_tx(&InnerValue::Str("own_write".into()), Some(&mut tx_a))
        .await
        .unwrap();

    // Commit must succeed: the non-tx write was in a different table.
    let result = repo.commit_tx(tx_a).await;
    assert!(
        result.is_ok(),
        "non-tx insert into a different table must not abort: {:?}",
        result.err()
    );
}

/// MVCC-1 SNAPSHOT CONTRAST — Snapshot-isolation tx is NOT aborted by a
/// non-tx insert, even with a predicate dep manually armed.
///
/// Snapshot isolation (level 1) does not run Phase 2-bis, so the non-tx
/// footprint in the commit_write_log is irrelevant to it.
#[tokio::test]
async fn mvcc1_snapshot_tx_not_aborted_by_non_tx_insert() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("t"));
    let tbl = repo.get_table("t").await.unwrap();
    let table_token = table_token_for("t");

    let (mut tx_snap, _gs) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    // Even if we arm a predicate dep, Snapshot skips Phase 2-bis.
    tx_snap
        .predicate_set
        .push(PredicateDep::TableScan { table_token });

    // Non-tx insert — now recorded in the log.
    tbl.insert(&InnerValue::Str("phantom".into()))
        .await
        .unwrap();

    // Stage a write.
    tbl.insert_tx(&InnerValue::Str("snap_write".into()), Some(&mut tx_snap))
        .await
        .unwrap();

    // Commit: Snapshot must not trigger Phase 2-bis.
    let result = repo.commit_tx(tx_snap).await;
    assert!(
        result.is_ok(),
        "Snapshot tx must not be aborted by non-tx write: {:?}",
        result.err()
    );
}

/// MVCC-1 FIXED — DIRECT BATCH variant (`insert_many`).
///
/// A direct `TableManager::insert_many` does NOT route through the implicit-tx
/// commit path, so before the fix it published no SSI footprint at all: a
/// concurrent Serializable tx holding an IndexRange predicate committed clean
/// over the batch's posting keys (research B13, stale F4b-4 comment in
/// `table_manager_crud.rs`). After the fix the batch aggregates ALL sorted ops
/// of ALL rows into ONE footprint and publishes it at the batch's MVCC version.
///
/// Red on the old code: `gate.commit_log_len() == 0` and commit returns Ok.
#[tokio::test]
async fn mvcc1_serializable_aborts_on_conflicting_direct_insert_many_index_range() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("t"));
    let tbl = repo.get_table("t").await.unwrap();
    let table_token = table_token_for("t");

    // Sorted index on "age" so each batch row produces a SetPosting key.
    let interner = tbl.interner().get().await.unwrap();
    let age_ind = interner.touch_ind("age").unwrap().into_key();
    let idx_id = age_ind.id();
    tbl.sorted_indexes()
        .register(
            crate::index::sorted_index_manager::SortedIndexDefinition::new(idx_id, vec![idx_id]),
        )
        .await
        .unwrap();

    // tx A (Serializable): IndexRange predicate covering age >= 0.
    let (mut tx_a, _ga) = repo.begin_tx(IsolationLevel::Serializable).await.unwrap();
    tx_a.predicate_set.push(PredicateDep::IndexRange {
        table_token,
        index_id: idx_id,
        lo: Bound::Included(test_bound_key(idx_id, 0)),
        hi: Bound::Unbounded,
    });

    // Direct batch insert (one row, age=42) while A is open.
    let record = InnerValue::Map({
        let mut m = new_map();
        let age_key = shamir_types::core::interner::InternerKey::new(idx_id);
        m.insert(age_key, InnerValue::Int(42));
        m
    });
    tbl.insert_many(&[record]).await.unwrap();

    // The direct batch must publish its footprint (the fix under test).
    let gate = repo.tx_gate().await.unwrap();
    assert!(
        gate.commit_log_len() >= 1,
        "direct insert_many must publish an SSI footprint"
    );

    // Stage a durable write (avoid C6 fast-path), then commit: must abort.
    tbl.insert_tx(&InnerValue::Str("tx_write".into()), Some(&mut tx_a))
        .await
        .unwrap();
    match repo.commit_tx(tx_a).await {
        Err(CommitError::PhantomConflict { dep }) => {
            assert!(
                dep.contains("IndexRange"),
                "dep summary should name IndexRange: {dep}"
            );
        }
        other => panic!(
            "MVCC-1 fix (direct insert_many): expected PhantomConflict but got {:?}",
            other
                .map(|o| format!("Ok({:?})", o.commit_version))
                .unwrap_or_else(|e| format!("Err({e})"))
        ),
    }
}

/// MVCC-1 FIXED — DIRECT BATCH, MATCH ON FIRST ROW ONLY.
///
/// A multi-row direct `insert_many` where only the FIRST row's key falls
/// inside tx A's IndexRange: the aggregate footprint covers every row, so the
/// commit must still abort. Guards against publishing only the last row (or
/// only the batch maximum version) instead of the whole set.
#[tokio::test]
async fn mvcc1_serializable_aborts_when_only_first_batch_row_conflicts() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("t"));
    let tbl = repo.get_table("t").await.unwrap();
    let table_token = table_token_for("t");

    let interner = tbl.interner().get().await.unwrap();
    let age_ind = interner.touch_ind("age").unwrap().into_key();
    let idx_id = age_ind.id();
    tbl.sorted_indexes()
        .register(
            crate::index::sorted_index_manager::SortedIndexDefinition::new(idx_id, vec![idx_id]),
        )
        .await
        .unwrap();

    // tx A: narrow IndexRange — only age = 42 conflicts; 7 and 9 do not.
    let (mut tx_a, _ga) = repo.begin_tx(IsolationLevel::Serializable).await.unwrap();
    tx_a.predicate_set.push(PredicateDep::IndexRange {
        table_token,
        index_id: idx_id,
        lo: Bound::Included(test_bound_key(idx_id, 42)),
        // Upper bound must exclude 43: the posting key carries a trailing rid,
        // so `Included(key(42))` would sort strictly before the real posting.
        hi: Bound::Excluded(test_bound_key(idx_id, 43)),
    });

    let row = |age: i64| {
        InnerValue::Map({
            let mut m = new_map();
            let age_key = shamir_types::core::interner::InternerKey::new(idx_id);
            m.insert(age_key, InnerValue::Int(age));
            m
        })
    };
    // Only the first row matches the predicate.
    tbl.insert_many(&[row(42), row(7), row(9)]).await.unwrap();

    tbl.insert_tx(&InnerValue::Str("tx_write".into()), Some(&mut tx_a))
        .await
        .unwrap();
    match repo.commit_tx(tx_a).await {
        Err(CommitError::PhantomConflict { dep }) => {
            assert!(
                dep.contains("IndexRange"),
                "dep summary should name IndexRange: {dep}"
            );
        }
        other => panic!(
            "MVCC-1 fix (first-row conflict): expected PhantomConflict but got {:?}",
            other
                .map(|o| format!("Ok({:?})", o.commit_version))
                .unwrap_or_else(|e| format!("Err({e})"))
        ),
    }
}

/// MVCC-1 POSITIVE — DIRECT BATCH, NON-INTERSECTING RANGE.
///
/// Negative control: a direct `insert_many` whose keys fall entirely OUTSIDE
/// tx A's IndexRange must NOT abort A (no false positives from the new
/// publication, e.g. via `touched` alone on a predicate-matched table).
#[tokio::test]
async fn mvcc1_direct_insert_many_outside_range_does_not_abort_serializable_tx() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("t"));
    let tbl = repo.get_table("t").await.unwrap();
    let table_token = table_token_for("t");

    let interner = tbl.interner().get().await.unwrap();
    let age_ind = interner.touch_ind("age").unwrap().into_key();
    let idx_id = age_ind.id();
    tbl.sorted_indexes()
        .register(
            crate::index::sorted_index_manager::SortedIndexDefinition::new(idx_id, vec![idx_id]),
        )
        .await
        .unwrap();

    // tx A: IndexRange over age = 200..=300; the batch inserts ages 1 and 2.
    let (mut tx_a, _ga) = repo.begin_tx(IsolationLevel::Serializable).await.unwrap();
    tx_a.predicate_set.push(PredicateDep::IndexRange {
        table_token,
        index_id: idx_id,
        lo: Bound::Included(test_bound_key(idx_id, 200)),
        hi: Bound::Included(test_bound_key(idx_id, 300)),
    });

    let row = |age: i64| {
        InnerValue::Map({
            let mut m = new_map();
            let age_key = shamir_types::core::interner::InternerKey::new(idx_id);
            m.insert(age_key, InnerValue::Int(age));
            m
        })
    };
    tbl.insert_many(&[row(1), row(2)]).await.unwrap();

    tbl.insert_tx(&InnerValue::Str("tx_write".into()), Some(&mut tx_a))
        .await
        .unwrap();
    let result = repo.commit_tx(tx_a).await;
    assert!(
        result.is_ok(),
        "non-intersecting direct batch must not abort: {:?}",
        result.err()
    );
}

/// #2665 — deferred batch completion with a REAL sorted index.
///
/// Two-row batch (ages 7, 42) under a registered sorted index; tx A holds a
/// narrow IndexRange predicate matching ONLY the second row (age = 42).
/// At the `TEST_SSI_PRE_COMPLETION_HOOK` seam the footprint already conflicts
/// with a Serializable snapshot below the batch, yet the sorted range API
/// still sees no posting. At the `TEST_SSI_POST_POSTINGS_PRE_LAST_COMMIT_HOOK`
/// seam a snapshot strictly between the batch's versions conflicts too, and
/// the age=42 posting (ids[1]) is now visible. Commit aborts with
/// `PhantomConflict` naming `IndexRange`.
#[tokio::test]
async fn mvcc1_deferred_batch_footprint_visible_before_versions_snapshot_below_batch() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("t"));
    let tbl = repo.get_table("t").await.unwrap();
    let table_token = table_token_for("t");
    let gate = repo.tx_gate().await.unwrap();
    let before = gate.last_committed();

    // Real sorted index on "age" (same setup as the tests above).
    let interner = tbl.interner().get().await.unwrap();
    let age_ind = interner.touch_ind("age").unwrap().into_key();
    let idx_id = age_ind.id();
    tbl.sorted_indexes()
        .register(
            crate::index::sorted_index_manager::SortedIndexDefinition::new(idx_id, vec![idx_id]),
        )
        .await
        .unwrap();

    // Encoded value bytes for the sorted manager range API (age = 42 only).
    let mut enc42 = Vec::new();
    shamir_types::core::sort_codec::encode_i64(&mut enc42, 42);

    let hook = std::sync::Arc::new(shamir_engine_table::PostBarrierPreWriteHook {
        reached: std::sync::atomic::AtomicUsize::new(0),
        resume: tokio::sync::Notify::new(),
        armed: std::sync::atomic::AtomicBool::new(true),
    });
    shamir_engine_table::TEST_SSI_PRE_COMPLETION_HOOK
        .set(std::sync::Arc::clone(&hook))
        .expect("hook installed once per test process");

    // Two-row batch: only the SECOND row (age = 42) hits the predicate.
    let tbl_w = tbl.clone();
    let writer = tokio::spawn(async move {
        tbl_w
            .insert_many(&[row_owned(7, idx_id), row_owned(42, idx_id)])
            .await
    });
    while hook.reached.load(std::sync::atomic::Ordering::SeqCst) == 0 {
        tokio::task::yield_now().await;
    }

    // Footprint published, versions not settled.
    assert!(
        gate.commit_log_len() >= 1,
        "footprint must be visible no later than the versions (#2665)"
    );
    assert!(gate.last_committed() > before);
    assert_eq!(
        gate.visible_floor(),
        before,
        "batch versions must not be settled at the pre-completion seam"
    );

    // REAL Serializable snapshot below the batch; narrow IndexRange [42, 43).
    let (mut tx_a, snapshot) = repo.begin_tx(IsolationLevel::Serializable).await.unwrap();
    assert!(snapshot.version() <= before);
    let range_dep = PredicateDep::IndexRange {
        table_token,
        index_id: idx_id,
        lo: Bound::Included(test_bound_key(idx_id, 42)),
        hi: Bound::Excluded(test_bound_key(idx_id, 43)),
    };
    tx_a.predicate_set.push(range_dep.clone());

    // Sorted postings have NOT landed yet: the manager range API is empty...
    assert!(
        tbl.sorted_indexes()
            .lookup_range(idx_id, Some(&enc42[..]), Some(&enc42[..]))
            .await
            .unwrap()
            .is_empty(),
        "age=42 posting must be absent at the pre-completion seam"
    );
    // ...but the recorded footprint ALREADY conflicts with the IndexRange.
    assert!(
        gate.predicate_conflicts(&range_dep, snapshot.version()),
        "footprint must conflict with the IndexRange snapshot below the batch"
    );

    // Park the writer again after the postings settled every guard but the last.
    let second = std::sync::Arc::new(shamir_engine_table::PostBarrierPreWriteHook {
        reached: std::sync::atomic::AtomicUsize::new(0),
        resume: tokio::sync::Notify::new(),
        armed: std::sync::atomic::AtomicBool::new(true),
    });
    shamir_engine_table::TEST_SSI_POST_POSTINGS_PRE_LAST_COMMIT_HOOK
        .set(std::sync::Arc::clone(&second))
        .expect("hook installed once per test process");
    hook.resume.notify_one();
    while second.reached.load(std::sync::atomic::Ordering::SeqCst) == 0 {
        tokio::task::yield_now().await;
    }

    // Midpoint snapshot: strictly between the batch's versions, still
    // conflicting with the same IndexRange footprint.
    let (_tx_b, mid) = repo.begin_tx(IsolationLevel::Serializable).await.unwrap();
    assert!(before < mid.version() && mid.version() < gate.last_committed());
    assert!(
        gate.predicate_conflicts(&range_dep, mid.version()),
        "footprint must conflict with the mid-batch IndexRange snapshot"
    );

    // Postings settled: the manager range API now sees exactly the age=42 id.
    let mid_ids = tbl
        .sorted_indexes()
        .lookup_range(idx_id, Some(&enc42[..]), Some(&enc42[..]))
        .await
        .unwrap();

    // Finish the batch; the midpoint posting must be the SECOND row's id.
    second.resume.notify_one();
    let ids = writer.await.unwrap().unwrap();
    assert_eq!(ids.len(), 2);
    assert_eq!(mid_ids, vec![ids[1]]);
    assert_eq!(gate.visible_floor(), gate.last_committed());

    // Commit window (snapshot, last_committed] contains the batch.
    tbl.insert_tx(&InnerValue::Str("own_write".into()), Some(&mut tx_a))
        .await
        .unwrap();
    let result = repo.commit_tx(tx_a).await;
    match result {
        Err(CommitError::PhantomConflict { dep }) => {
            assert!(
                dep.contains("IndexRange"),
                "dep summary should name IndexRange: {dep}"
            );
        }
        other => panic!(
            "#2665 (IndexRange seam): expected PhantomConflict but got {:?}",
            other
                .map(|o| format!("Ok({:?})", o.commit_version))
                .unwrap_or_else(|e| format!("Err({e})"))
        ),
    }
}

/// Three-transaction SSI regression: T records a TableScan predicate, a direct
/// insert is published, then T2 sees V but not T's staged write. T must conflict.
#[tokio::test]
async fn mvcc1_serializable_direct_insert_conflicts_after_later_reader_sees_it() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("t"));
    let tbl = repo.get_table("t").await.unwrap();
    let table_token = table_token_for("t");

    // T records the same full-table predicate as the original TableScan test.
    let (mut tx_a, _ga) = repo.begin_tx(IsolationLevel::Serializable).await.unwrap();
    tx_a.record_predicate_shared(PredicateDep::TableScan { table_token });

    // Park the direct insert before postings, SSI publication, and visibility.
    let hook = std::sync::Arc::new(shamir_engine_table::DirectWritePostingsPauseHook::default());
    tbl.set_direct_write_postings_pause_hook(Some(std::sync::Arc::clone(&hook)));
    let writer_table = tbl.clone();
    let writer = tokio::spawn(async move {
        writer_table
            .insert(&InnerValue::Str("phantom".into()))
            .await
    });
    hook.wait_until_parked().await;

    // T stages a write while V is paused, then the direct insert completes.
    let own_id = tbl
        .insert_tx(&InnerValue::Str("own_write".into()), Some(&mut tx_a))
        .await
        .unwrap();
    hook.release();
    let direct_id = writer.await.unwrap().unwrap();
    tbl.set_direct_write_postings_pause_hook(None);

    let gate = repo.tx_gate().await.unwrap();
    assert!(
        gate.commit_log_len() >= 1,
        "direct insert must appear in commit_write_log"
    );

    // T2's real point reads see the committed direct row, but not T's overlay.
    let (tx2, _g2) = repo.begin_tx(IsolationLevel::Serializable).await.unwrap();
    assert_eq!(
        tbl.read_one_tx(direct_id, Some(&tx2)).await.unwrap(),
        InnerValue::Str("phantom".into())
    );
    assert!(matches!(
        tbl.read_one_tx(own_id, Some(&tx2)).await,
        Err(shamir_storage::error::DbError::NotFound(_))
    ));

    match repo.commit_tx(tx_a).await {
        Err(CommitError::PhantomConflict { dep }) => {
            assert!(dep.contains("TableScan"), "expected TableScan conflict: {dep}");
        }
        other => panic!(
            "expected PhantomConflict(TableScan), got {:?}",
            other
                .map(|outcome| format!("Ok({:?})", outcome.commit_version))
                .unwrap_or_else(|error| format!("Err({error})"))
        ),
    }
}

/// Closure-free row builder so the spawned writer can own its rows.
fn row_owned(age: i64, idx_id: u64) -> InnerValue {
    InnerValue::Map({
        let mut m = new_map();
        m.insert(
            shamir_types::core::interner::InternerKey::new(idx_id),
            InnerValue::Int(age),
        );
        m
    })
}
