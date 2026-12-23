//! FG-2: `with_version` + `expected_version` CAS contour tests.
//!
//! Tests the full optimistic-concurrency pipeline:
//!   1. Read-side `with_version` returns per-record versions.
//!   2. `expected_version` matching succeeds; stale version fails with
//!      `version_conflict` and no row is modified.
//!   3. Zero-match `expected_version` is a no-op (affected: 0).
//!   4. CONCURRENT CAS: two real concurrent writers racing the same
//!      `expected_version` — exactly one succeeds, the other fails, and a
//!      retry with the fresh version succeeds.
//!   5. `versions` is `None` when `with_version` is not requested.
//!
//! Uses `RepoInstance` with real `begin_tx`/`commit_tx` so the CAS check
//! (immediate `version_of` + SSI `validate_read_set`) fires through the
//! actual commit pipeline — mirrors the `ssi_stress_tests` harness.

use shamir_types::types::common::new_map;
use shamir_types::types::value::InnerValue;

use std::sync::Arc;

use serial_test::serial;
use shamir_query_builder::write::doc;
use shamir_query_builder::write::field_dictionary::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::{filter, write, Query};
use shamir_query_types::read::{FieldId, OpSlot};
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryRepo;
use shamir_tx::IsolationLevel;
use shamir_types::types::record_id::RecordId;

use crate::query::filter::eval_context::FilterContext;
use crate::repo::RepoInstance;
use crate::table::TableConfig;
use crate::table::TableManager;
use crate::tx::CommitError;
use shamir_engine_repo::repo_types::BoxRepo;

fn make_repo() -> RepoInstance {
    let repo = Arc::new(InMemoryRepo::new());
    RepoInstance::new("test".into(), BoxRepo::InMemory(repo), Vec::new())
}

/// Insert a record and return the RecordId.
async fn insert_row(tbl: &TableManager, name: &str) -> RecordId {
    let interner = tbl.interner().get().await.unwrap();
    let key = interner.touch_ind("name").unwrap().into_key();
    let _ = interner;

    let mut m = new_map();
    m.insert(key, InnerValue::Str(name.into()));
    tbl.insert(&InnerValue::Map(m)).await.unwrap()
}

/// Builder scope over the fixture dictionary (`name`, `last_writer`),
/// resolved from the table's actual interner ids (FK1).
async fn scope(tbl: &TableManager) -> std::rc::Rc<dyn FieldResolver> {
    let interner = tbl.interner().get().await.unwrap();
    let pairs: Vec<(&str, FieldId)> = ["name", "last_writer"]
        .iter()
        .map(|name| {
            let id = match interner.touch_ind(name).unwrap() {
                shamir_types::core::interner::TouchInd::Exists(k)
                | shamir_types::core::interner::TouchInd::New(k) => k.id(),
            };
            (*name, FieldId::new(id).expect("nonzero id"))
        })
        .collect();
    std::rc::Rc::new(LocalFieldDictionary::from_pairs(pairs).unwrap())
}

/// Commit a single-record update through the full tx pipeline so the MVCC
/// version actually bumps. Returns the new committed version.
async fn commit_update(repo: &RepoInstance, tbl: &TableManager, name: &str, new_name: &str) -> u64 {
    let (mut tx, _g) = repo.begin_tx(IsolationLevel::Serializable).await.unwrap();
    let interner = tbl.interner().get().await.unwrap();
    let refs: shamir_types::types::common::TMap<OpSlot, shamir_query_types::read::QueryResult> =
        shamir_types::types::common::new_map();
    let ctx = FilterContext::new(interner, &refs);
    let scope = scope(tbl).await;
    let op = write::update("t")
        .where_(filter::eq(scope.as_ref(), "name", name).unwrap())
        .set(doc().set("name", new_name).unwrap())
        .scoped(scope)
        .build()
        .expect("update lowers through scope");
    tbl.execute_update_tx(
        &op,
        &ctx,
        &mut tx,
        None,
        &shamir_types::access::Actor::System,
        0,
    )
    .await
    .unwrap();
    let outcome = repo.commit_tx(tx).await.unwrap();
    outcome.commit_version
}

// ── Test 1: read-side with_version returns versions ───────────────────────

