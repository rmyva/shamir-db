//! Quarantine of a REPLICATED repository must fail closed for the whole
//! cursor lifecycle: refused creates, pre-quarantine cursors refusing on
//! FetchNext, and healthy/non-replicated repos unaffected.

use shamir_db::access::Actor;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl::{repl_scope, replication_profile, subscription};
use shamir_query_types::admin::{ReplDirection, ReplMode};
use shamir_query_types::read::ReadQuery;
use shamir_query_types::wire::DbResponse;

use super::common::*;

/// (a) CreateCursor over a quarantined repo is refused with wire code
/// `resync_required` — no cursor is ever created.
#[tokio::test]
async fn create_cursor_refused_while_repo_quarantined() {
    let handler = build_handler().await;
    let session = alice_session();
    quarantine(&handler, "sub", "prof", "main").await;

    let query = ReadQuery::with_repo("main", "items");
    let resp = send(
        &handler,
        &session,
        create_cursor_req(&handler, query, 2).await,
    )
    .await;
    expect_resync_required(resp, "CreateCursor over quarantined repo");
}

/// (b) A cursor created over a healthy repo (first page succeeds) fails
/// closed on the next FetchNext once the repo is quarantined mid-scroll.
#[tokio::test]
async fn fetch_next_fails_closed_for_cursor_created_before_quarantine() {
    let handler = build_handler().await;
    let session = alice_session();

    let query = ReadQuery::with_repo("main", "items");
    let resp = send(
        &handler,
        &session,
        create_cursor_req(&handler, query, 1).await,
    )
    .await;
    let cursor_id = expect_first_page(resp);

    quarantine(&handler, "sub", "prof", "main").await;

    let resp = send(&handler, &session, fetch_next_req(cursor_id, 1)).await;
    expect_resync_required(resp, "FetchNext after mid-scroll quarantine");
}

/// (c) Cursors over a healthy (actively-subscribed, not quarantined) repo
/// and over a repo with no covering subscription keep working while `main`
/// is quarantined — the gate is per-repo, not per-db.
#[tokio::test]
async fn cursor_reads_healthy_and_non_replicated_repos_unaffected() {
    let handler = build_handler().await;
    let session = alice_session();
    quarantine(&handler, "sub", "prof", "main").await;
    // `side`: replication profile + ACTIVE subscription, never quarantined.
    let mut b = Batch::new();
    b.id(3);
    b.op(
        "profile",
        replication_profile("side_prof").stream(
            repl_scope("app").repo("side").build(),
            ReplDirection::Pull,
            ReplMode::ReadOnly,
        ),
    );
    b.op(
        "sub",
        subscription("side_sub", "tcp://peer:9000", "pub", "side_prof"),
    );
    handler
        .db()
        .execute_as(Actor::System, "app", &b.build())
        .await
        .expect("admin replication batch must succeed");

    let resp = send(
        &handler,
        &session,
        create_cursor_req(&handler, ReadQuery::with_repo("side", "items"), 1).await,
    )
    .await;
    let cursor_id = expect_first_page(resp);
    let resp = send(&handler, &session, fetch_next_req(cursor_id, 1)).await;
    assert!(
        matches!(resp, DbResponse::CursorPage { .. }),
        "healthy subscribed repo stays cursor-readable: {resp:?}"
    );

    let resp = send(
        &handler,
        &session,
        create_cursor_req(&handler, ReadQuery::with_repo("other", "items"), 1).await,
    )
    .await;
    assert!(
        matches!(resp, DbResponse::CursorPage { .. }),
        "non-replicated repo stays cursor-readable: {resp:?}"
    );
}
