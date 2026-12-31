//! Round-6 item 3 — RAII startup lease. Every early exit or CANCELLATION
//! after lease issuance must invalidate the lease (`StartupLeaseGuard`);
//! without it a valid lease is stranded with no follower and every later
//! `take_subscription_lease` is refused forever.

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use futures_util::poll; // poll! re-export
use shamir_db::ShamirDb;
use shamir_query_builder::ddl::{
    alter_subscription, drop_replication_profile, repl_scope, replication_profile,
};
use shamir_query_types::admin::{ReplDirection, ReplMode};
use tokio::sync::Notify;

use crate::replication::supervisor::Subscription;

use super::lease_gate_tests::{
    build_db, create_profile_and_subscription, leader_version, run_op, sub_generation, sub_row,
    sub_state, supervisor, wait_until_lease_gone, write_rows,
};

/// Polls `op` until its quiesce has invalidated the lease (the catalogue reads
/// before that give the worker back), then checks that it stays parked.
pub(super) async fn poll_to_quiesce<F: Future + Unpin>(op: &mut F, valid: &AtomicBool) {
    while valid.load(Ordering::Acquire) {
        assert!(poll!(&mut *op).is_pending(), "quiesce ignored the guard");
        tokio::task::yield_now().await;
    }
    for _ in 0..100 {
        assert!(poll!(&mut *op).is_pending(), "quiesce ignored the guard");
        tokio::task::yield_now().await;
    }
}

/// COUNTERFACTUAL (round-6 item 3): without the RAII guard the
/// profile-resolution failure AFTER lease issuance strands a VALID lease —
/// the first-half `wait_until_lease_gone` panics, and the repaired
/// reconcile#3 is REFUSED by W1's valid-lease semantics (bookmark stays 0) →
/// the second-half assertion is red too.
///
/// Scenario: reconcile#1 starts sub_a cleanly (bounded loop#1, joined);
/// the profile row is then deleted, so reconcile#2 takes a fresh lease,
/// passes the barrier, and FAILS in `resolve_profile_streams` — after
/// issuance. The guard must clean the lease up; the repaired profile lets
/// reconcile#3 start for real.
#[tokio::test]
async fn profile_resolution_failure_after_issuance_cleans_the_lease() {
    let leader = build_db().await;
    write_rows(&leader, 0, 2).await;
    let version = leader_version(&leader).await;

    let follower = build_db().await;
    create_profile_and_subscription(&follower).await;

    // reconcile#1: legit start under lease L1; the bounded loop exits and
    // its teardown invalidates L1.
    let sup1 = supervisor(follower.clone(), leader.clone()).with_max_iterations(1);
    sup1.reconcile().await;
    sup1.wait_for_subscription("sub_a").await;

    // Delete the profile row: reconcile#2's `resolve_profile_streams` now
    // fails AFTER its lease was issued (the start returns Err).
    run_op(
        &follower,
        drop_replication_profile("prof_a")
            .hmac("direct-db-test")
            .build()
            .expect("build drop replication profile"),
    )
    .await;
    let sup2 = supervisor(follower.clone(), leader.clone()).with_max_iterations(1);
    sup2.reconcile().await; // start fails; nothing spawns

    assert!(
        !sup2.is_running("sub_a"),
        "nothing may spawn on a failed start"
    );
    // The stranded lease MUST be gone: bounded wait for the guard's detached
    // cleanup task (Drop cannot await, it spawns).
    wait_until_lease_gone(&follower, "sub_a").await;
    assert_eq!(
        follower
            .subscription_lease("sub_a")
            .map(|l| l.valid.load(Ordering::Acquire)),
        None,
        "the failed start's lease must be invalidated, not stranded"
    );

    // Repair the profile: the next reconcile STARTS and catches up.
    let mut b = shamir_query_builder::batch::Batch::new();
    b.id(1);
    b.op(
        "cp",
        replication_profile("prof_a").stream(
            repl_scope("app").repo("main").build(),
            ReplDirection::Pull,
            ReplMode::ReadOnly,
        ),
    );
    follower
        .execute("app", &b.try_build().expect("batch request encoding"))
        .await
        .expect("recreate prof_a");
    let sup3 = supervisor(follower.clone(), leader.clone()).with_max_iterations(1);
    sup3.reconcile().await;
    sup3.wait_for_subscription("sub_a").await;
    assert!(
        bookmark_(&follower).await >= version,
        "the repaired reconcile must start the subscription"
    );
}

async fn note(follower: &ShamirDb) -> Option<String> {
    let row = sub_row(follower, "sub_a").await.expect("the subscription");
    let note = row.get("status_message")?;
    note.as_str().map(String::from)
}