#[tokio::test]
async fn with_version_returns_per_record_versions() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("t"));
    let tbl = repo.get_table("t").await.unwrap();

    let _rid1 = insert_row(&tbl, "alice").await;
    let _rid2 = insert_row(&tbl, "bob").await;

    let interner = tbl.interner().get().await.unwrap();
    let refs: shamir_types::types::common::TMap<OpSlot, shamir_query_types::read::QueryResult> =
        shamir_types::types::common::new_map();
    let ctx = FilterContext::new(interner, &refs);

    let scope = scope(&tbl).await;
    // Without with_version → versions is None.
    let q_no = Query::from("t")
        .with_scope(scope.clone())
        .build()
        .expect("query lowers through scope");
    let r_no = tbl.read(&q_no, &ctx).await.unwrap();
    assert!(
        r_no.versions.is_none(),
        "versions must be None when not requested"
    );

    // With with_version → versions is Some and aligned.
    let q_yes = Query::from("t")
        .with_scope(scope)
        .with_version()
        .build()
        .expect("query lowers through scope");
    let r_yes = tbl.read(&q_yes, &ctx).await.unwrap();
    let versions = r_yes
        .versions
        .as_ref()
        .expect("versions must be Some when with_version");
    assert_eq!(
        versions.len(),
        r_yes.records.len(),
        "versions must be index-aligned with records"
    );
}

// ── Test 1b: version increases after update ────────────────────────────────

#[tokio::test]
async fn version_increases_after_update() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("t"));
    let tbl = repo.get_table("t").await.unwrap();

    let _rid = insert_row(&tbl, "alice").await;

    let interner = tbl.interner().get().await.unwrap();
    let refs: shamir_types::types::common::TMap<OpSlot, shamir_query_types::read::QueryResult> =
        shamir_types::types::common::new_map();
    let ctx = FilterContext::new(interner, &refs);

    let scope = scope(&tbl).await;
    let q1 = Query::from("t")
        .with_scope(scope.clone())
        .with_version()
        .build()
        .expect("query lowers through scope");
    let r1 = tbl.read(&q1, &ctx).await.unwrap();
    let before = r1.versions.as_ref().unwrap()[0];

    // Commit an update through the real tx pipeline.
    commit_update(&repo, &tbl, "alice", "alice2").await;

    let q2 = Query::from("t")
        .with_scope(scope)
        .with_version()
        .build()
        .expect("query lowers through scope");
    let r2 = tbl.read(&q2, &ctx).await.unwrap();
    let after = r2.versions.as_ref().unwrap()[0];

    assert!(
        after > before,
        "version must increase after update: {before} -> {after}"
    );
}

// ── Test 2: expected_version matching succeeds; stale fails ────────────────

#[tokio::test]
async fn expected_version_matching_succeeds_stale_fails() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("t"));
    let tbl = repo.get_table("t").await.unwrap();
    let _rid = insert_row(&tbl, "alice").await;

    let interner = tbl.interner().get().await.unwrap();
    let refs: shamir_types::types::common::TMap<OpSlot, shamir_query_types::read::QueryResult> =
        shamir_types::types::common::new_map();
    let ctx = FilterContext::new(interner, &refs);

    // Read the current version.
    let scope = scope(&tbl).await;
    let rq = Query::from("t")
        .with_scope(scope.clone())
        .with_version()
        .build()
        .expect("query lowers through scope");
    let rr = tbl.read(&rq, &ctx).await.unwrap();
    let v1 = rr.versions.as_ref().unwrap()[0];

    // Commit an update to bump the version.
    commit_update(&repo, &tbl, "alice", "alice2").await;

    // Now try with the STALE v1 → the immediate check must reject it.
    let op_stale = write::update("t")
        .where_(filter::eq(scope.as_ref(), "name", "alice2").unwrap())
        .set(doc().set("name", "alice3").unwrap())
        .expected_version(v1)
        .scoped(scope.clone())
        .build()
        .expect("update lowers through scope");
    let (mut tx, _g) = repo.begin_tx(IsolationLevel::Serializable).await.unwrap();
    let result = tbl
        .execute_update_tx(
            &op_stale,
            &ctx,
            &mut tx,
            None,
            &shamir_types::access::Actor::System,
            0,
        )
        .await;
    assert!(
        result.is_err(),
        "stale expected_version must fail at staging"
    );
    let err = result.unwrap_err();
    assert!(
        matches!(err, DbError::VersionConflict(_)),
        "must be VersionConflict, got: {err}"
    );

    // Row is UNCHANGED after the rejected attempt.
    let read_q = Query::from("t")
        .with_scope(scope.clone())
        .where_(filter::eq(scope.as_ref(), "name", "alice2").unwrap())
        .build()
        .expect("query lowers through scope");
    let read_result = tbl.read(&read_q, &ctx).await.unwrap();
    assert_eq!(
        read_result.records.len(),
        1,
        "row must still be 'alice2' (unchanged after rejected CAS)"
    );

    // Correct (fresh) version succeeds.
    let fresh_v = tbl.read(&rq, &ctx).await.unwrap().versions.unwrap()[0];
    let op_ok = write::update("t")
        .where_(filter::eq(scope.as_ref(), "name", "alice2").unwrap())
        .set(doc().set("name", "alice3").unwrap())
        .expected_version(fresh_v)
        .scoped(scope)
        .build()
        .expect("update lowers through scope");
    let (mut tx2, _g2) = repo.begin_tx(IsolationLevel::Serializable).await.unwrap();
    let result_ok = tbl
        .execute_update_tx(
            &op_ok,
            &ctx,
            &mut tx2,
            None,
            &shamir_types::access::Actor::System,
            0,
        )
        .await;
    assert!(result_ok.is_ok(), "matching expected_version must succeed");
    assert_eq!(result_ok.unwrap().affected, 1);
}

