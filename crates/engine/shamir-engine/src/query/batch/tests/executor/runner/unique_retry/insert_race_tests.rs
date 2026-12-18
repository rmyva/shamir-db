//! #2196 REAL (end-to-end) same-key INSERT `on_conflict select` race
//! coverage, driven through `execute_batch` against a live in-memory repo
//! with REAL unique indexes: every test spawns CONCURRENT writer tasks
//! (synchronized with a `tokio::sync::Barrier`, never sleeps) that each run
//! a full `begin → stage → commit` implicit batch tx through the production
//! write arms. Same-key INSERT writers all succeed (losers retry against the
//! committed owner) with ONE surviving row and STRICT `id: Some` results;
//! different keys never falsely conflict; repeated rounds keep settling.

use std::time::Duration;

use shamir_test_diag::FlakeGuard;

use super::fixtures::{
    assert_all_ok, assert_inserted_ids_strict, insert_on_conflict, make_repo, race, row_count,
};

/// Two concurrent INSERT `on_conflict select` writers of the SAME key: the
/// loser of the commit race retries against the committed owner and BOTH
/// succeed with exactly ONE surviving row.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_insert_on_conflict_writers_same_key_settle_to_one_row() {
    let guard = FlakeGuard::with_watchdog(
        "two_insert_on_conflict_writers_same_key_settle_to_one_row",
        Duration::from_secs(30),
    );
    let repo = make_repo("users", &["name"]).await;
    guard.mark("repo-ready");
    let reqs = vec![
        insert_on_conflict(&repo, "users", "name", "k").await,
        insert_on_conflict(&repo, "users", "name", "k").await,
    ];
    let outs = race(repo.clone(), reqs).await;
    guard.mark("race-settled");
    assert_inserted_ids_strict(&outs, "same-key insert race");
    let count = row_count(&repo, "users").await;
    guard.note("row-count", format!("{count}"));
    assert_eq!(count, 1, "exactly one row survives");
}

/// Eight concurrent writers of the same target key: all succeed, one row.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn eight_insert_on_conflict_writers_same_key_settle_to_one_row() {
    let guard = FlakeGuard::with_watchdog(
        "eight_insert_on_conflict_writers_same_key_settle_to_one_row",
        Duration::from_secs(30),
    );
    let repo = make_repo("users", &["name"]).await;
    guard.mark("repo-ready");
    let mut reqs = Vec::new();
    for _ in 0..8 {
        reqs.push(insert_on_conflict(&repo, "users", "name", "k").await);
    }
    let outs = race(repo.clone(), reqs).await;
    guard.mark("race-settled");
    assert_inserted_ids_strict(&outs, "8-writer insert race");
    let count = row_count(&repo, "users").await;
    guard.note("row-count", format!("{count}"));
    assert_eq!(count, 1);
}

/// Concurrent writers of DIFFERENT keys must never falsely conflict: both
/// commit, two rows.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn insert_on_conflict_different_keys_commit_independently() {
    let guard = FlakeGuard::with_watchdog(
        "insert_on_conflict_different_keys_commit_independently",
        Duration::from_secs(30),
    );
    let repo = make_repo("users", &["name"]).await;
    guard.mark("repo-ready");
    let reqs = vec![
        insert_on_conflict(&repo, "users", "name", "a").await,
        insert_on_conflict(&repo, "users", "name", "b").await,
    ];
    let outs = race(repo.clone(), reqs).await;
    guard.mark("race-settled");
    assert_all_ok(&outs, "different-key insert race");
    let count = row_count(&repo, "users").await;
    guard.note("row-count", format!("{count}"));
    assert_eq!(count, 2);
}

/// Repeated rounds of the two-writer same-key race (fresh key per round):
/// every round settles to exactly one additional row — the closure keeps
/// resolving the race under repetition.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn repeated_two_writer_same_key_races_settle_every_round() {
    let guard = FlakeGuard::with_watchdog(
        "repeated_two_writer_same_key_races_settle_every_round",
        Duration::from_secs(30),
    );
    let repo = make_repo("users", &["name"]).await;
    for round in 0..10 {
        let key = format!("k{round}");
        guard.mark(format!("round-{round}-start"));
        let reqs = vec![
            insert_on_conflict(&repo, "users", "name", &key).await,
            insert_on_conflict(&repo, "users", "name", &key).await,
        ];
        let outs = race(repo.clone(), reqs).await;
        guard.mark(format!("round-{round}-settled"));
        assert_all_ok(&outs, &format!("round {round}"));
        let count = row_count(&repo, "users").await;
        guard.note(format!("round-{round}-row-count"), format!("{count}"));
        assert_eq!(count, (round + 1) as u64, "round {round} must add one row");
    }
}
