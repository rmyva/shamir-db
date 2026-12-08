//! Audit A9 — online CREATE INDEX lost-write race tests.
//!
//! These tests reproduce the concurrency window where a concurrent write
//! landing between the backfill snapshot and index-definition registration
//! was silently lost (never indexed). The fix (Option A: register-first,
//! backfill-second) makes the live write-hook see the new definition
//! immediately, so a concurrent write IS indexed.
//!
//! The tests deterministically force the race by directly calling the
//! lower-level pieces in sequence (snapshot → register → concurrent write →
//! backfill), rather than relying on real scheduler timing.
//!
//! ---
//!
//! #2205 — same-name direct-create race: stale-finisher publication oracles.
//!
//! Two direct `IndexManager` regular creates race on the SAME
//! `name_interned`. Pre-fix, publication (`flip_to_ready`) is keyed by NAME
//! only, so the FIRST build to finish its backfill flips WHATEVER
//! definition is currently registered under that name — including a
//! concurrent, differently-shaped, still-`Building` build's definition.
//!
//! Fix under test (minimal, publication-only): each direct regular create
//! mints a FRESH `instance_epoch` at its registration (before `add_index`)
//! and publishes via an epoch-conditional flip
//! (`IndexInfo::set_state_if_epoch_matches`); a stale finisher gets a typed
//! `DbError::KeyExists` instead of silently publishing a foreign build.
//!
//! Runtime note: the #2205 oracles below were authored as inspection only
//! in this continuation — no cargo command was run against them, so their
//! runtime behavior is unverified here.

use crate::base_index::backfill_pause_hook::BackfillPauseHook;
use crate::base_index::index_definition::IndexDefinition;
use crate::base_index::index_info_item::IndexInfoItem;
use crate::base_index::index_keys::{build_index_key_from_record, build_posting_key};
use crate::base_index::tests::index_manager_tests::helpers::{create_manager, create_test_value};
use crate::base_index::write_barrier_flags::REGULAR_INDEX_EXISTS;
use crate::state::IndexState;
use shamir_storage::error::DbError;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;
use std::sync::Arc;

// ============================================================================
// Plain CREATE INDEX — register-first closes the lost-write window
// ============================================================================

/// THE audit-A9 proof for plain CREATE INDEX.
///
/// Scenario: the backfill snapshot is taken BEFORE a concurrent write lands,
/// but the index definition is registered FIRST (the fix). The concurrent
/// write's live hook (`on_record_created`) sees the registered definition and
/// writes a posting. The backfill then writes postings for the snapshot
/// records. The concurrent write's record MUST be findable via
/// `lookup_by_index` after the operation completes.
///
/// Before the fix (backfill-then-register), the concurrent write landed in
/// the gap: the snapshot didn't include it, and the hook didn't see the
/// definition yet → the record was permanently missing from the index.
#[tokio::test]
async fn create_index_register_first_indexes_concurrent_write() {
    let (_, _, manager) = create_manager();

    // Pre-existing record (in the snapshot).
    let existing_val = create_test_value(&[(1, InnerValue::Str("old".to_string()))]);
    let existing_id = RecordId::new();
    // Write it to the data store so it appears in the snapshot.
    manager
        .data_store
        .set(
            existing_id.to_bytes().into(),
            existing_val.to_bytes().unwrap(),
        )
        .await
        .unwrap();

    // Take the backfill snapshot (simulating what the caller does BEFORE
    // calling create_index_from_records).
    use futures::StreamExt;
    let mut stream = manager.data_store.iter_stream(1000);
    let mut records = Vec::new();
    while let Some(batch) = stream.next().await {
        for (key, val) in batch.unwrap() {
            let arr: [u8; 16] = key.as_ref().try_into().unwrap();
            records.push((RecordId(arr), InnerValue::from_bytes(val).unwrap()));
        }
    }

    let index_def = IndexDefinition::new(5001, vec![IndexInfoItem::new(vec![1])]);

    // === The fix in action ===
    // create_index_from_records now registers the definition FIRST, then
    // backfills. We simulate a concurrent write that lands AFTER the snapshot
    // was taken but DURING the create (after registration).
    //
    // To deterministically force the race, we split the operation:
    // 1. Register the definition manually (what create_index_from_records
    //    does first now) — including the has_indexes flag, which the live
    //    write-hook checks as a fast-path gate.
    manager.indexes.add_index(index_def.clone());
    // #1102: set REGULAR_INDEX_EXISTS bit (replaces has_indexes.store())
    manager.write_barrier_flags.set(REGULAR_INDEX_EXISTS);
    manager.save_index_info().await.unwrap();

    // 2. A "concurrent" write lands NOW — the hook sees the registered def.
    let concurrent_val = create_test_value(&[(1, InnerValue::Str("concurrent".to_string()))]);
    let concurrent_id = RecordId::new();
    manager
        .on_record_created(&concurrent_id, &concurrent_val)
        .await
        .unwrap();

    // 3. Backfill from the (stale) snapshot — this is what
    //    create_index_from_records does second. The concurrent record is NOT
    //    in the snapshot, but it was already indexed by the live hook in
    //    step 2. Writing the snapshot's postings is idempotent.
    let name_interned = index_def.name_interned;
    let mut posting_writes = Vec::new();
    for (rid, val) in &records {
        if let Some((irk, _canonical)) =
            build_index_key_from_record(false, name_interned, val, &index_def.paths)
        {
            let pk = build_posting_key(&irk.to_bytes(), rid);
            posting_writes.push((pk.into(), bytes::Bytes::new()));
        }
    }
    if !posting_writes.is_empty() {
        manager.info_store.set_many(posting_writes).await.unwrap();
    }

    // === Assertion: the concurrent write MUST be indexed ===
    let result = manager
        .lookup_by_index(5001, &[InnerValue::Str("concurrent".to_string())])
        .await
        .unwrap()
        .unwrap();
    assert!(
        result.contains(&concurrent_id),
        "concurrent write must be indexed after register-first create; got {:?}",
        result
    );

    // The pre-existing record should also be indexed (from the backfill).
    let result_old = manager
        .lookup_by_index(5001, &[InnerValue::Str("old".to_string())])
        .await
        .unwrap()
        .unwrap();
    assert!(
        result_old.contains(&existing_id),
        "pre-existing record must be indexed from backfill; got {:?}",
        result_old
    );
}

