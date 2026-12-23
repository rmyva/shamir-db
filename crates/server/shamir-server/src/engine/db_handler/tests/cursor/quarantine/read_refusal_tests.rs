//! READ-refusal uniformity across the `GetRecord`, batch-read and
//! cursor-create paths: a closed table and an absent name must answer the
//! SAME typed refusal (no existence oracle).

use shamir_query_builder::wire::admin::get_record;
use shamir_query_types::read::{OpSlot, QueryRecord, ReadQuery};
use shamir_query_types::wire::{DbRequest, DbResponse};
use shamir_query_types::write::DVal;
use shamir_types::types::record_id::RecordId;

use super::common::*;

/// A quarantined repository must not bypass READ availability preflight:
/// for the same database-READ-authorized session, an absent table and an
/// existing table with Table Read closed both produce the fixed table
/// refusal before the quarantine gate can disclose the repository state.
#[tokio::test]
async fn quarantined_get_record_refusal_is_identical_for_closed_and_absent_tables() {
    let handler = build_uniformity_handler().await;
    // Preserve Database Read (and Store access); only the table's default
    // 0o700 ACL remains closed to bob.
    open_db_and_store_only(&handler, 0o777).await;
    quarantine(&handler, "sub", "prof", "main").await;
    let bob = bob_session();
    let key = RecordId([1u8; 16]);
    let inc = main_inc(&handler).await;

    let closed = error_pair_of(
        send_with_call_timeout(&handler, &bob, get_record("app", "main", "items", key, inc)).await,
        "GetRecord on the closed table in a quarantined repo",
    );
    let absent = error_pair_of(
        send_with_call_timeout(
            &handler,
            &bob,
            get_record("app", "main", ABSENT_TABLE, key, inc),
        )
        .await,
        "GetRecord on the absent table in a quarantined repo",
    );

    assert_eq!(
        closed, absent,
        "quarantine must not change READ availability parity"
    );
    // The flat WireFault carries no prose; the label pins the class.
    // A table miss lands on the dedicated `unknown_table` (40) code.
    assert_eq!(closed.0, "unknown_table");

    // Positive control: the table exists and the repository quarantine is
    // active; a reader with Table Read reaches the quarantine refusal.
    open_db_and_store_only(&handler, 0o777).await;
    chmod_items_table_to(&handler, 0o777).await;
    let quarantined = error_pair_of(
        send_with_call_timeout(
            &handler,
            &alice_session(),
            get_record("app", "main", "items", key, inc),
        )
        .await,
        "GetRecord on an open table in a quarantined repo",
    );
    assert_eq!(quarantined.0, "resync_required");
}

/// `GetRecord`: a closed table and an absent name must answer the SAME
/// code. WITHOUT the rule the closed table answers `access_denied` while
/// the absent name answers `unknown_table`, so both the equality and the
/// literal below fail.
#[tokio::test]
async fn get_record_refusal_is_identical_for_closed_and_absent_tables() {
    let handler = build_uniformity_handler().await;
    open_db_and_store_only(&handler, 0o777).await;
    let bob = bob_session();
    let key = RecordId([1u8; 16]);
    let inc = main_inc(&handler).await;

    let closed = error_pair_of(
        send_with_call_timeout(&handler, &bob, get_record("app", "main", "items", key, inc)).await,
        "GetRecord on the closed table",
    );
    let absent = error_pair_of(
        send_with_call_timeout(
            &handler,
            &bob,
            get_record("app", "main", ABSENT_TABLE, key, inc),
        )
        .await,
        "GetRecord on the absent table",
    );

    assert_eq!(
        closed, absent,
        "GetRecord must not reveal whether the table exists"
    );
    assert_eq!(closed.0, "unknown_table");
}

/// Batch read: a closed table and an absent name must answer the SAME code.
/// WITHOUT the rule the closed table is denied by `Authorized::authorize`
/// (`access_denied`) and the absent name fails `validate_tables` (the
/// legacy-mapped generic `query`), so the equality fails.
#[tokio::test]
async fn batch_read_refusal_is_identical_for_closed_and_absent_tables() {
    let handler = build_uniformity_handler().await;
    open_db_and_store_only(&handler, 0o777).await;
    let bob = bob_session();

    let closed = error_pair_of(
        send_with_call_timeout(&handler, &bob, batch_read_req(&handler, "items").await).await,
        "batch read of the closed table",
    );
    let absent = error_pair_of(
        send_with_call_timeout(&handler, &bob, batch_read_req(&handler, ABSENT_TABLE).await).await,
        "batch read of the absent table",
    );

    assert_eq!(
        closed, absent,
        "a batch read must not reveal whether the table exists"
    );
    assert_eq!(closed.0, "unknown_table");
}

