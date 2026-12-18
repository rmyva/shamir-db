//! #2196 REAL (end-to-end) foreign-index and error-regression coverage for
//! the implicit get-or-create retry closure, driven through `execute_batch`
//! against a live in-memory repo with REAL unique indexes: a race lost on a
//! DIFFERENT unique index than the op's own `on_conflict` target surfaces
//! `unique_violation` (never retried, never swallowed); the upsert MERGE-leg
//! foreign-index duplicate surfaces coded `unique_violation` unretried; two
//! INTERACTIVE (explicit) transactions on the same unique key: the first
//! commit wins, the second fails with `CommitError::UniqueViolation` —
//! explicit txs are NEVER retried by design (scope doc item 2).

use std::time::Duration;

use shamir_query_types::batch::BatchError;
use shamir_test_diag::FlakeGuard;
use shamir_types::access::Actor;

use crate::query::batch::tests::executor::common::TxTestResolver;
use crate::query::batch::{
    commit_interactive_tx, execute_batch_unchecked as execute_batch,
    execute_in_open_tx_unchecked as execute_in_open_tx, open_interactive_tx,
};
use crate::tx::CommitError;

use super::fixtures::{
    insert_on_conflict, insert_on_conflict_with_extra, make_repo, race, row_count,
    upsert_with_extra,
};

/// DIFFERENT-INDEX NON-RETRY (real path): two unique indexes (`by_key` on
/// `name`, plus a second one on `email`). Both writers target `name` via
/// `on_conflict select`, but they collide on the EMAIL index. The loser's
/// violation key belongs to a DIFFERENT unique index than its own target,
/// so the closure must NOT retry it into anything else: exactly one writer
/// commits, the other surfaces `unique_violation`, one row total.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn race_on_other_unique_index_surfaces_unique_violation_unretried() {
    let guard = FlakeGuard::with_watchdog(
        "race_on_other_unique_index_surfaces_unique_violation_unretried",
        Duration::from_secs(30),
    );
    let repo = make_repo("users", &["name"]).await;
    repo.get_table("users")
        .await
        .unwrap()
        .create_unique_index("by_email", &["email"])
        .await
        .unwrap();
    guard.mark("indexes-ready");

    let reqs = vec![
        insert_on_conflict_with_extra(&repo, "users", "name", "a", "email", "shared@x").await,
        insert_on_conflict_with_extra(&repo, "users", "name", "b", "email", "shared@x").await,
    ];
    let outs = race(repo.clone(), reqs).await;

    let oks = outs.iter().filter(|o| o.is_ok()).count();
    assert_eq!(oks, 1, "exactly one writer must win, got {outs:?}");
    let errs = outs.iter().filter_map(|o| o.as_ref().err());
    for err in errs {
        match err {
            BatchError::QueryError { code, .. } => assert_eq!(
                code.as_deref(),
                Some("unique_violation"),
                "the foreign-index violation must surface coded, got {err:?}"
            ),
            other => panic!("expected coded unique_violation, got {other:?}"),
        }
    }
    assert_eq!(row_count(&repo, "users").await, 1);
}

/// SET-arm FOREIGN-index NON-RETRY, MERGE leg (zero-trust re-review of
/// #2196 item B): an upsert onto an ALREADY-KEYED row whose merge changes a
/// field covered by a DIFFERENT unique index must surface coded
/// `unique_violation` unretried. The target key IS committed-owned here, so
/// a looser "retry any DuplicateKey while a target owner exists" classifier
/// would have re-run this failing merge (three attempts); the exact
/// violating-index-name match now refuses.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn upsert_merge_foreign_index_duplicate_surfaces_unique_violation_unretried() {
    let guard = FlakeGuard::with_watchdog(
        "upsert_merge_foreign_index_duplicate_surfaces_unique_violation_unretried",
        Duration::from_secs(30),
    );
    let repo = make_repo("users", &["name"]).await;
    repo.get_table("users")
        .await
        .unwrap()
        .create_unique_index("by_email", &["email"])
        .await
        .unwrap();
    guard.mark("indexes-ready");
    let resolver = TxTestResolver { repo: repo.clone() };
    // Seed two committed rows; row "b" owns the shared email value.
    execute_batch(
        &upsert_with_extra(&repo, "users", "name", "a", 0, "email", "e-a").await,
        &resolver,
        None,
        None,
        Actor::System,
        "test",
    )
    .await
    .unwrap();
    execute_batch(
        &upsert_with_extra(&repo, "users", "name", "b", 0, "email", "shared@x").await,
        &resolver,
        None,
        None,
        Actor::System,
        "test",
    )
    .await
    .unwrap();
    guard.mark("seed-committed");
    // Merge into "a", moving its email onto b's committed value: the MERGE
    // (update) leg's unique validation fails on the FOREIGN by_email index.
    let out = execute_batch(
        &upsert_with_extra(&repo, "users", "name", "a", 1, "email", "shared@x").await,
        &resolver,
        None,
        None,
        Actor::System,
        "test",
    )
    .await;
    match &out {
        Err(BatchError::QueryError { code, .. }) => assert_eq!(
            code.as_deref(),
            Some("unique_violation"),
            "the foreign-index merge duplicate must surface coded, got {out:?}"
        ),
        Ok(resp) => panic!("the foreign-index merge duplicate must fail, got {resp:?}"),
        other => panic!("expected coded unique_violation, got {other:?}"),
    }
    assert_eq!(row_count(&repo, "users").await, 2);
}

/// on_conflict INSERTs for the same unique key; both stage without returning
/// unique violation, the first commit wins, and the second commit fails with
/// the raw `CommitError::UniqueViolation` — no closure wraps the interactive
/// commit (scope doc item 2), so the client sees the raw abort.
#[tokio::test]
async fn explicit_txs_same_unique_key_second_commit_aborts() {
    let repo = make_repo("users", &["name"]).await;
    let resolver = TxTestResolver { repo: repo.clone() };

    let (mut tx1, _guard1) = open_interactive_tx(&repo.core, shamir_tx::IsolationLevel::Snapshot)
        .await
        .unwrap();
    let (mut tx2, _guard2) = open_interactive_tx(&repo.core, shamir_tx::IsolationLevel::Snapshot)
        .await
        .unwrap();

    execute_in_open_tx(
        &insert_on_conflict(&repo, "users", "name", "k").await,
        &resolver,
        None,
        None,
        &Actor::System,
        "test",
        &mut tx1,
    )
    .await
    .unwrap();
    execute_in_open_tx(
        &insert_on_conflict(&repo, "users", "name", "k").await,
        &resolver,
        None,
        None,
        &Actor::System,
        "test",
        &mut tx2,
    )
    .await
    .unwrap();

    commit_interactive_tx(&repo.core, tx1).await.unwrap();
    let second = commit_interactive_tx(&repo.core, tx2).await;
    match second {
        // Expected: the interactive commit is never retried; the raw
        // unique-violation abort reaches the client.
        Err(CommitError::UniqueViolation { .. }) => {}
        other => panic!("second explicit commit must abort with UniqueViolation, got {other:?}"),
    }
    assert_eq!(row_count(&repo, "users").await, 1);
}