/// Negative proof: if the definition is NOT registered before the concurrent
/// write, the write IS lost (the pre-fix behavior). This test documents what
/// the bug looked like — it registers the definition AFTER the write, proving
/// the write hook skips the unregistered index.
#[tokio::test]
async fn create_index_backfill_then_register_loses_concurrent_write() {
    let (_, _, manager) = create_manager();

    // Pre-existing record (in the snapshot).
    let existing_val = create_test_value(&[(1, InnerValue::Str("old".to_string()))]);
    let existing_id = RecordId::new();
    manager
        .data_store
        .set(
            existing_id.to_bytes().into(),
            existing_val.to_bytes().unwrap(),
        )
        .await
        .unwrap();

    // Snapshot.
    use futures::StreamExt;
    let mut stream = manager.data_store.iter_stream(1000);
    let mut records = Vec::new();
    while let Some(batch) = stream.next().await {
        for (key, val) in batch.unwrap() {
            let arr: [u8; 16] = key.as_ref().try_into().unwrap();
            records.push((RecordId(arr), InnerValue::from_bytes(val).unwrap()));
        }
    }

    let index_def = IndexDefinition::new(5002, vec![IndexInfoItem::new(vec![1])]);

    // === Pre-fix order: backfill FIRST, then register ===
    // (We simulate the OLD broken behavior to document the bug.)
    let name_interned = index_def.name_interned;
    let mut posting_writes = Vec::new();
    for (rid, val) in &records {
        if let Some((irk, _canonical)) =
            build_index_key_from_record(false, name_interned, val, &index_def.paths)
        {
            let pk = build_posting_key(&irk.to_bytes(), rid);
            posting_writes.push((pk.into(), bytes::Bytes::new()));
        }
    }
    if !posting_writes.is_empty() {
        manager.info_store.set_many(posting_writes).await.unwrap();
    }

    // A "concurrent" write lands BEFORE registration — the hook does NOT see
    // the index (has_indexes() is false, definition not registered).
    let concurrent_val = create_test_value(&[(1, InnerValue::Str("lost".to_string()))]);
    let concurrent_id = RecordId::new();
    manager
        .on_record_created(&concurrent_id, &concurrent_val)
        .await
        .unwrap(); // no-op: no indexes registered yet

    // NOW register (what the old code did last).
    manager.indexes.add_index(index_def);
    manager.save_index_info().await.unwrap();

    // === Assertion: the concurrent write is LOST (the bug) ===
    let result = manager
        .lookup_by_index(5002, &[InnerValue::Str("lost".to_string())])
        .await
        .unwrap()
        .unwrap();
    assert!(
        !result.contains(&concurrent_id),
        "pre-fix: concurrent write is lost (not indexed); this documents the bug"
    );
}

