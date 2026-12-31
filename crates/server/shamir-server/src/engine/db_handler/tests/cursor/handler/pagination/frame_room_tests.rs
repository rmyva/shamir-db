//! A page without room in one frame of the connection is refused, and the
//! cursor stays where it was.

use shamir_query_types::wire::{DbResponse, WireFaultCode};
use shamir_sync::connection::with_reply_room;

use crate::db_handler::config::CursorLimitsCap;

use super::super::common::*;

/// Room for a few of the short rows, not for fifty.
const ROOM: usize = 1024;

fn assert_page_too_large(response: DbResponse) {
    match response {
        DbResponse::Error { fault } => assert_eq!(fault.code, WireFaultCode::CursorPageTooLarge),
        other => panic!("expected a refused page, got {other:?}"),
    }
}

#[tokio::test]
async fn a_page_without_room_leaves_the_cursor_in_place() {
    let handler = build_handler_with_rows(60, CursorLimitsCap::UNLIMITED).await;
    let session = alice_session();
    let field = field_ids(&handler, &["v"]).await.remove(0);
    let query = ordered_query(&handler, &["v"]).await;
    let create = create_cursor_req(&handler, query, 2).await;
    let cursor_id = match send(&handler, &session, create).await {
        DbResponse::CursorPage { cursor_id, .. } => cursor_id,
        other => panic!("expected the first page, got {other:?}"),
    };

    let long = with_reply_room(
        ROOM,
        send(&handler, &session, fetch_next_req(cursor_id, 50)),
    );
    assert_page_too_large(long.await);

    let short = with_reply_room(ROOM, send(&handler, &session, fetch_next_req(cursor_id, 3)));
    match short.await {
        DbResponse::CursorPage { page, has_more, .. } => {
            let rows: Vec<_> = page
                .records
                .iter()
                .map(|record| record_i64(record, field))
                .collect();
            assert_eq!(rows, [Some(2), Some(3), Some(4)], "no row is skipped");
            assert!(has_more);
        }
        other => panic!("expected the smaller page, got {other:?}"),
    }
}

#[tokio::test]
async fn a_first_page_without_room_opens_no_cursor() {
    let handler = build_handler_with_rows(60, CursorLimitsCap::UNLIMITED).await;
    let session = alice_session();
    let query = ordered_query(&handler, &["v"]).await;
    let create = create_cursor_req(&handler, query, 50).await;
    assert_page_too_large(with_reply_room(ROOM, send(&handler, &session, create)).await);
    assert!(handler.cursor_registry().is_empty());
}
