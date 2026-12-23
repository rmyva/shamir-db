use std::rc::Rc;

use futures::StreamExt;
use shamir_client::builder::batch::Batch;
use shamir_client::builder::dict::Detached;
use shamir_client::builder::doc;
use shamir_client::builder::val::lit_u64;
use shamir_client::builder::write::{delete, insert, update};
use shamir_client::builder::Query;
use shamir_client::Client;
use shamir_query_types::batch::TransactionStatus;
use shamir_query_types::read::{OpSlot, OutputSlot, QueryRecord, ScopeTable};
use shamir_query_types::wire::WireFaultCode;
use shamir_query_types::write::DVal;
use shamir_test_diag::FlakeGuard;
use shamir_types::types::value::QueryValue;

use crate::common::{boot, create_db_and_items, options, repo_field_dict};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wire_matrix_public_client_crud_and_typed_values() {
    let guard = FlakeGuard::new("A5 public Rust client wire matrix");
    let matrix = boot().await;
    guard.mark("stock server booted");
    let client = Client::connect_plain(options(matrix.plain))
        .await
        .expect("public numeric client connects to stock server");
    client.ping().await.expect("typed Pong");
    guard.mark("typed ping passed");

    let db = "a5_wire_matrix";
    create_db_and_items(&client, db).await;
    let dict = repo_field_dict(&client, db, "main", &["sku", "marker", "wide", "payload"]).await;
    let mut insert_row = Batch::new();
    insert_row.id(1);
    insert_row
        .try_insert(
            "put",
            insert("items").row(
                doc! {
                    "sku" => "a5-row",
                    "marker" => "seeded",
                    "payload" => QueryValue::Bin(vec![0x00, 0x7f, 0xff]),
                }
                // DVal::Uint is reserved for values above i64::MAX (§B).
                .set_dval("wide", DVal::Uint(u64::MAX)),
            ),
            dict.as_ref(),
        )
        .expect("insert build");
    client
        .execute(db, insert_row.build())
        .await
        .expect("builder insert succeeds");

    let mut read = Batch::new();
    read.id(2);
    read.try_query(
        "selected",
        Query::from("items")
            .with_scope(dict.clone())
            .where_eq("marker", "seeded")
            .select(["sku", "marker", "wide", "payload"]),
    )
    .expect("query build");
    let read = read.build();
    let response = client
        .execute(db, read.clone())
        .await
        .expect("filtered projected read succeeds");
    let records = &response.results[&OpSlot(0)].records;
    assert_eq!(records.len(), 1, "filter selects the seeded row");
    let QueryRecord::Projection(slots, record_id) = &records[0] else {
        panic!(
            "filtered projected read returns a slot-keyed numeric Projection row, got {:?}",
            records[0]
        );
    };
    assert!(
        record_id.is_some(),
        "projection row carries its source record id"
    );
    assert_eq!(
        slots.get(&OutputSlot(0)),
        Some(&DVal::String("a5-row".to_owned())),
        "select slot 0 is the projected 'sku'"
    );
    assert_eq!(
        slots.get(&OutputSlot(1)),
        Some(&DVal::String("seeded".to_owned())),
        "select slot 1 is the projected 'marker'"
    );
    assert_eq!(
        slots.get(&OutputSlot(2)),
        Some(&DVal::Uint(u64::MAX)),
        "unsigned big values travel as DVal::Uint in the numeric projection"
    );
    assert!(
        matches!(
            slots.get(&OutputSlot(3)),
            Some(DVal::Binary(bytes)) if bytes.as_slice() == [0x00, 0x7f, 0xff]
        ),
        "select slot 3 is the projected binary 'payload'"
    );
    // The same read as the application sees it: keyed by names, plus `_id`.
    let named = client
        .execute_with_touch(db, read)
        .await
        .expect("named projected read succeeds");
    let rows = &named.results[&OpSlot(0)].records;
    assert_eq!(rows.len(), 1, "filter selects the seeded row");
    let QueryRecord::Direct(row @ QueryValue::Map(fields)) = &rows[0] else {
        panic!(
            "named read returns a name-keyed Direct row, got {:?}",
            rows[0]
        );
    };
    assert_eq!(fields.len(), 5, "`_id` and the four columns: {row:?}");
    assert_eq!(
        row.get("_id").and_then(QueryValue::as_str),
        record_id.map(|id| id.to_string()).as_deref(),
        "`_id` is the source record id"
    );
    assert_eq!(row.get("sku"), Some(&QueryValue::Str("a5-row".to_owned())));
    assert_eq!(
        row.get("marker"),
        Some(&QueryValue::Str("seeded".to_owned()))
    );
    assert_eq!(row.get("wide"), Some(&QueryValue::from(u64::MAX)));
    assert_eq!(
        row.get("payload"),
        Some(&QueryValue::Bin(vec![0x00, 0x7f, 0xff]))
    );
    let mut big_read = Batch::new();
    big_read.id(3);
    big_read
        .try_query(
            "exact",
            Query::from("items")
                .with_scope(dict.clone())
                .where_eq("wide", lit_u64(u64::MAX)),
        )
        .expect("query build");
    let exact = client
        .execute_with_touch(db, big_read.build())
        .await
        .expect("u64 max filter");
    assert_eq!(exact.results[&OpSlot(0)].records.len(), 1);

    let scope = scope_table(&client, db, "main");
    let mut cursor = client.stream_cursor(
        db,
        Query::from("items").build().expect("query build"),
        1,
        vec![scope],
    );
    let cursor_row = cursor
        .next()
        .await
        .expect("cursor yields first page")
        .expect("cursor row");
    assert_eq!(cursor_row.get_value_str("sku"), Some("a5-row"));
    cursor.close().await.expect("cursor close reaches server");

    let mut update_row = Batch::new();
    update_row.id(4);
    update_row
        .try_update(
            "change",
            update("items")
                .scoped(dict.clone())
                .where_(
                    shamir_client::builder::filter::eq(dict.as_ref(), "sku", "a5-row")
                        .expect("filter build"),
                )
                .set(doc! { "marker" => "updated" }),
        )
        .expect("update builder");
    client
        .execute(db, update_row.build())
        .await
        .expect("update succeeds");
    let mut verify_update = Batch::new();
    verify_update.id(5);
    verify_update
        .try_query(
            "updated",
            Query::from("items")
                .with_scope(dict.clone())
                .where_eq("sku", "a5-row"),
        )
        .expect("query build");
    let response = client
        .execute_with_touch(db, verify_update.build())
        .await
        .expect("updated read");
    assert_eq!(
        response.results[&OpSlot(0)].records[0].get_value_str("marker"),
        Some("updated")
    );

    let mut delete_row = Batch::new();
    delete_row.id(6);
    delete_row
        .try_delete(
            "remove",
            delete("items").scoped(dict.clone()).where_(
                shamir_client::builder::filter::eq(dict.as_ref(), "sku", "a5-row")
                    .expect("filter build"),
            ),
        )
        .expect("delete builder");
    client
        .execute(db, delete_row.build())
        .await
        .expect("delete succeeds");
    let mut verify_delete = Batch::new();
    verify_delete.id(7);
    verify_delete
        .try_query("remaining", Query::from("items").with_scope(dict.clone()))
        .expect("query build");
    let response = client
        .execute_with_touch(db, verify_delete.build())
        .await
        .expect("post-delete read");
    assert!(response.results[&OpSlot(0)].records.is_empty());

    let mut list = Batch::new();
    list.id(8);
    list.list_databases("databases", shamir_client::builder::ddl::list_databases());
    let admin_response = client
        .execute(db, list.build())
        .await
        .expect("admin catalogue request");
    assert!(!admin_response.results[&OpSlot(0)].records.is_empty());

    let mut receipt_batch = Batch::new();
    receipt_batch.id(9);
    receipt_batch
        .try_insert(
            "receipt-put",
            insert("items").row(doc! { "sku" => "a5-receipt-row", "marker" => "receipt" }),
            dict.as_ref(),
        )
        .expect("insert build");
    let (_, receipts) = client
        .execute_with_receipts(db, receipt_batch.build(), None)
        .await
        .expect("write receipt extraction");
    assert_eq!(receipts.len(), 1, "one typed write receipt is returned");

    let error = client
        .execute("a5_missing_database", Batch::new().build())
        .await
        .expect_err("missing database refused");
    assert!(
        matches!(error, shamir_client::ClientError::Db { .. }),
        "typed refusal: {error:?}"
    );

    let mut transactional = Batch::new();
    transactional.id(10);
    transactional
        .try_insert(
            "tx-put",
            insert("items").row(doc! { "sku" => "a5-tx-row", "marker" => "transactional" }),
            dict.as_ref(),
        )
        .expect("insert build");
    let (_, receipt) = client
        .execute_transactional(db, transactional.build(), None)
        .await
        .expect("transactional batch commits with a typed receipt");
    assert!(matches!(
        receipt,
        shamir_client::CommitResult::Committed { .. }
    ));

    let mut verify_tx = Batch::new();
    verify_tx.id(11);
    verify_tx
        .try_query(
            "committed",
            Query::from("items")
                .with_scope(dict.clone())
                .where_eq("sku", "a5-tx-row"),
        )
        .expect("query build");
    let response = client
        .execute_with_touch(db, verify_tx.build())
        .await
        .expect("read committed row");
    assert_eq!(response.results[&OpSlot(0)].records.len(), 1);

    let mut batch = Batch::new();
    batch.id(12);
    batch.transactional();
    batch
        .try_insert(
            "rolled-back",
            insert("items").row(doc! { "sku" => "a5-rollback-row", "marker" => "rollback" }),
            dict.as_ref(),
        )
        .expect("insert build");
    let skipped = batch
        .try_query(
            "abort-trigger",
            Query::from("items")
                .with_scope(dict.clone())
                .where_eq("sku", "a5-no-such-row"),
        )
        .expect("query build");
    batch.when(
        &skipped,
        shamir_client::builder::filter::is_not_null(dict.as_ref(), "marker").expect("filter build"),
    );
    batch.abort_on_skip(&skipped);
    let response = client
        .execute_with_touch(db, batch.build())
        .await
        .expect("rollback result is typed");
    let tx = response
        .transaction
        .as_ref()
        .expect("transaction outcome is returned");
    assert_eq!(tx.status, TransactionStatus::Aborted);
    // The plan-level skip_aborted abort is classified as `SkipAborted`,
    // so `abort_code` mirrors its numeric code.
    assert_eq!(
        tx.abort_code,
        Some(WireFaultCode::SkipAborted as u64),
        "plan-level skip_aborted abort carries the SkipAborted numeric code"
    );
    let after_rollback = client
        .execute_with_touch(db, {
            let mut query = Batch::new();
            query.id(13);
            query
                .try_query(
                    "absent",
                    Query::from("items")
                        .with_scope(dict.clone())
                        .where_eq("sku", "a5-rollback-row"),
                )
                .expect("query build");
            query.build()
        })
        .await
        .expect("rollback verification read");
    assert_eq!(
        after_rollback.results[&OpSlot(0)].records.len(),
        0,
        "rolled-back insert is not visible"
    );

    let mut cursor = client.stream_cursor(
        db,
        Query::from("items")
            .with_scope(Rc::new(Detached(dict.clone())))
            .where_eq("sku", "a5-no-such-row")
            .build()
            .expect("query build"),
        1,
        vec![scope_table(&client, db, "main")],
    );
    assert!(cursor.next().await.is_none(), "empty cursor yields no rows");
    cursor.close().await.expect("cursor close");
    guard.mark("update/delete/transactions/refusal/cursor typed results passed");

    client.close().await;
    matrix.shutdown().await;
}

/// The live `[repo, Inc]` scope table for `(db, "main")` from the client's
/// cached repository dictionary (FK1 §B.6).
fn scope_table(client: &Client, db: &str, repo: &str) -> ScopeTable {
    let (incarnation, _) = client
        .repo_dictionary(db, repo)
        .expect("dictionary delivered for repo");
    ScopeTable {
        repo: repo.to_string(),
        incarnation: incarnation.to_vec(),
    }
}