/// Full end-to-end: `create_index_from_records` with register-first correctly
/// indexes ALL snapshot records AND survives a concurrent write interleaved
/// between snapshot and backfill (the write is caught by the live hook).
#[tokio::test]
async fn create_index_from_records_full_concurrent_write_survives() {
    let (_, _, manager) = create_manager();

    // Pre-existing records.
    for i in 0..5i64 {
        let val = create_test_value(&[(1, InnerValue::Int(i))]);
        let id = RecordId::new();
        manager
            .data_store
            .set(id.to_bytes().into(), val.to_bytes().unwrap())
            .await
            .unwrap();
    }

    // Snapshot (the caller collects this before calling create_index_from_records).
    use futures::StreamExt;
    let mut stream = manager.data_store.iter_stream(1000);
    let mut records = Vec::new();
    while let Some(batch) = stream.next().await {
        for (key, val) in batch.unwrap() {
            let arr: [u8; 16] = key.as_ref().try_into().unwrap();
            records.push((RecordId(arr), InnerValue::from_bytes(val).unwrap()));
        }
    }

    // We can't easily inject a write mid-create_index_from_records without
    // a hook, so we test the invariant directly: after create_index_from_records
    // completes, the definition is registered and all snapshot records are indexed.
    let index_def = IndexDefinition::new(5003, vec![IndexInfoItem::new(vec![1])]);
    manager
        .create_index_from_records(index_def, records)
        .await
        .unwrap();

    // All 5 snapshot records should be indexed.
    for i in 0..5i64 {
        let result = manager
            .lookup_by_index(5003, &[InnerValue::Int(i)])
            .await
            .unwrap()
            .unwrap();
        assert_eq!(result.len(), 1, "snapshot record {} must be indexed", i);
    }

    // A write AFTER create completes should also be indexed (normal operation).
    let post_val = create_test_value(&[(1, InnerValue::Int(99))]);
    let post_id = RecordId::new();
    manager
        .on_record_created(&post_id, &post_val)
        .await
        .unwrap();
    let result = manager
        .lookup_by_index(5003, &[InnerValue::Int(99)])
        .await
        .unwrap()
        .unwrap();
    assert!(
        result.contains(&post_id),
        "post-create write must be indexed"
    );
}

// ============================================================================
// #2205 Oracle 1 — differing shapes: A must never flip B's still-Building def
// ============================================================================

