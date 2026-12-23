//! Races at the fetch-page publication boundary and explicit terminal close.
//!
//! Every test rendezvous is individually bounded; no sleeps are used.

use std::sync::Arc;
use std::time::Duration;

use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::session::{Session, SessionPermissions};

use shamir_query_builder::cursor::{cancel_cursor, fetch_next};
use shamir_query_types::wire::DbResponse;

use super::super::common::{alice_session, build_handler_with_rows, create_cursor_req, send};
use crate::db_handler::config::CursorLimitsCap;

const CALL_TIMEOUT: Duration = Duration::from_secs(120);

fn result_is_not_page(response: DbResponse) -> bool {
    matches!(response, DbResponse::Error { ref fault } if fault.code == shamir_query_types::wire::WireFaultCode::CursorNotFound)
}

async fn open_cursor() -> (
    crate::db_handler::handler::ShamirDbHandler,
    shamir_connect::server::session::Session,
    shamir_query_types::wire::CursorId,
) {
    let handler = build_handler_with_rows(3, CursorLimitsCap::UNLIMITED).await;
    let session = alice_session();
    let cursor_id = match send(
        &handler,
        &session,
        create_cursor_req(
            &handler,
            shamir_query_builder::query::Query::with_repo("main", "items")
                .build()
                .expect("query builder"),
            1,
        )
        .await,
    )
    .await
    {
        DbResponse::CursorPage {
            cursor_id,
            has_more: true,
            ..
        } => cursor_id,
        other => panic!("expected open cursor, got {other:?}"),
    };
    let cursor = handler
        .cursor_registry()
        .get_owned(cursor_id.0, &session.session_id)
        .expect("cursor still registered after creation");
    assert_eq!(
        cursor.state().lock().await.offset,
        1,
        "create page advances the initial bookmark by one row"
    );
    (handler, session, cursor_id)
}

#[tokio::test]
async fn close_between_lookup_and_state_lock_rejects_fetch() {
    let (handler, session, cursor_id) = open_cursor().await;
    let cursor = handler
        .cursor_registry()
        .get_owned(cursor_id.0, &session.session_id)
        .expect("cursor exists");
    let reached = Arc::new(tokio::sync::Barrier::new(2));
    let resume = Arc::new(tokio::sync::Barrier::new(2));
    let handler =
        handler.with_fetch_before_state_lock_pause(Arc::clone(&reached), Arc::clone(&resume));
    let fetch_handler = handler.clone();
    let fetch_session = alice_session();
    let fetch = tokio::spawn(async move {
        send(
            &fetch_handler,
            &fetch_session,
            fetch_next(cursor_id, Some(1)),
        )
        .await
    });
    let fetch_reached = tokio::time::timeout(CALL_TIMEOUT, reached.wait()).await;
    if fetch_reached.is_err() {
        fetch.abort();
        panic!("fetch lookup seam did not fire before deadline");
    }
    let close_response = tokio::time::timeout(
        CALL_TIMEOUT,
        send(&handler, &session, cancel_cursor(cursor_id)),
    )
    .await;
    let resume_result = tokio::time::timeout(CALL_TIMEOUT, resume.wait()).await;
    let fetch_result = tokio::time::timeout(CALL_TIMEOUT, fetch).await;
    assert!(resume_result.is_ok(), "fetch seam released within deadline");
    assert!(matches!(
        close_response,
        Ok(DbResponse::CursorClosed { .. })
    ));
    let result = fetch_result
        .expect("fetch completes within deadline")
        .expect("fetch task");
    assert!(
        result_is_not_page(result),
        "close must reject a fetch that already held a cursor Arc after registry removal"
    );
    assert_eq!(cursor.state().lock().await.offset, 1);
    assert!(handler.cursor_registry().is_empty());
}