/// A profile that was dropped and created with another Pull destination no
/// longer covers the subscription: after a restart it stays `active` and gets
/// nothing. The row says so, until a start succeeds.
#[tokio::test]
async fn a_failed_start_is_shown_until_a_start_succeeds() {
    let leader = build_db().await;
    let follower = build_db().await;
    create_profile_and_subscription(&follower).await;
    let profile_over = |repo: &str| {
        replication_profile("prof_a")
            .stream(
                repl_scope("app").repo(repo).build(),
                ReplDirection::Pull,
                ReplMode::ReadOnly,
            )
            .into()
    };
    let dropped = || {
        drop_replication_profile("prof_a")
            .hmac("direct-db-test")
            .build()
            .expect("build drop replication profile")
    };
    run_op(&follower, dropped()).await;
    run_op(&follower, profile_over("other")).await;

    // An accepted failure note describes only the failed attempt; it does not
    // promise that reconcile has already retried the start.
    let sup = supervisor(follower.clone(), leader.clone()).with_max_iterations(1);
    for _ in 0..2 {
        sup.reconcile().await;
        assert!(!sup.is_running("sub_a"));
        assert_eq!(
            note(&follower).await.as_deref(),
            Some("start failed: profile 'prof_a' does not cover bound destination 'app/main'")
        );
    }
    assert_eq!(
        sub_state(&follower, "sub_a").await.as_deref(),
        Some("active")
    );
    wait_until_lease_gone(&follower, "sub_a").await;

    run_op(
        &follower,
        alter_subscription("sub_a")
            .pause()
            .hmac("direct-db-test")
            .build()
            .expect("build pause subscription"),
    )
    .await;
    sup.reconcile().await;
    assert_eq!(
        note(&follower).await,
        None,
        "pause clears obsolete start failures"
    );
    run_op(
        &follower,
        alter_subscription("sub_a")
            .resume()
            .hmac("direct-db-test")
            .build()
            .expect("build resume subscription"),
    )
    .await;

    run_op(&follower, dropped()).await;
    run_op(&follower, profile_over("main")).await;
    sup.reconcile().await;
    assert_eq!(note(&follower).await, None);
    sup.wait_for_subscription("sub_a").await;
}

/// Follower `app/main` bookmark (local alias to keep the import list tight).
async fn bookmark_(follower: &ShamirDb) -> u64 {
    follower
        .get_db("app")
        .and_then(|d| d.get_repo("main"))
        .expect("follower repo")
        .replication_bookmark()
        .await
        .expect("bookmark")
}

/// COUNTERFACTUAL (round-6 item 3): without the RAII guard, DROPPING the
/// in-flight `start_subscription` future (cancellation after issuance)
/// leaves `Some(true)` forever — `wait_until_lease_gone` panics → red.
#[tokio::test]
async fn cancelled_startup_future_cleans_the_lease() {
    let follower = build_db().await;
    create_profile_and_subscription(&follower).await;

    // Hook: signals entry, then parks on a Notify that never fires — the
    // start future stays pending AFTER the lease was issued (the hook runs
    // after the lease-take and barrier flush, before spawn).
    let entered = Arc::new(AtomicBool::new(false));
    let hold = Arc::new(Notify::new());
    let (entered_h, hold_h) = (entered.clone(), hold.clone());
    let sup =
        supervisor(follower.clone(), build_db().await).with_start_race_hook(Arc::new(move || {
            let entered = entered_h.clone();
            let hold = hold_h.clone();
            Box::pin(async move {
                entered.store(true, Ordering::Release);
                hold.notified().await; // parks the start forever
            })
        }));

    let g1_sub = Subscription {
        name: "sub_a".to_string(),
        upstream: "tcp://leader:9000".to_string(),
        publication: "pub_a".to_string(),
        profile: "prof_a".to_string(),
        state: "active".to_string(),
        binding_generation: sub_generation(&follower, "sub_a").await,
        binding_destinations: vec![("app".to_string(), "main".to_string())],
    };

    // Drive the start as a future; poll until the hook is entered (the lease
    // already exists and is valid at that point).
    let mut start = Box::pin(sup.start_subscription(&g1_sub));
    // `poll!` expands to code containing `.await`, so it cannot run inside
    // the plain closure `wait_until` takes (E0728). Poll the future here in
    // the async fn instead, yielding between attempts, until the hook is
    // entered (the lease already exists and is valid at that point).
    for _ in 0..10_000 {
        if entered.load(Ordering::Acquire) {
            break;
        }
        let _ = poll!(start.as_mut());
        tokio::task::yield_now().await;
    }
    assert!(
        entered.load(Ordering::Acquire),
        "the start hook must be entered within the yield budget"
    );
    assert_eq!(
        follower
            .subscription_lease("sub_a")
            .map(|l| l.valid.load(Ordering::Acquire)),
        Some(true),
        "the lease must be issued (and valid) when the hook is entered"
    );

    // CANCEL: drop the in-flight start future → the guard's Drop runs on the
    // executor thread and spawns the detached cleanup.
    drop(start);
    wait_until_lease_gone(&follower, "sub_a").await;
    assert!(!sup.is_running("sub_a"), "nothing may have spawned");
}

/// Run an async test body on a 64 MiB thread: deep debug-build engine poll
/// frames can overflow the 2 MiB test-thread stack (as the recovery_gap and
/// server lifecycle fixtures already guard against).
pub(super) fn run_on_big_stack<F, Fut>(body: F)
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()>,
{
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(body());
        })
        .expect("spawn test thread")
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
}