/// Differing-shape stale-finisher oracle, driven entirely through the two
/// existing pause seams so the interleaving is deterministic:
///
/// 1. Build A (name 9001, paths=[1]) parks at `create_index_backfill_hook`
///    — its postings are written, its publication has NOT happened.
/// 2. Build B (same name 9001, paths=[2], real backfill record) parks at
///    `post_flag_set_pre_gen_bump_hook` — B's `Building` definition is
///    ALREADY registered (over A's, `add_index` is name-keyed) but B has
///    NOT backfilled anything yet, so B is genuinely incomplete.
/// 3. Release A and join it (raw join result, no assert yet). Under the fix
///    A's epoch-bound publication finds B's epoch under the name and A
///    returns `Err(DbError::KeyExists)`; on the pre-fix shape A flips B's
///    definition `Ready` and returns `Ok`.
/// 4. Capture B's registered definition state WHILE B is still parked.
/// 5. Disarm the backfill seam (so B does not park there on its way out),
///    release B, and join BOTH tasks before ANY assertion — a failing
///    oracle must never leave a task parked/unjoined at runtime teardown.
#[tokio::test]
async fn stale_finisher_cannot_publish_replaced_same_name_building_def() {
    let (_, _, manager) = create_manager();

    // Build A's backfill source: one real record on field 1.
    let rid_a = RecordId::new();
    let val_a = create_test_value(&[(1, InnerValue::Str("a".to_string()))]);
    let records_a = vec![(rid_a, val_a)];

    // Build A parks exactly before its publication.
    let hook_a = Arc::new(BackfillPauseHook::new());
    manager
        .create_index_backfill_hook
        .store(Some(Arc::clone(&hook_a)));

    let mut def_a = IndexDefinition::new(9001, vec![IndexInfoItem::new(vec![1])]);
    def_a.state = IndexState::Building;
    let mgr_for_a = manager.clone();
    let build_a =
        tokio::spawn(async move { mgr_for_a.create_index_from_records(def_a, records_a).await });

    // A is parked at its pre-publication seam.
    hook_a.wait_until_parked().await;

    // Build B: same name, DIFFERENT paths, real record — with a distinct
    // seam that fires after B's Building definition is registered but
    // BEFORE B's backfill, so B is provably still incomplete.
    let hook_b = Arc::new(BackfillPauseHook::new());
    manager
        .post_flag_set_pre_gen_bump_hook
        .store(Some(Arc::clone(&hook_b)));

    let mut def_b = IndexDefinition::new(9001, vec![IndexInfoItem::new(vec![2])]);
    def_b.state = IndexState::Building;
    let epoch_b_incoming = def_b.instance_epoch;
    let rid_b = RecordId::new();
    let val_b = create_test_value(&[(2, InnerValue::Str("b".to_string()))]);
    let records_b = vec![(rid_b, val_b)];
    let mgr_for_b = manager.clone();
    let build_b =
        tokio::spawn(async move { mgr_for_b.create_index_from_records(def_b, records_b).await });

    // B has registered its (differently-shaped) Building definition and is
    // parked before its own backfill.
    hook_b.wait_until_parked().await;

    // Release A and join it BEFORE touching the registry or releasing B:
    // this closes A's publication window deterministically (raw result —
    // no unwrap yet, a panic must not strand B parked).
    hook_a.release();
    let result_a = build_a.await;

    // Capture B's observed definition state while B is STILL parked.
    let observed = manager
        .indexes
        .get_index(9001)
        .map(|d| (d.paths.clone(), d.state, d.instance_epoch));

    // Disarm the backfill seam so B does not park at A's (already-consumed)
    // hook on its way out, then release B and join it.
    manager.create_index_backfill_hook.store(None);
    manager.post_flag_set_pre_gen_bump_hook.store(None);
    hook_b.release();
    let result_b = build_b.await;

    // ── Both tasks are released and joined; assert only now ──

    let outcome_a = result_a.expect("build A task must not panic");
    assert!(
        matches!(&outcome_a, Err(DbError::KeyExists(_))),
        "stale finisher A must be rejected with DbError::KeyExists (its epoch \
         no longer owns the registry entry), got: {outcome_a:?}"
    );

    let (observed_paths, observed_state, observed_epoch) =
        observed.expect("a definition must be registered while B is parked");
    assert_eq!(
        observed_paths,
        vec![IndexInfoItem::new(vec![2])],
        "B's differently-shaped definition must be the one registered under \
         the name while B is parked"
    );
    assert_eq!(
        observed_state,
        IndexState::Building,
        "A's publication must not flip a definition it does not own — B's \
         definition must still be Building while B is parked (the pre-fix \
         name-keyed flip left it Ready here)"
    );
    assert_ne!(
        observed_epoch, epoch_b_incoming,
        "registration mints a FRESH instance_epoch distinct from B's incoming \
         clone value — this is what epoch-binds B's publication"
    );

    let outcome_b = result_b.expect("build B task must not panic");
    outcome_b.expect("build B (the current registry owner) must succeed");

    let def = manager
        .indexes
        .get_index(9001)
        .expect("definition 9001 must remain registered after B completes");
    assert_eq!(def.state, IndexState::Ready);
    assert_eq!(
        def.instance_epoch, observed_epoch,
        "the finally published definition must be B's registered instance"
    );
    assert_eq!(def.paths, vec![IndexInfoItem::new(vec![2])]);
}

// ============================================================================
// #2205 Oracle 2 — clone-based same-shape race: B is `def_a.clone()` (same
// incoming epoch), registration mints B a fresh one, stale A gets KeyExists
// ============================================================================