#[tokio::test]
async fn close_waits_for_page_state_lock_and_removes_once() {
    let (handler, session, cursor_id) = open_cursor().await;
    let registry = handler.cursor_registry();
    assert_eq!(registry.open_count_for_session(&session.session_id), 1);
    let cursor = registry
        .get_owned(cursor_id.0, &session.session_id)
        .expect("cursor exists");
    let state = cursor.state().lock().await;
    let close_handler = handler.clone();
    let close = tokio::spawn(async move {
        send(&close_handler, &alice_session(), cancel_cursor(cursor_id)).await
    });
    tokio::time::timeout(CALL_TIMEOUT, async {
        while !cursor.is_terminal() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("close claims terminal flag while waiting for page lock");
    assert!(
        !close.is_finished(),
        "close must wait for the held page lock"
    );
    assert_eq!(registry.len(), 1);
    drop(state);
    assert!(matches!(
        tokio::time::timeout(CALL_TIMEOUT, close)
            .await
            .expect("close joins")
            .expect("close task"),
        DbResponse::CursorClosed { .. }
    ));
    assert_eq!(registry.len(), 0);
    assert_eq!(registry.open_count_for_session(&session.session_id), 0);
    assert!(matches!(
        tokio::time::timeout(CALL_TIMEOUT, send(&handler, &session, fetch_next(cursor_id, Some(1))))
            .await.expect("follow-up fetch completes"),
        DbResponse::Error { ref fault } if fault.code == shamir_query_types::wire::WireFaultCode::CursorNotFound
    ));
    assert_eq!(
        cursor.terminal_cleanup_count(),
        1,
        "only the winning close attempts registry cleanup"
    );
}

/// Holds the winning owner close before cleanup and proves the second request loses terminal arbitration.
#[tokio::test]
async fn concurrent_double_close_has_one_cleanup_and_observes_the_loser() {
    let (handler, session, cursor_id) = open_cursor().await;
    let registry = handler.cursor_registry();
    let cursor = registry
        .get_owned(cursor_id.0, &session.session_id)
        .expect("cursor exists");
    let reached = Arc::new(tokio::sync::Barrier::new(2));
    let resume = Arc::new(tokio::sync::Barrier::new(2));
    let handler =
        handler.with_cursor_remove_pause(cursor_id.0, Arc::clone(&reached), Arc::clone(&resume));
    let winner_handler = handler.clone();
    let winner = tokio::spawn(async move {
        send(&winner_handler, &alice_session(), cancel_cursor(cursor_id)).await
    });

    let reached_result = tokio::time::timeout(CALL_TIMEOUT, reached.wait()).await;
    assert!(
        reached_result.is_ok(),
        "winning close reaches its gate within the absolute deadline"
    );

    // Round 1 could pass with sequential idempotent replies and a no-op second
    // removal. This pauses the winning closer before cleanup, waits until the
    // contender has reached the failed terminal claim, then releases the winner.
    let contender_handler = handler.clone();
    let contender_cursor = Arc::clone(&cursor);
    let contender = tokio::spawn(async move {
        let response = send(
            &contender_handler,
            &alice_session(),
            cancel_cursor(cursor_id),
        )
        .await;
        (response, contender_cursor.terminal_close_losers())
    });
    let contender_observed = tokio::time::timeout(CALL_TIMEOUT, async {
        while cursor.terminal_close_losers() == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .is_ok();
    let contender_response = tokio::time::timeout(CALL_TIMEOUT, contender).await;
    let contender_response = match contender_response {
        Ok(Ok((response, losers_after_reply))) => {
            assert_eq!(
                losers_after_reply, 1,
                "contender completed after observing the winner"
            );
            Some(response)
        }
        Ok(Err(_)) | Err(_) => None,
    };

    // Always free the winner's gate before making assertions about the loser.
    let resume_result = tokio::time::timeout(CALL_TIMEOUT, resume.wait()).await;
    let winner_response = tokio::time::timeout(CALL_TIMEOUT, winner).await;
    assert!(
        resume_result.is_ok(),
        "winner gate must release within deadline"
    );
    assert!(matches!(
        winner_response
            .expect("winner completes")
            .expect("winner task"),
        DbResponse::CursorClosed { .. }
    ));
    assert!(
        contender_observed,
        "the contender must reach the terminal claim"
    );
    assert!(matches!(
        contender_response,
        Some(DbResponse::CursorClosed { .. })
    ));
    // The increment is inside the one cleanup path, not a count of idempotent replies.
    assert_eq!(
        cursor.terminal_cleanup_count(),
        1,
        "only one request reaches cleanup"
    );
    assert_eq!(cursor.terminal_close_losers(), 1);
    assert_eq!(registry.len(), 0);
    assert_eq!(registry.open_count_for_session(&session.session_id), 0);
}

#[tokio::test]
async fn owner_close_claimed_after_nonfinal_page_build_prevents_publication() {
    let (handler, session, cursor_id) = open_cursor().await;
    let cursor = handler
        .cursor_registry()
        .get_owned(cursor_id.0, &session.session_id)
        .expect("cursor exists");
    let before_race_offset = cursor.state().lock().await.offset;
    let reached = Arc::new(tokio::sync::Barrier::new(2));
    let resume = Arc::new(tokio::sync::Barrier::new(2));
    let handler =
        handler.with_fetch_before_publish_pause(Arc::clone(&reached), Arc::clone(&resume));
    let fetch_handler = handler.clone();
    let fetch = tokio::spawn(async move {
        send(&fetch_handler, &session, fetch_next(cursor_id, Some(1))).await
    });
    let fetch_page_built = tokio::time::timeout(CALL_TIMEOUT, reached.wait())
        .await
        .is_ok();
    if !fetch_page_built {
        fetch.abort();
        panic!("non-final fetch did not reach page publication gate");
    }
    let close_handler = handler.clone();
    let close = tokio::spawn(async move {
        send(&close_handler, &alice_session(), cancel_cursor(cursor_id)).await
    });
    let terminal_claimed = tokio::time::timeout(CALL_TIMEOUT, async {
        while !cursor.is_terminal() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .is_ok();
    let resume_result = tokio::time::timeout(CALL_TIMEOUT, resume.wait()).await;
    let fetch_result = tokio::time::timeout(CALL_TIMEOUT, fetch).await;
    let fetch_response = match fetch_result {
        Ok(Ok(response)) => Some(response),
        Ok(Err(_)) | Err(_) => None,
    };
    let close_result = tokio::time::timeout(CALL_TIMEOUT, close).await;
    let cursor_cleanup_count = cursor.terminal_cleanup_count();
    assert!(
        terminal_claimed,
        "owner close must claim terminal before waiting for state"
    );
    assert!(
        resume_result.is_ok(),
        "fetch gate must resume within deadline"
    );
    assert!(matches!(
        fetch_response,
        Some(DbResponse::Error { ref fault }) if fault.code == shamir_query_types::wire::WireFaultCode::CursorNotFound
    ));
    assert!(matches!(
        close_result.expect("close completes").expect("close task"),
        DbResponse::CursorClosed { .. }
    ));
    let bookmark = cursor.state().lock().await.offset;
    assert_eq!(
        bookmark, before_race_offset,
        "losing fetch must leave the create-page bookmark unchanged"
    );
    assert_eq!(
        cursor_cleanup_count, 1,
        "owner close performs one terminal cleanup"
    );
    assert_eq!(
        cursor.terminal_close_losers(),
        0,
        "no competing close was issued"
    );
    assert_eq!(handler.cursor_registry().len(), 0);
}

#[tokio::test]
async fn admin_close_claimed_after_nonfinal_page_build_prevents_publication() {
    let (handler, session, cursor_id) = open_cursor().await;
    let cursor = handler
        .cursor_registry()
        .get_owned(cursor_id.0, &session.session_id)
        .expect("cursor exists");
    let before_race_offset = cursor.state().lock().await.offset;
    let reached = Arc::new(tokio::sync::Barrier::new(2));
    let resume = Arc::new(tokio::sync::Barrier::new(2));
    let handler =
        handler.with_fetch_before_publish_pause(Arc::clone(&reached), Arc::clone(&resume));
    let fetch_handler = handler.clone();
    let fetch_session = alice_session();
    let fetch = tokio::spawn(async move {
        send(
            &fetch_handler,
            &fetch_session,
            fetch_next(cursor_id, Some(1)),
        )
        .await
    });
    let fetch_page_built = tokio::time::timeout(CALL_TIMEOUT, reached.wait())
        .await
        .is_ok();
    if !fetch_page_built {
        fetch.abort();
        panic!("non-final fetch did not reach page publication gate");
    }
    let admin_handler = handler.clone();
    let admin_session = {
        let mut session = Session::new(
            [0xCD; 16],
            "admin".into(),
            SessionPermissions::new(true, false, Vec::new()),
            TransportKind::Tcp,
            BindingMode::TlsExporter,
            [0; 32],
            1_000,
        );
        session.session_id = [0xFE; 32];
        session
    };
    let admin = tokio::spawn(async move {
        admin_handler
            .cancel_cursor_admin(&admin_session, cursor_id)
            .await
    });
    let terminal_claimed = tokio::time::timeout(CALL_TIMEOUT, async {
        while !cursor.is_terminal() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .is_ok();
    let resume_result = tokio::time::timeout(CALL_TIMEOUT, resume.wait()).await;
    let fetch_result = tokio::time::timeout(CALL_TIMEOUT, fetch).await;
    let fetch_response = match fetch_result {
        Ok(Ok(response)) => Some(response),
        Ok(Err(_)) | Err(_) => None,
    };
    let admin_result = tokio::time::timeout(CALL_TIMEOUT, admin).await;
    let admin_reply = match admin_result {
        Ok(Ok(response)) => Some(response),
        Ok(Err(_)) | Err(_) => None,
    };
    // The fetch seam is released and both workers are joined before checking
    // any oracle, even if the admin claim took longer than its deadline.
    let admin_cleanup_count = cursor.terminal_cleanup_count();
    // Broken round 1's admin path removed the activity identity directly,
    // without terminal claim or state arbitration; the fetch still held a
    // cursor Arc, so this gated page would be returned and advance offset.
    assert!(
        terminal_claimed,
        "admin cancel must claim terminal before waiting for state"
    );
    assert!(
        resume_result.is_ok(),
        "fetch gate must resume within deadline"
    );
    assert!(matches!(
        fetch_response,
        Some(DbResponse::Error { ref fault }) if fault.code == shamir_query_types::wire::WireFaultCode::CursorNotFound
    ));
    assert!(matches!(
        admin_reply,
        Some(DbResponse::CancelOutcome {
            outcome: shamir_query_types::admin::activity::CancelOutcome::Cancelled
        })
    ));
    let bookmark = cursor.state().lock().await.offset;
    assert_eq!(
        bookmark, before_race_offset,
        "losing fetch must leave the create-page bookmark unchanged"
    );
    assert_eq!(
        admin_cleanup_count, 1,
        "admin cancel reaches terminal cleanup exactly once"
    );
    assert_eq!(
        cursor.terminal_close_losers(),
        0,
        "no competing close was issued"
    );
    assert_eq!(handler.cursor_registry().len(), 0);
}
