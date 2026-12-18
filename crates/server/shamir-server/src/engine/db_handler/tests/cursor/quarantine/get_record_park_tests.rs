//! A point read parked on the byte budget must re-consult the repository
//! quarantine AFTER the park (the acquisition-time gate is not the only
//! gate), and the parked read must retire cleanly.

use std::sync::Arc;

use shamir_connect::server::session::SessionStore;
use shamir_query_types::wire::DbResponse;

use crate::byte_budget::ByteBudget;
use crate::db_handler::handler::ShamirDbHandler;

use super::common::*;

/// LATE quarantine: the step-4 probe runs BEFORE the park, so only the
/// acquisition-time gate (step 8 — `ShamirDb::get_table` re-checks the
/// repository quarantine) can see a quarantine that lands while the read is
/// parked. Both sibling tests above quarantine BEFORE the read, so this is
/// the seam they cannot cover.
///
/// The row is seeded and read back while the repo is HEALTHY (CONTROL), the
/// point read then parks on the held budget, `quarantine(...)` flips the repo
/// to `resync_required`, and the budget is released: the released read must
/// answer the FIXED point-read text — never the record, never the stored
/// reason.
///
/// MUTANT "the quarantine is consulted only at the pre-park probe" (the
/// acquisition-time gate dropped): the parked read resolves the table and
/// returns the seeded record, so this test fails on the payload. RED on the
/// parent too, which has no test at all that quarantines after the park.
#[tokio::test]
async fn get_record_refuses_when_the_repo_is_quarantined_while_parked() {
    let budget = ByteBudget::new(Some(SMALL_BUDGET));
    let handler = build_handler_with_budget(budget.clone(), parked_limits()).await;
    let store = SessionStore::new();
    // Stamp through the store: only a store-minted session carries the
    // nonzero activity handle the park rendezvous observes.
    let session = store.insert(ALICE_SID, alice_session());
    assert_ne!(session.activity_handle(), 0, "store-stamped session");

    // Seed AND read the row while the repository is still HEALTHY. The
    // control handler shares the db but owns no budget, so it cannot park.
    let storage_id = insert_row_and_get_storage_id(&handler, "k008").await;
    let control_handler =
        ShamirDbHandler::new(Arc::clone(handler.db())).with_byte_budget(ByteBudget::unbounded());
    let control = tokio::time::timeout(
        CALL_TIMEOUT,
        send(
            &control_handler,
            &session,
            get_record_req(&control_handler, storage_id).await,
        ),
    )
    .await
    .expect("the control read must complete within the 120s bound");
    assert!(
        matches!(control, DbResponse::Record { .. }),
        "CONTROL: the seeded row must read back while the repo is healthy: {control:?}"
    );

    // Park the SAME read on the held budget.
    let held = tokio::time::timeout(CALL_TIMEOUT, budget.acquire(SMALL_BUDGET))
        .await
        .expect("the test must reserve the byte budget within the 120s bound");
    let mut read = Box::pin(send(
        &handler,
        &session,
        get_record_req(&handler, storage_id).await,
    ));
    tokio::time::timeout(CALL_TIMEOUT, drive_to_capture(&mut read, &session))
        .await
        .expect("the read must reach the budget park within the 120s bound");

    // LATE quarantine: strictly after the pre-park probe AND after the park.
    tokio::time::timeout(CALL_TIMEOUT, quarantine(&handler, "sub", "prof", "main"))
        .await
        .expect("the late quarantine must complete within the 120s bound");
    drop(held);

    let resp = tokio::time::timeout(CALL_TIMEOUT, read)
        .await
        .expect("the released read must complete within the 120s bound");
    // The flat WireFault carries no prose; the label pins the refusal class.
    expect_error(resp, "resync_required", "quarantined while parked");
}