/// Cursor create with invalid pagination: a closed table and an absent name
/// must answer the same fixed refusal before pagination validation can reveal
/// that the request reached target-dependent checks.
#[tokio::test]
async fn cursor_create_invalid_page_size_refusal_precedes_validation_for_closed_and_absent() {
    let handler = build_uniformity_handler().await;
    open_db_and_store_only(&handler, 0o777).await;
    let bob = bob_session();

    let closed = error_pair_of(
        send_with_call_timeout(
            &handler,
            &bob,
            create_cursor_req(&handler, ReadQuery::with_repo("main", "items"), 0).await,
        )
        .await,
        "cursor create on the closed table",
    );
    let absent = error_pair_of(
        send_with_call_timeout(
            &handler,
            &bob,
            create_cursor_req(&handler, ReadQuery::with_repo("main", ABSENT_TABLE), 0).await,
        )
        .await,
        "cursor create on the absent table",
    );

    assert_eq!(
        closed, absent,
        "cursor create must not reveal whether the table exists"
    );
    assert_eq!(closed.0, "unknown_table");
    assert_eq!(
        handler.cursor_registry().len(),
        0,
        "a refused cursor create must not register a cursor"
    );
}

/// Fetch-lifecycle PAIR: a Read revoked before `FetchNext` and the table
/// dropped before `FetchNext` must answer the SAME fixed refusal, BOTH must
/// leave the cursor registry empty, and an explicit close afterwards must
/// stay idempotent (`CursorClosed`).
#[tokio::test]
async fn fetch_refusal_is_identical_for_revoked_and_dropped_tables_and_retires_cursor() {
    let handler = build_uniformity_handler().await;
    seed_extra_items(&handler).await;
    let alice = alice_session();

    let revoked_cursor = expect_first_page(
        send_with_call_timeout(
            &handler,
            &alice,
            create_cursor_req(&handler, ReadQuery::with_repo("main", "items"), 1).await,
        )
        .await,
    );
    chmod_items_table_to(&handler, 0o000).await;
    let revoked = send_with_call_timeout(&handler, &alice, fetch_next_req(revoked_cursor, 1)).await;
    assert_eq!(
        handler.cursor_registry().len(),
        0,
        "a revoked Read on FetchNext must retire the cursor"
    );
    let closed = send_with_call_timeout(
        &handler,
        &alice,
        DbRequest::CancelCursor {
            cursor_id: revoked_cursor,
        },
    )
    .await;
    assert!(
        matches!(closed, DbResponse::CursorClosed { cursor_id } if cursor_id == revoked_cursor),
        "an explicit close after the refusal must stay idempotent"
    );

    chmod_items_table_to(&handler, 0o777).await;
    let dropped_cursor = expect_first_page(
        send_with_call_timeout(
            &handler,
            &alice,
            create_cursor_req(&handler, ReadQuery::with_repo("main", "items"), 1).await,
        )
        .await,
    );
    drop_items_table(&handler).await;
    let dropped = send_with_call_timeout(&handler, &alice, fetch_next_req(dropped_cursor, 1)).await;
    assert_eq!(
        handler.cursor_registry().len(),
        0,
        "a table miss on FetchNext must retire the cursor"
    );
    let closed = send_with_call_timeout(
        &handler,
        &alice,
        DbRequest::CancelCursor {
            cursor_id: dropped_cursor,
        },
    )
    .await;
    assert!(
        matches!(closed, DbResponse::CursorClosed { cursor_id } if cursor_id == dropped_cursor),
        "an explicit close after the table miss must stay idempotent"
    );

    let revoked = error_pair_of(revoked, "FetchNext after a revoked Read");
    let dropped = error_pair_of(dropped, "FetchNext after the table is dropped");
    assert_eq!(
        revoked, dropped,
        "a revoked Read and a table miss must be the same refusal"
    );
    assert_eq!(revoked.0, "unknown_table");
}

/// Control: the seed row actually EXISTS and the closed table really is the
/// one bob may not read — a positive read by the owner returns it, so the
/// three equality tests above cannot pass vacuously on a missing fixture
/// table.
#[tokio::test]
async fn owner_control_reads_the_seeded_row() {
    let handler = build_uniformity_handler().await;
    let alice = alice_session();

    let resp =
        send_with_call_timeout(&handler, &alice, batch_read_req(&handler, "items").await).await;
    match resp {
        DbResponse::Batch { response } => {
            let result = response
                .results
                .get(&OpSlot(0))
                .expect("read op slot returned");
            assert_eq!(result.records.len(), 1, "the seeded row must be readable");
            // Numeric batch read rows are ID-keyed Full bodies (wire tag 22).
            assert!(matches!(
                result.records[0],
                QueryRecord::Full(DVal::Map(_), _)
            ));
        }
        other => panic!("expected the owner's Batch response, got {other:?}"),
    }
}