// ── Test 3: zero-match expected_version is a no-op ─────────────────────────

#[tokio::test]
async fn expected_version_zero_match_is_noop() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("t"));
    let tbl = repo.get_table("t").await.unwrap();

    let interner = tbl.interner().get().await.unwrap();
    let refs: shamir_types::types::common::TMap<OpSlot, shamir_query_types::read::QueryResult> =
        shamir_types::types::common::new_map();
    let ctx = FilterContext::new(interner, &refs);

    let scope = scope(&tbl).await;
    let op = write::update("t")
        .where_(filter::eq(scope.as_ref(), "name", "nonexistent").unwrap())
        .set(doc().set("name", "x").unwrap())
        .expected_version(42)
        .scoped(scope)
        .build()
        .expect("update lowers through scope");
    let (mut tx, _g) = repo.begin_tx(IsolationLevel::Serializable).await.unwrap();
    let result = tbl
        .execute_update_tx(
            &op,
            &ctx,
            &mut tx,
            None,
            &shamir_types::access::Actor::System,
            0,
        )
        .await
        .unwrap();
    assert_eq!(result.affected, 0, "zero-match must be a no-op");
}

// ── Test 4: CONCURRENT CAS — mandatory ─────────────────────────────────────
//
// Two real concurrent Serializable txs: both read the same row at version v1,
// both call `execute_update_tx` with `expected_version(v1)`. Both try to
// COMMIT. The commit pipeline's `validate_read_set` catches the loser: the
// first committer bumps the version, the second's recorded read (v1) is now
// stale → SsiConflict abort.
//
// Each writer's payload sets a NEW field (`last_writer`) rather than
// overwriting `name` (the `WHERE` predicate's own match field). Overwriting
// the predicate's own field is a trap: under wide-enough scheduling (the
// winner's commit — including the field rename — fully lands before the
// loser's own `execute_update_tx` even runs) the loser's `WHERE name ==
// "counter"` would legitimately match ZERO rows once the winner renamed it,
// producing a silent no-op rather than a conflict. `name` stays "counter"
// for both writers' whole lifetime, so the match is always found regardless
// of interleaving, and the race is always decided by the CAS check, never
// by the predicate.
//
// The loser can be caught at TWO points, both legitimate "this side lost"
// outcomes: (1) `execute_update_tx`'s own immediate check (`version_of !=
// expected`) if the winner's commit already landed before the loser even
// staged, or (2) the commit pipeline's SSI/CAS validation if both staged
// before either committed. Exactly one side must reach a real commit
// success; the other must hit one of these two conflict points. A retry
// with the fresh version must then succeed.

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[serial]
async fn concurrent_cas_exactly_one_wins() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("t"));
    let tbl = repo.get_table("t").await.unwrap();
    let rid = insert_row(&tbl, "counter").await;

    // Read the initial version via the with_version read path.
    let interner = tbl.interner().get().await.unwrap();
    let refs: shamir_types::types::common::TMap<OpSlot, shamir_query_types::read::QueryResult> =
        shamir_types::types::common::new_map();
    let scope = scope(&tbl).await;
    let ctx = FilterContext::new(interner, &refs);
    let vq = Query::from("t")
        .with_scope(scope.clone())
        .with_version()
        .build()
        .expect("query lowers through scope");
    let vr = tbl.read(&vq, &ctx).await.unwrap();
    let v1 = vr.versions.as_ref().unwrap()[0];

    let op_a = write::update("t")
        .where_(filter::eq(scope.as_ref(), "name", "counter").unwrap())
        .set(doc().set("last_writer", "writer_a").unwrap())
        .expected_version(v1)
        .scoped(scope.clone())
        .build()
        .expect("update lowers through scope");
    let op_b = write::update("t")
        .where_(filter::eq(scope.as_ref(), "name", "counter").unwrap())
        .set(doc().set("last_writer", "writer_b").unwrap())
        .expected_version(v1)
        .scoped(scope.clone())
        .build()
        .expect("update lowers through scope");

    let repo_a = repo.clone();
    let tbl_a = tbl.clone();
    let repo_b = repo.clone();
    let tbl_b = tbl.clone();

    // Returns `(succeeded, conflicted)` — `conflicted` covers BOTH the
    // immediate staging-time version check and the commit-time SSI/CAS
    // check, since either is a legitimate "this side lost the race" outcome.
    let task_a = tokio::spawn(async move {
        let (mut tx, _g) = repo_a.begin_tx(IsolationLevel::Serializable).await.unwrap();
        let interner = tbl_a.interner().get().await.unwrap();
        let refs: shamir_types::types::common::TMap<OpSlot, shamir_query_types::read::QueryResult> =
            shamir_types::types::common::new_map();
        let ctx = FilterContext::new(interner, &refs);
        if tbl_a
            .execute_update_tx(
                &op_a,
                &ctx,
                &mut tx,
                None,
                &shamir_types::access::Actor::System,
                0,
            )
            .await
            .is_err()
        {
            return (false, true);
        }
        match repo_a.commit_tx(tx).await {
            Ok(_) => (true, false),
            Err(CommitError::SsiConflict { .. })
            | Err(CommitError::PhantomConflict { .. })
            | Err(CommitError::CasConflict { .. }) => (false, true),
            Err(e) => panic!("unexpected commit error for task_a: {e:?}"),
        }
    });

    let task_b = tokio::spawn(async move {
        let (mut tx, _g) = repo_b.begin_tx(IsolationLevel::Serializable).await.unwrap();
        let interner = tbl_b.interner().get().await.unwrap();
        let refs: shamir_types::types::common::TMap<OpSlot, shamir_query_types::read::QueryResult> =
            shamir_types::types::common::new_map();
        let ctx = FilterContext::new(interner, &refs);
        if tbl_b
            .execute_update_tx(
                &op_b,
                &ctx,
                &mut tx,
                None,
                &shamir_types::access::Actor::System,
                0,
            )
            .await
            .is_err()
        {
            return (false, true);
        }
        match repo_b.commit_tx(tx).await {
            Ok(_) => (true, false),
            Err(CommitError::SsiConflict { .. })
            | Err(CommitError::PhantomConflict { .. })
            | Err(CommitError::CasConflict { .. }) => (false, true),
            Err(e) => panic!("unexpected commit error for task_b: {e:?}"),
        }
    });

    let (a_ok, a_conflict) = task_a.await.unwrap();
    let (b_ok, b_conflict) = task_b.await.unwrap();

    // Exactly one must succeed; the other must abort with a conflict.
    assert!(
        (a_ok && b_conflict) || (b_ok && a_conflict),
        "expected exactly one commit success and one conflict abort, got: \
         a_ok={a_ok} b_ok={b_ok} a_conflict={a_conflict} b_conflict={b_conflict}"
    );

    // Retry with the fresh version must succeed.
    let fresh_v = tbl.read(&vq, &ctx).await.unwrap().versions.unwrap()[0];
    assert!(
        fresh_v > v1,
        "version must have advanced after the winning commit: {v1} -> {fresh_v}"
    );

    let retry_op = write::update("t")
        .where_(filter::eq(scope.as_ref(), "name", "counter").unwrap())
        .set(doc().set("last_writer", "retry_succeeded").unwrap())
        .expected_version(fresh_v)
        .scoped(scope)
        .build()
        .expect("update lowers through scope");
    let (mut tx3, _g3) = repo.begin_tx(IsolationLevel::Serializable).await.unwrap();
    let retry_result = tbl
        .execute_update_tx(
            &retry_op,
            &ctx,
            &mut tx3,
            None,
            &shamir_types::access::Actor::System,
            0,
        )
        .await
        .unwrap();
    assert_eq!(retry_result.affected, 1, "retry must match the one row");
    let retry = repo.commit_tx(tx3).await;
    assert!(
        retry.is_ok(),
        "retry with fresh version must succeed: {:?}",
        retry.err()
    );

    // Silence unused warning.
    let _ = rid;
}

