//! #2196 REAL (end-to-end) same-key upsert (`SetOp`) race coverage, driven
//! through `execute_batch` against a live in-memory repo with REAL unique
//! indexes: new-key races settle to one row (loser merges into the committed
//! owner), different keys never falsely conflict, existing-key races take
//! the merge branch, and the mixed INSERT/upsert race validates each
//! writer's result strictly per its op kind.

use std::sync::Arc;
use std::time::Duration;

use shamir_query_builder::dict::FieldResolver;
use shamir_query_types::read::{OpSlot, QueryRecord};
use shamir_query_types::write::DVal;
use shamir_test_diag::FlakeGuard;
use shamir_types::access::Actor;

use crate::query::batch::execute_batch_unchecked as execute_batch;
use crate::query::batch::runner::query_runner::{
    SetAfterBeginHook, SetRetryWaitHook, TEST_SET_AFTER_BEGIN_HOOK, TEST_SET_RETRY_WAIT_HOOK,
};
use crate::query::batch::tests::executor::common::TxTestResolver;
use crate::tx::commit::{PreVisibilityPublishHook, TEST_PRE_VISIBILITY_PUBLISH_HOOK};

use super::fixtures::{
    assert_all_ok, assert_inserted_ids_strict, assert_present_ids_equal,
    assert_upsert_new_key_results, assert_upsert_update_results, insert_on_conflict, make_repo,
    race, row_count, table_scope, upsert,
};

