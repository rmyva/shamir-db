//! The point read's fallback byte-budget acquisition must keep its deadline:
//! with the budget active but no per-size cap (so `get_record`'s upfront
//! reservation is skipped), a full budget refuses the read with `server_busy`
//! after `RESPONSE_BUDGET_WAIT` instead of parking forever (#2617).

use std::time::Duration;

use shamir_connect::server::session::SessionStore;
use shamir_query_types::wire::DbResponse;

use crate::byte_budget::{ByteBudget, RESPONSE_BUDGET_WAIT};
use crate::db_handler::config::QueryLimitsCap;

use super::common::*;

/// RED rationale: without the deadline the fallback `acquire` parked
/// unboundedly on the full budget, so the read never answered. The clock is
/// driven with `tokio::time::pause`; the test asserts both the refusal class
/// and its timing.
#[tokio::test]
async fn get_record_fallback_acquire_times_out_on_a_full_budget() {
    let budget = ByteBudget::new(Some(SMALL_BUDGET));
    // `QueryLimitsCap::UNLIMITED` keeps the per-size cap inactive, so the
    // upfront reservation is skipped and the fallback acquire runs.
    let handler = build_handler_with_budget(budget.clone(), QueryLimitsCap::UNLIMITED).await;
    let store = SessionStore::new();
    let session = store.insert(ALICE_SID, alice_session());

    let storage_id = insert_row_and_get_storage_id(&handler, "k009").await;
    let held = budget.acquire(SMALL_BUDGET).await;

    tokio::time::pause();
    let started = tokio::time::Instant::now();
    // `send_with_call_timeout`: on the regression (an unbounded fallback
    // wait) the outer bound turns the hang into a failure instead of a
    // suite-wide stall.
    let resp = send_with_call_timeout(
        &handler,
        &session,
        get_record_req(&handler, storage_id).await,
    )
    .await;
    let waited = started.elapsed();
    tokio::time::resume();

    expect_error(resp, "server_busy", "fallback acquire on a full budget");
    assert!(
        waited >= RESPONSE_BUDGET_WAIT,
        "refused only after the bounded wait, took {waited:?}"
    );
    assert_eq!(budget.used(), SMALL_BUDGET, "only the holder is charged");
    drop(held);

    // Budget released: the SAME handler answers the same read. Outer
    // timeout so a regression can fail fast instead of hanging the suite.
    let resp = tokio::time::timeout(
        Duration::from_secs(30),
        send(
            &handler,
            &session,
            get_record_req(&handler, storage_id).await,
        ),
    )
    .await
    .expect("the released read must complete promptly");
    assert!(matches!(resp, DbResponse::Record { .. }), "got {resp:?}");
    assert_eq!(budget.used(), 0);
}

/// #2617 keyed isolation: with the session's own share exactly full, its
/// GetRecord refuses `server_busy` after the bounded wait on BOTH paths —
/// the UPFRONT reserve (finite result cap) and the FALLBACK acquire
/// (unlimited cap). A separately stamped session of the SAME account gets
/// its own record before any deadline, and after the release the same
/// session's read succeeds with the ledger at zero.
async fn run_get_record_share_refusal(finite_cap: bool) {
    // Share = cap / 2 = `PARKED_RESULT_CAP`.
    const CAP: usize = PARKED_RESULT_CAP * 2;
    let budget = ByteBudget::new(Some(CAP));
    let limits = if finite_cap {
        QueryLimitsCap {
            max_result_size_bytes: CAP / 2,
            ..QueryLimitsCap::UNLIMITED
        }
    } else {
        QueryLimitsCap::UNLIMITED
    };
    let handler = build_handler_with_budget(budget.clone(), limits).await;
    let store = SessionStore::new();
    let session = store.insert(ALICE_SID, alice_session());
    let competitor = store.insert(BOB_SID, alice_session());

    let storage_id = insert_row_and_get_storage_id(&handler, "k010").await;
    // Fill the session's own share EXACTLY.
    let fill = budget.acquire_for_session(ALICE_SID, CAP / 2).await;
    assert_eq!(budget.used(), CAP / 2);

    // The separately stamped session of the SAME account still reads its
    // own record before any deadline (the other half can fit).
    let competitor_resp = send_with_call_timeout(
        &handler,
        &competitor,
        get_record_req(&handler, storage_id).await,
    )
    .await;
    assert!(
        matches!(competitor_resp, DbResponse::Record { .. }),
        "the competing session must get its record, got {competitor_resp:?}"
    );

    // The share-spent session refuses after the bounded wait.
    tokio::time::pause();
    let started = tokio::time::Instant::now();
    let resp = send_with_call_timeout(
        &handler,
        &session,
        get_record_req(&handler, storage_id).await,
    )
    .await;
    let waited = started.elapsed();
    tokio::time::resume();
    expect_error(resp, "server_busy", "share-spent session's point read");
    assert!(
        waited >= RESPONSE_BUDGET_WAIT,
        "refused only after the bounded wait, took {waited:?}"
    );
    assert_eq!(budget.used(), CAP / 2, "the refusal charged nothing");

    // Release the share: the same session's read succeeds, ledger zero.
    drop(fill);
    let resp = tokio::time::timeout(
        Duration::from_secs(30),
        send(
            &handler,
            &session,
            get_record_req(&handler, storage_id).await,
        ),
    )
    .await
    .expect("the released read must complete promptly");
    assert!(matches!(resp, DbResponse::Record { .. }), "got {resp:?}");
    assert_eq!(budget.used(), 0);
}

/// The UPFRONT reserve (finite result cap) refuses on a full session share.
#[tokio::test]
async fn upfront_get_record_refuses_when_the_session_share_is_full() {
    run_get_record_share_refusal(true).await;
}

/// The FALLBACK acquire (unlimited cap) refuses on a full session share.
#[tokio::test]
async fn fallback_get_record_refuses_when_the_session_share_is_full() {
    run_get_record_share_refusal(false).await;
}