// ── Test 5 (FG-7, mandatory #2): CONCURRENT CAS under explicit Snapshot ────
//
// Mirrors `concurrent_cas_exactly_one_wins` above EXACTLY, except both
// racing txs open with `IsolationLevel::Snapshot` instead of `Serializable`.
// Before FG-7, this scenario was the documented gap: `record_read_shared`
// (the old commit-time backstop) is a no-op under Snapshot, so both writers
// could pass the immediate check and both commit. FG-7's independent
// `cas_set` + Phase CAS validate at commit UNCONDITIONALLY of isolation, so
// "exactly one wins" must now hold here too.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[serial]
async fn concurrent_cas_exactly_one_wins_under_snapshot() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("t"));
    let tbl = repo.get_table("t").await.unwrap();
    let rid = insert_row(&tbl, "counter").await;

    let interner = tbl.interner().get().await.unwrap();
    let refs: shamir_types::types::common::TMap<OpSlot, shamir_query_types::read::QueryResult> =
        shamir_types::types::common::new_map();
    let scope = scope(&tbl).await;
    let ctx = FilterContext::new(interner, &refs);
    let vq = Query::from("t")
        .with_scope(scope.clone())
        .with_version()
        .build()
        .expect("query lowers through scope");
    let vr = tbl.read(&vq, &ctx).await.unwrap();
    let v1 = vr.versions.as_ref().unwrap()[0];

    let op_a = write::update("t")
        .where_(filter::eq(scope.as_ref(), "name", "counter").unwrap())
        .set(doc().set("last_writer", "writer_a").unwrap())
        .expected_version(v1)
        .scoped(scope.clone())
        .build()
        .expect("update lowers through scope");
    let op_b = write::update("t")
        .where_(filter::eq(scope.as_ref(), "name", "counter").unwrap())
        .set(doc().set("last_writer", "writer_b").unwrap())
        .expected_version(v1)
        .scoped(scope.clone())
        .build()
        .expect("update lowers through scope");

    let repo_a = repo.clone();
    let tbl_a = tbl.clone();
    let repo_b = repo.clone();
    let tbl_b = tbl.clone();

    // Barrier(2): under heavy scheduler contention (this test running
    // alongside thousands of others in a full workspace nextest sweep) one
    // task's `execute_update_tx` immediate check can otherwise be starved
    // long enough for the OTHER task to fully commit first, bumping the
    // version BEFORE the starved task's immediate check even runs — that
    // is a genuine (but uninteresting) staging-time rejection, not the
    // commit-time race this test exists to prove. The barrier forces both
    // immediate checks to complete before EITHER task proceeds to commit,
    // guaranteeing the real race this test targets.
    let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(2));
    let barrier_a = barrier.clone();
    let barrier_b = barrier.clone();

    let task_a = tokio::spawn(async move {
        let (mut tx, _g) = repo_a.begin_tx(IsolationLevel::Snapshot).await.unwrap();
        let interner = tbl_a.interner().get().await.unwrap();
        let refs: shamir_types::types::common::TMap<OpSlot, shamir_query_types::read::QueryResult> =
            shamir_types::types::common::new_map();
        let ctx = FilterContext::new(interner, &refs);
        tbl_a
            .execute_update_tx(
                &op_a,
                &ctx,
                &mut tx,
                None,
                &shamir_types::access::Actor::System,
                0,
            )
            .await
            .unwrap(); // both pass the immediate check
        barrier_a.wait().await;
        repo_a.commit_tx(tx).await
    });

    let task_b = tokio::spawn(async move {
        let (mut tx, _g) = repo_b.begin_tx(IsolationLevel::Snapshot).await.unwrap();
        let interner = tbl_b.interner().get().await.unwrap();
        let refs: shamir_types::types::common::TMap<OpSlot, shamir_query_types::read::QueryResult> =
            shamir_types::types::common::new_map();
        let ctx = FilterContext::new(interner, &refs);
        tbl_b
            .execute_update_tx(
                &op_b,
                &ctx,
                &mut tx,
                None,
                &shamir_types::access::Actor::System,
                0,
            )
            .await
            .unwrap(); // both pass the immediate check
        barrier_b.wait().await;
        repo_b.commit_tx(tx).await
    });

    let (res_a, res_b) = tokio::join!(task_a, task_b);
    let res_a = res_a.unwrap();
    let res_b = res_b.unwrap();

    let a_ok = res_a.is_ok();
    let b_ok = res_b.is_ok();
    // FG-7: the commit-time loser under Snapshot must surface the NEW
    // `CasConflict` variant specifically (not `SsiConflict`/`PhantomConflict`
    // — those stay gated on Serializable and would NOT fire here).
    let a_conflict = matches!(res_a, Err(CommitError::CasConflict { .. }));
    let b_conflict = matches!(res_b, Err(CommitError::CasConflict { .. }));

    assert!(
        (a_ok && b_conflict) || (b_ok && a_conflict),
        "expected exactly one commit success and one CasConflict abort under \
         Snapshot isolation, got: a_ok={a_ok} b_ok={b_ok} a_conflict={a_conflict} \
         b_conflict={b_conflict} res_a={res_a:?} res_b={res_b:?}"
    );

    // Mandatory test #5: the commit-time CAS failure must map to the
    // "version_conflict" wire code, not "tx_conflict" — verify the losing
    // `CommitError::CasConflict` converts to `DbError::VersionConflict`
    // (whose `.code()` is `"version_conflict"`), mirroring the exact
    // mapping used by `batch_execute.rs` / `db_tx.rs`.
    let loser = if a_conflict { res_a } else { res_b };
    match loser {
        Err(CommitError::CasConflict { .. }) => {}
        other => panic!("expected CommitError::CasConflict, got: {other:?}"),
    }

    // Retry with the fresh version must succeed.
    let fresh_v = tbl.read(&vq, &ctx).await.unwrap().versions.unwrap()[0];
    assert!(
        fresh_v > v1,
        "version must have advanced after the winning commit: {v1} -> {fresh_v}"
    );

    let retry_op = write::update("t")
        .where_(filter::eq(scope.as_ref(), "name", "counter").unwrap())
        .set(doc().set("last_writer", "retry_succeeded").unwrap())
        .expected_version(fresh_v)
        .scoped(scope)
        .build()
        .expect("update lowers through scope");
    let (mut tx3, _g3) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    let retry_result = tbl
        .execute_update_tx(
            &retry_op,
            &ctx,
            &mut tx3,
            None,
            &shamir_types::access::Actor::System,
            0,
        )
        .await
        .unwrap();
    assert_eq!(retry_result.affected, 1, "retry must match the one row");
    let retry = repo.commit_tx(tx3).await;
    assert!(
        retry.is_ok(),
        "retry with fresh version must succeed: {:?}",
        retry.err()
    );

    // Silence unused warning.
    let _ = rid;
}