/// Two concurrent upserts of the same NEW key: both take the insert branch
/// on their initial probe, the loser retries and merges instead — one row.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_upsert_writers_same_new_key_settle_to_one_row() {
    let guard = FlakeGuard::with_watchdog(
        "two_upsert_writers_same_new_key_settle_to_one_row",
        Duration::from_secs(30),
    );
    let repo = make_repo("users", &["name"]).await;
    guard.mark("repo-ready");
    let reqs = vec![
        upsert(&repo, "users", "name", "k", 1).await,
        upsert(&repo, "users", "name", "k", 2).await,
    ];
    let outs = race(repo.clone(), reqs).await;
    guard.mark("race-settled");
    assert_present_ids_equal(&outs, "upsert new-key race");
    let scope = table_scope(&repo, "users", &["name", "score"]).await;
    assert_upsert_new_key_results(&outs, "upsert new-key race", "name", "k", &scope, &[1, 2]);
    let count = row_count(&repo, "users").await;
    guard.note("row-count", format!("{count}"));
    assert_eq!(count, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stale_snapshot_retry_waits_for_committed_target_then_merges() {
    let begin_hook = Arc::new(SetAfterBeginHook::new());
    let wait_hook = Arc::new(SetRetryWaitHook::new());
    let publish_hook = Arc::new(PreVisibilityPublishHook::new());

    let repo = make_repo("users", &["name"]).await;
    // Install AFTER setup so repository/table/index seeding commits cannot
    // consume the one-shot pre-visibility pause; the seams then apply only
    // to the race under test.
    assert!(TEST_SET_AFTER_BEGIN_HOOK
        .set(Arc::clone(&begin_hook))
        .is_ok());
    assert!(TEST_SET_RETRY_WAIT_HOOK.set(Arc::clone(&wait_hook)).is_ok());
    assert!(TEST_PRE_VISIBILITY_PUBLISH_HOOK
        .set(Arc::clone(&publish_hook))
        .is_ok());

    let loser_resolver = TxTestResolver { repo: repo.clone() };
    let loser_req = upsert(&repo, "users", "name", "k", 2).await;
    let loser = tokio::spawn(async move {
        execute_batch(
            &loser_req,
            &loser_resolver,
            None,
            None,
            Actor::System,
            "test",
        )
        .await
    });
    begin_hook.reached.notified().await;

    let winner_resolver = TxTestResolver { repo: repo.clone() };
    let winner_req = upsert(&repo, "users", "name", "k", 1).await;
    let winner = tokio::spawn(async move {
        execute_batch(
            &winner_req,
            &winner_resolver,
            None,
            None,
            Actor::System,
            "test",
        )
        .await
    });
    publish_hook.reached.notified().await;
    let gate = repo.tx_gate().await.unwrap();
    let target = gate.version_allocation_high_water_mark();
    assert!(
        target > gate.visible_floor(),
        "winner is allocated but not visible"
    );
    begin_hook.resume.notify_one();
    // The retry enters the wait seam BEFORE opening any new snapshot. The
    // hook counts EVERY implicit-SET begin, and BOTH initial writers began
    // here (the loser's paused begin, then the winner's passing begin), so
    // calls == 2 exactly: reaching this notification with the count still at
    // 2 proves the LOSER's retry has not begun a second tx yet.
    wait_hook.reached.notified().await;
    assert_eq!(
        begin_hook.calls.load(std::sync::atomic::Ordering::SeqCst),
        2
    );
    assert!(
        gate.visible_floor() < target,
        "winner is still not visible when the retry starts waiting"
    );
    wait_hook.resume.notify_one();
    // The retry's `await_visible` registration proves it is parked on the
    // contiguous visibility prefix, not on a fresh attempt.
    while gate.completion().waiter_count() == 0 {
        tokio::task::yield_now().await;
    }

    publish_hook.resume.notify_one();
    winner.await.unwrap().unwrap();
    let loser_out = loser.await.unwrap().unwrap();
    let scope = table_scope(&repo, "users", &["name", "score"]).await;
    assert_upsert_update_results(&[Ok(loser_out)], "stale-snapshot retry merge", &scope, &[2]);
    // 2 initial writer begins + exactly ONE retry begin = 3: the retry
    // ran once after visibility, it did not loop further.
    assert_eq!(
        begin_hook.calls.load(std::sync::atomic::Ordering::SeqCst),
        3
    );
    assert_eq!(row_count(&repo, "users").await, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn eight_upsert_writers_same_new_key_settle_to_one_row() {
    let guard = FlakeGuard::with_watchdog(
        "eight_upsert_writers_same_new_key_settle_to_one_row",
        Duration::from_secs(30),
    );
    let repo = make_repo("users", &["name"]).await;
    guard.mark("repo-ready");
    let mut reqs = Vec::with_capacity(8);
    for i in 0..8 {
        reqs.push(upsert(&repo, "users", "name", "k", i).await);
    }
    let outs = race(repo.clone(), reqs).await;
    guard.mark("race-settled");
    assert_present_ids_equal(&outs, "8-writer upsert race");
    let allowed: Vec<i64> = (0..8).collect();
    let scope = table_scope(&repo, "users", &["name", "score"]).await;
    assert_upsert_new_key_results(&outs, "8-writer upsert race", "name", "k", &scope, &allowed);
    let count = row_count(&repo, "users").await;
    guard.note("row-count", format!("{count}"));
    assert_eq!(count, 1);
}

/// Concurrent upserts of DIFFERENT keys must never falsely conflict.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn upsert_different_keys_commit_independently() {
    let guard = FlakeGuard::with_watchdog(
        "upsert_different_keys_commit_independently",
        Duration::from_secs(30),
    );
    let repo = make_repo("users", &["name"]).await;
    guard.mark("repo-ready");
    let reqs = vec![
        upsert(&repo, "users", "name", "a", 1).await,
        upsert(&repo, "users", "name", "b", 2).await,
    ];
    let outs = race(repo.clone(), reqs).await;
    guard.mark("race-settled");
    assert_all_ok(&outs, "different-key upsert race");
    let count = row_count(&repo, "users").await;
    guard.note("row-count", format!("{count}"));
    assert_eq!(count, 2);
}

/// Concurrent upserts of an already-EXISTING key: both find the row (merge
/// branch) — no violation path at all, one row preserved.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn upsert_existing_key_race_preserves_single_row() {
    let guard = FlakeGuard::with_watchdog(
        "upsert_existing_key_race_preserves_single_row",
        Duration::from_secs(30),
    );
    let repo = make_repo("users", &["name"]).await;
    let seed = upsert(&repo, "users", "name", "k", 0).await;
    execute_batch(
        &seed,
        &TxTestResolver { repo: repo.clone() },
        None,
        None,
        Actor::System,
        "test",
    )
    .await
    .unwrap();
    guard.mark("seed-committed");
    let reqs = vec![
        upsert(&repo, "users", "name", "k", 1).await,
        upsert(&repo, "users", "name", "k", 2).await,
    ];
    let outs = race(repo.clone(), reqs).await;
    guard.mark("race-settled");
    let scope = table_scope(&repo, "users", &["name", "score"]).await;
    assert_upsert_update_results(&outs, "upsert existing-key race", &scope, &[1, 2]);
    let count = row_count(&repo, "users").await;
    guard.note("row-count", format!("{count}"));
    assert_eq!(count, 1);
}

/// Mixed get-or-create traffic: an INSERT `on_conflict select` and an upsert
/// racing for the SAME key must both succeed with one row — the closure's
/// exact-byte target keys line up across both arms (insert target doc vs
/// SetOp key doc). Each writer's result is validated per its op kind: the
/// INSERT writer MUST carry a PRESENT id (`id: Some`) via the strict helper
/// — the tolerant upsert-only helper must never accept a missing id from the
/// insert — and every present id across BOTH writers must be the same row.
/// Both writers return ID-native `Full` rows; the upsert writer's `Full` map
/// carries its target key and score (the unregistered `_created` metadata has
/// no field id and is omitted).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn insert_on_conflict_and_upsert_same_key_race_settle_to_one_row() {
    let guard = FlakeGuard::with_watchdog(
        "insert_on_conflict_and_upsert_same_key_race_settle_to_one_row",
        Duration::from_secs(30),
    );
    let repo = make_repo("users", &["name"]).await;
    guard.mark("repo-ready");
    let scope = table_scope(&repo, "users", &["name", "score"]).await;
    let name_id = scope
        .field("name")
        .expect("name must resolve in the fixture scope");
    let score_id = scope
        .field("score")
        .expect("score must resolve in the fixture scope");
    let reqs = vec![
        insert_on_conflict(&repo, "users", "name", "k").await,
        upsert(&repo, "users", "name", "k", 1).await,
    ];
    let outs = race(repo.clone(), reqs).await;
    guard.mark("race-settled");
    // Writer #0 is the INSERT: strictly require a present id — the tolerant
    // `assert_present_ids_equal` would (wrongly) accept an upsert-merge
    // shape here.
    assert_inserted_ids_strict(&outs[0..1], "mixed race: the INSERT writer");
    // Writer #1 is the upsert: created (`id: Some`) OR merged into the
    // committed owner (`id: None`) — the upsert's own two legal shapes,
    // checked explicitly (the strict INSERT helper is deliberately NOT
    // applied to it, and the tolerant helper's merge shape is accepted ONLY
    // for this upsert writer).
    let upsert_resp = outs[1]
        .as_ref()
        .unwrap_or_else(|err| panic!("mixed race: the upsert writer failed: {err:?}"));
    let recs = &upsert_resp
        .results
        .get(&OpSlot(0))
        .unwrap_or_else(|| panic!("mixed race: the upsert writer must return slot 0 ('w')"))
        .records;
    assert_eq!(
        recs.len(),
        1,
        "mixed race: the upsert writer returns one row"
    );
    // In-process write rows are ID-native numeric `Full` rows (design §C/§14):
    // a `FieldId`-keyed `DVal` map plus the optional record id. `_created` has
    // no interned field id, so the accounting conversion omits it from the
    // wire row; the two legal upsert outcomes remain created (`id: Some`) and
    // merged into the committed owner (`id: None`).
    let QueryRecord::Full(DVal::Map(fields), _) = &recs[0] else {
        panic!(
            "mixed race: the upsert writer must return a numeric row map, got {:?}",
            recs[0]
        );
    };
    assert_eq!(
        fields.get(&name_id),
        Some(&DVal::String("k".to_string())),
        "mixed race: upsert writer row keeps the target key"
    );
    assert_eq!(
        fields.get(&score_id),
        Some(&DVal::Int(1)),
        "mixed race: upsert writer row carries its own score"
    );
    assert_eq!(
        fields.len(),
        2,
        "mixed race: unregistered _created metadata is omitted from the ID-keyed row"
    );
    // Whole-race invariant: every PRESENT id identifies the SAME row.
    assert_present_ids_equal(&outs, "mixed insert/upsert race");
    let count = row_count(&repo, "users").await;
    guard.note("row-count", format!("{count}"));
    assert_eq!(count, 1);
}
