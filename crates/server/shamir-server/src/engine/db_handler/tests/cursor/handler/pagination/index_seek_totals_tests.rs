//! Cursor totals across page strategies and page-size changes.

use shamir_query_types::wire::DbResponse;

use crate::cursor_registry::PaginationMode;
use crate::db_handler::config::CursorLimitsCap;

use super::super::common::*;
use super::super::lifecycle::index_seek_tests::build_handler_with_sorted_index_scores;

#[tokio::test]
async fn index_seek_count_total_survives_page_size_changes() {
    let handler = build_handler_with_sorted_index_scores(
        &[0, 10, 20, 30, 40, 50],
        CursorLimitsCap::UNLIMITED,
    )
    .await;
    let session = alice_session();
    let query = ordered_query(&handler, &["score"]).await.count_total(true);
    let first = send(
        &handler,
        &session,
        create_cursor_req(&handler, query, 2).await,
    )
    .await;
    let (cursor_id, first_info) = match first {
        DbResponse::CursorPage {
            cursor_id,
            page,
            has_more,
        } => {
            assert!(has_more);
            assert!(
                !page
                    .stats
                    .as_ref()
                    .and_then(|stats| stats.index_used.as_deref())
                    .is_some_and(|index| index.ends_with("_asof_keyset")),
                "the count-total first page uses its combined count/read, not the seek arm"
            );
            (cursor_id, page.pagination.expect("pagination info"))
        }
        other => panic!("expected CursorPage, got {other:?}"),
    };
    assert_eq!(
        pinned_mode(&handler, cursor_id, &ALICE_SID),
        PaginationMode::IndexSeek,
        "count_total must not hide IndexSeek eligibility"
    );
    assert_eq!(first_info.total_count, Some(6));
    assert_eq!(first_info.total_pages, Some(3));
    assert_eq!(first_info.page_size, Some(2));

    let second = send(&handler, &session, fetch_next_req(cursor_id, 3)).await;
    match second {
        DbResponse::CursorPage { page, has_more, .. } => {
            assert!(has_more);
            assert_eq!(page.records.len(), 3);
            assert!(
                page.stats
                    .as_ref()
                    .and_then(|stats| stats.index_used.as_deref())
                    .is_some_and(|index| index.ends_with("_asof_keyset")),
                "page two must execute through the AsOf IndexSeek arm"
            );
            let info = page.pagination.expect("pagination info");
            assert_eq!(info.total_count, Some(6));
            assert_eq!(info.total_pages, Some(2));
            assert_eq!(info.page_size, Some(3));
            assert!(info.has_prev && info.has_next);
            assert_eq!(
                pinned_mode(&handler, cursor_id, &ALICE_SID),
                PaginationMode::IndexSeek
            );
        }
        other => panic!("expected CursorPage, got {other:?}"),
    }

    let last = send(&handler, &session, fetch_next_req(cursor_id, 1)).await;
    match last {
        DbResponse::CursorPage { page, has_more, .. } => {
            assert!(!has_more);
            assert_eq!(page.records.len(), 1);
            let info = page.pagination.expect("pagination info");
            assert_eq!(info.total_count, Some(6));
            assert_eq!(info.total_pages, Some(6));
            assert_eq!(info.page_size, Some(1));
            assert!(
                page.stats
                    .as_ref()
                    .and_then(|stats| stats.index_used.as_deref())
                    .is_some_and(|index| index.ends_with("_asof_keyset")),
                "final cursor page must retain the indexed seek path"
            );
            assert!(info.has_prev);
            assert!(!info.has_next);
        }
        other => panic!("expected CursorPage, got {other:?}"),
    }
}

#[tokio::test]
async fn index_seek_count_total_changed_page_size_exact_multiple_has_no_empty_page() {
    let handler = build_handler_with_sorted_index_scores(
        &[0, 10, 20, 30, 40, 50],
        CursorLimitsCap::UNLIMITED,
    )
    .await;
    let session = alice_session();
    let query = ordered_query(&handler, &["score"]).await.count_total(true);
    let (cursor_id, has_more) = match send(
        &handler,
        &session,
        create_cursor_req(&handler, query, 2).await,
    )
    .await
    {
        DbResponse::CursorPage {
            cursor_id,
            page,
            has_more,
        } => {
            assert!(has_more);
            assert!(
                !page
                    .stats
                    .as_ref()
                    .and_then(|stats| stats.index_used.as_deref())
                    .is_some_and(|index| index.ends_with("_asof_keyset")),
                "the count-total first page uses its combined count/read, not the seek arm"
            );
            let info = page.pagination.expect("pagination info");
            assert_eq!(info.total_count, Some(6));
            assert_eq!(info.total_pages, Some(3));
            assert_eq!(info.page_size, Some(2));
            (cursor_id, has_more)
        }
        other => panic!("expected CursorPage, got {other:?}"),
    };
    assert!(has_more);
    assert_eq!(
        pinned_mode(&handler, cursor_id, &ALICE_SID),
        PaginationMode::IndexSeek,
        "count_total must not hide IndexSeek eligibility"
    );

    match send(&handler, &session, fetch_next_req(cursor_id, 4)).await {
        DbResponse::CursorPage { page, has_more, .. } => {
            assert_eq!(page.records.len(), 4);
            assert!(
                page.stats
                    .as_ref()
                    .and_then(|stats| stats.index_used.as_deref())
                    .is_some_and(|index| index.ends_with("_asof_keyset")),
                "last page must execute through the AsOf IndexSeek arm"
            );
            assert!(
                !has_more,
                "an exact multiple must not advertise an empty page"
            );
            let info = page.pagination.expect("pagination info");
            assert_eq!(info.total_count, Some(6));
            assert_eq!(info.total_pages, Some(2));
            assert_eq!(info.page_size, Some(4));
            assert!(info.has_prev);
            assert!(!info.has_next);
        }
        other => panic!("expected CursorPage, got {other:?}"),
    }
}

#[tokio::test]
async fn empty_index_seek_count_total_reports_zero_without_a_cursor() {
    let handler = build_handler_with_sorted_index_scores(&[], CursorLimitsCap::UNLIMITED).await;
    let session = alice_session();
    let query = ordered_query(&handler, &["score"]).await.count_total(true);
    match send(
        &handler,
        &session,
        create_cursor_req(&handler, query, 2).await,
    )
    .await
    {
        DbResponse::CursorPage { page, has_more, .. } => {
            assert!(!has_more);
            assert!(page.records.is_empty());
            let info = page.pagination.expect("pagination info");
            assert_eq!(info.total_count, Some(0));
            assert_eq!(info.total_pages, Some(0));
            assert_eq!(info.page_size, Some(2));
        }
        other => panic!("expected CursorPage, got {other:?}"),
    }
    assert_eq!(handler.cursor_registry().len(), 0);
}
