//! What a cursor page says about itself in `QueryResult::pagination`: the page
//! the client asked for, not the read behind it.

use shamir_query_types::read::{PaginationInfo, ReadQuery};
use shamir_query_types::wire::DbResponse;

use crate::cursor_registry::PaginationMode;
use crate::db_handler::config::CursorLimitsCap;
use crate::db_handler::handler::ShamirDbHandler;

use super::super::common::*;

/// The page information of all pages of `query`, two rows each.
async fn infos(
    handler: &ShamirDbHandler,
    query: ReadQuery,
    mode: PaginationMode,
) -> Vec<PaginationInfo> {
    let session = alice_session();
    let mut infos = Vec::new();
    let mut request = create_cursor_req(handler, query, 2).await;
    loop {
        let DbResponse::CursorPage {
            cursor_id,
            page,
            has_more,
        } = send(handler, &session, request).await
        else {
            panic!("expected CursorPage");
        };
        infos.push(
            page.pagination
                .expect("a limited read has page information"),
        );
        if !has_more {
            return infos;
        }
        assert_eq!(pinned_mode(handler, cursor_id, &ALICE_SID), mode);
        request = fetch_next_default_req(cursor_id);
    }
}

fn expected(has_prev: bool, has_next: bool, total: Option<u64>) -> PaginationInfo {
    PaginationInfo {
        total_count: total,
        total_pages: total.map(|rows| rows.div_ceil(2)),
        current_page: None,
        page_size: Some(2),
        has_next,
        has_prev,
    }
}

#[tokio::test]
async fn a_page_reports_the_size_that_was_asked_for() {
    let handler = build_handler_with_rows(5, CursorLimitsCap::UNLIMITED).await;

    let infos = infos(&handler, ReadQuery::new("items"), PaginationMode::Offset).await;

    assert_eq!(
        infos,
        [
            expected(false, true, None),
            expected(true, true, None),
            expected(true, false, None),
        ]
    );
}

/// Four rows of five are at or behind the bookmark of the second page: its own
/// count would be too small.
#[tokio::test]
async fn every_page_reports_the_total_of_the_whole_query() {
    let handler = build_handler_with_scores(&[1, 2, 3, 4, 5], CursorLimitsCap::UNLIMITED).await;

    for (fields, mode) in [
        (["score"].as_slice(), PaginationMode::Keyset),
        (["score", "seq"].as_slice(), PaginationMode::Offset),
    ] {
        let query = ordered_query(&handler, fields).await.count_total(true);

        let infos = infos(&handler, query, mode).await;

        assert_eq!(
            infos,
            [
                expected(false, true, Some(5)),
                expected(true, true, Some(5)),
                expected(true, false, Some(5)),
            ],
            "{mode:?}"
        );
    }
}