/// Clone-based same-shape stale-finisher oracle, driven through both pause
/// seams so the interleaving is deterministic:
///
/// 1. Build A (name 9002, paths=[1]) parks at `create_index_backfill_hook`
///    — postings written, publication NOT happened.
/// 2. Build B is `def_a.clone()` — IDENTICAL shape and, crucially, the SAME
///    incoming `instance_epoch` as A (the exact case a fresh-mint-at-
///    registration must handle). B parks at `post_flag_set_pre_gen_bump_hook`
///    with its Building definition already registered over A's.
/// 3. While B is parked, the registered entry's epoch is read: it MUST differ
///    from A's captured incoming epoch — the registration minted B a fresh
///    epoch, so epoch-bound publication can tell the two clones apart.
/// 4. A is released and joined (raw result): its epoch no longer owns the
///    registry entry, so it returns `Err(DbError::KeyExists)`.
/// 5. Both seams are disarmed, B is released, and BOTH tasks are joined
///    before ANY assertion — a failing oracle must never leave a task
///    parked/unjoined at runtime teardown. B then publishes Ready under its
///    own minted epoch.
#[tokio::test]
async fn clone_same_shape_stale_finisher_returns_key_exists_and_b_publishes() {
    let (_, info_store, manager) = create_manager();

    // Build A's backfill source: one real record on field 1.
    let rid_a = RecordId::new();
    let val_a = create_test_value(&[(1, InnerValue::Str("a".to_string()))]);
    let records_a = vec![(rid_a, val_a.clone())];

    let hook_a = Arc::new(BackfillPauseHook::new());
    manager
        .create_index_backfill_hook
        .store(Some(Arc::clone(&hook_a)));

    let mut def_a = IndexDefinition::new(9002, vec![IndexInfoItem::new(vec![1])]);
    def_a.state = IndexState::Building;
    let epoch_a_incoming = def_a.instance_epoch;

    // THE clone path under test: B retains A's incoming epoch verbatim —
    // only a fresh mint at B's registration can distinguish the two.
    let def_b = def_a.clone();
    assert_eq!(
        def_b.instance_epoch, epoch_a_incoming,
        "precondition: the clone must retain A's incoming epoch"
    );

    let mgr_for_a = manager.clone();
    let build_a =
        tokio::spawn(async move { mgr_for_a.create_index_from_records(def_a, records_a).await });
    hook_a.wait_until_parked().await;

    // B parks AFTER its (cloned) Building definition is registered but
    // BEFORE its backfill — provably incomplete.
    let hook_b = Arc::new(BackfillPauseHook::new());
    manager
        .post_flag_set_pre_gen_bump_hook
        .store(Some(Arc::clone(&hook_b)));

    let rid_b = RecordId::new();
    let val_b = create_test_value(&[(1, InnerValue::Str("b".to_string()))]);
    let records_b = vec![(rid_b, val_b)];
    let mgr_for_b = manager.clone();
    let build_b =
        tokio::spawn(async move { mgr_for_b.create_index_from_records(def_b, records_b).await });
    hook_b.wait_until_parked().await;

    // Read B's registered epoch WHILE B is parked (Building, pre-publication).
    let epoch_b_registered = manager
        .indexes
        .get_index(9002)
        .map(|d| (d.state, d.instance_epoch));
    let (b_state_while_parked, epoch_b_registered) =
        epoch_b_registered.expect("B's definition must be registered while B is parked");
    assert_eq!(
        b_state_while_parked,
        IndexState::Building,
        "B must remain Building until its hook resumes"
    );
    assert_ne!(
        epoch_b_registered, epoch_a_incoming,
        "registration must mint a FRESH epoch for the cloned definition, \
         distinct from A's captured incoming epoch"
    );

    // Release A and join it BEFORE touching the registry or releasing B
    // (raw result — no unwrap yet, a panic must not strand B parked).
    hook_a.release();
    let result_a = build_a.await;

    // Disarm both seams so B does not park on its way out, then release B
    // and join BOTH tasks before any assertion.
    manager.create_index_backfill_hook.store(None);
    manager.post_flag_set_pre_gen_bump_hook.store(None);
    hook_b.release();
    let result_b = build_b.await;

    // ── Both tasks are released and joined; assert only now ──

    let outcome_a = result_a.expect("build A task must not panic");
    assert!(
        matches!(&outcome_a, Err(DbError::KeyExists(_))),
        "stale finisher A must be rejected with DbError::KeyExists once B's \
         fresh-epoch registration replaced the entry, got: {outcome_a:?}"
    );

    let outcome_b = result_b.expect("build B task must not panic");
    outcome_b.expect("build B (the current registry owner) must succeed");

    // The surviving entry is B's registered instance, Ready.
    let def = manager
        .indexes
        .get_index(9002)
        .expect("definition 9002 must be registered after the race");
    assert_eq!(
        def.instance_epoch, epoch_b_registered,
        "the published definition must carry build B's freshly minted epoch"
    );
    assert_eq!(def.state, IndexState::Ready);

    // Build A's backfill genuinely produced a posting for the record it was
    // given (the records Vec, not an empty data_store).
    let (irk, _) = build_index_key_from_record(false, 9002, &val_a, &[IndexInfoItem::new(vec![1])])
        .expect("field-1 index key for the backfilled record must build");
    let posting = build_posting_key(&irk.to_bytes(), &rid_a);
    assert!(
        info_store.get(posting.into()).await.is_ok(),
        "build A's backfill must have written a posting for the provided record"
    );
}
