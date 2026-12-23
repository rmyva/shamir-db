//! A database dropped mid-scroll leaves no table ACL behind.

use shamir_db::access::{principal64, Actor};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl::chmod;
use shamir_query_types::admin::ResourceRef;
use shamir_query_types::wire::DbResponse;

use crate::db_handler::config::CursorLimitsCap;

use super::super::common::*;

/// DROP removes every catalogue row of the database, its table ACLs included,
/// so a later `FetchNext` passes the authorize step (absent rows are open) and
/// ends at the missing parent: `unknown_db`, never a row.
#[tokio::test]
async fn fetch_next_after_db_dropped_mid_scroll_surfaces_unknown_db() {
    let handler = build_handler_with_rows(5, CursorLimitsCap::UNLIMITED).await;
    let bob = other_session();

    // Bob needs Execute on every ancestor (db/store/table) to CREATE the
    // cursor at all -- open all three first (same setup
    // `fetch_next_denies_after_permission_revoked_mid_scroll` uses), then
    // narrow the table back down below before the db itself is dropped.
    open_app_main_items(&handler, 0o777).await;

    let query = ordered_query(&handler, &["v"]).await;
    let resp = send(&handler, &bob, create_cursor_req(&handler, query, 2).await).await;
    let cursor_id = match resp {
        DbResponse::CursorPage { cursor_id, .. } => cursor_id,
        other => panic!("expected CursorPage once opened, got {other:?}"),
    };

    // Close the table to its owner before the drop: that ACL goes with it.
    let alice_owner = Actor::User(principal64([0xAB; 16]));
    let resource = ResourceRef::Table {
        table: ["app".into(), "main".into(), "items".into()],
    };
    let mut close_batch = Batch::new();
    close_batch.chmod(
        "close",
        chmod(resource, 0o700)
            .hmac("direct-db-test")
            .build()
            .expect("build chmod"),
    );
    handler
        .db()
        .execute_as(alice_owner, "app", &close_batch.build())
        .await
        .expect("owner chmod back to 0o700 must succeed");

    let removed = handler.db().remove_db("app").await.unwrap();
    assert!(removed, "sanity: the db must have actually been removed");

    let row = handler
        .db()
        .system_store()
        .load_table_record("app", "main", "items")
        .await
        .unwrap();
    assert!(row.is_none(), "DROP removes the table's catalogue row");

    let resp = send(&handler, &bob, fetch_next_req(cursor_id, 2)).await;
    match resp {
        DbResponse::Error { fault } => {
            let (code, _) = crate::db_handler::db_fault_parts(&fault);
            assert_eq!(code, "unknown_db", "the database is gone");
        }
        other => panic!("expected unknown_db for a db dropped mid-scroll, got {other:?}"),
    }
}
