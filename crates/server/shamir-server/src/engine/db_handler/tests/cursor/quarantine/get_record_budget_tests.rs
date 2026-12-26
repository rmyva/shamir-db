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