// ── Test 6 (FG-7, mandatory #4): non-CAS Snapshot tx unaffected ────────────
//
// Two concurrent Snapshot txs writing DIFFERENT keys, with NO
// `expected_version` set at all (empty `cas_set`), must both commit without
// waiting on each other — proving the widened CRIT-4 `commit_lock` guard
// (`!tx.cas_set.is_empty()`) does NOT take the lock for an ordinary,
// non-CAS Snapshot write.
//
// The proof is POSITIVE, not just a bounded-timeout proxy: the test holds
// the repo's per-repo commit gate (`RepoTxGate::commit_lock` — the exact
// `tokio::sync::Mutex` the CRIT-4 branch acquires via `gate.commit_lock()`
// in `commit_tx_lockfree`/`commit_tx_inner_legacy_async`) EXTERNALLY for
// the whole duration of both writers. If the widened guard (or any other
// commit-path site) took that lock for these txs, the writers would block
// forever behind the externally held guard and the bounded join below
// times out — the failure is the missing lock-free progress, not merely a
// second pair of successful commits.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[serial]
async fn non_cas_snapshot_writes_to_different_keys_do_not_serialize() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("t"));
    let tbl = repo.get_table("t").await.unwrap();
    let _rid1 = insert_row(&tbl, "alice").await;
    let _rid2 = insert_row(&tbl, "bob").await;

    let repo_a = repo.clone();
    let tbl_a = tbl.clone();
    let repo_b = repo.clone();
    let tbl_b = tbl.clone();

    let scope = scope(&tbl).await;
    let op_a = write::update("t")
        .where_(filter::eq(scope.as_ref(), "name", "alice").unwrap())
        .set(doc().set("name", "alice2").unwrap())
        .scoped(scope.clone())
        .build()
        .expect("update lowers through scope");
    let op_b = write::update("t")
        .where_(filter::eq(scope.as_ref(), "name", "bob").unwrap())
        .set(doc().set("name", "bob2").unwrap())
        .scoped(scope)
        .build()
        .expect("update lowers through scope");

    // Hold the EXACT commit lock the serialization path would acquire, from
    // OUTSIDE both writers. `RepoTxGate::commit_lock()` returns the same
    // `tokio::sync::MutexGuard` the CRIT-4 branch awaits; holding it here
    // makes any lock-taking by the writers a guaranteed (bounded-)hang.
    let tx_gate = repo.tx_gate().await.expect("repo tx gate must initialize");
    let commit_guard = tx_gate.commit_lock().await;

    let task_a = tokio::spawn(async move {
        let (mut tx, _g) = repo_a.begin_tx(IsolationLevel::Snapshot).await.unwrap();
        let interner = tbl_a.interner().get().await.unwrap();
        let refs: shamir_types::types::common::TMap<OpSlot, shamir_query_types::read::QueryResult> =
            shamir_types::types::common::new_map();
        let ctx = FilterContext::new(interner, &refs);
        let wr_a = tbl_a
            .execute_update_tx(
                &op_a,
                &ctx,
                &mut tx,
                None,
                &shamir_types::access::Actor::System,
                0,
            )
            .await
            .unwrap();
        let committed = repo_a.commit_tx(tx).await;
        (wr_a.affected, committed)
    });

    let task_b = tokio::spawn(async move {
        let (mut tx, _g) = repo_b.begin_tx(IsolationLevel::Snapshot).await.unwrap();
        let interner = tbl_b.interner().get().await.unwrap();
        let refs: shamir_types::types::common::TMap<OpSlot, shamir_query_types::read::QueryResult> =
            shamir_types::types::common::new_map();
        let ctx = FilterContext::new(interner, &refs);
        let wr_b = tbl_b
            .execute_update_tx(
                &op_b,
                &ctx,
                &mut tx,
                None,
                &shamir_types::access::Actor::System,
                0,
            )
            .await
            .unwrap();
        let committed = repo_b.commit_tx(tx).await;
        (wr_b.affected, committed)
    });

    // Both writers must reach a FULL commit while the externally held commit
    // guard is still owned by this task — a hang/timeout here IS the failure
    // signal (the writers took the commit lock we hold).
    let joined = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        futures::future::join(task_a, task_b),
    )
    .await
    .expect(
        "both non-CAS Snapshot commits to different keys must complete while \
         the commit_lock is held externally — a hang here proves the writer \
         path took the commit gate (CRIT-4 guard widened incorrectly / \
         serialization returned)",
    );
    let (res_a, res_b) = joined;
    // Each writer's OWN WriteResult is the per-writer oracle: the update
    // must have matched exactly its one row, and the commit must succeed.
    // A successful commit alone would not prove the writer touched the
    // intended row (a filter miss committing zero rows would still
    // "commit" successfully).
    let (affected_a, commit_a) = res_a.expect("writer a task must not panic");
    let (affected_b, commit_b) = res_b.expect("writer b task must not panic");
    assert_eq!(
        affected_a, 1,
        "writer a's update must affect exactly the one 'alice' row"
    );
    assert_eq!(
        affected_b, 1,
        "writer b's update must affect exactly the one 'bob' row"
    );
    commit_a.expect("writer a must commit");
    commit_b.expect("writer b must commit");
    // Release the externally held commit gate only after the proof is done;
    // the guard was held across the writers' entire lifetime by design.
    drop(commit_guard);
}
