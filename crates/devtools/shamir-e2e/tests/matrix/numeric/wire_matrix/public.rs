use futures::StreamExt;
use shamir_client::builder::batch::Batch;
use shamir_client::builder::doc;
use shamir_client::builder::val::lit_u64;
use shamir_client::builder::write::{delete, insert, update};
use shamir_client::builder::Query;
use shamir_client::{BodyCodec, Client};
use shamir_query_types::batch::TransactionStatus;
use shamir_query_types::read::OpSlot;
use shamir_query_types::write::DVal;
use shamir_test_diag::FlakeGuard;
use shamir_types::types::value::QueryValue;

use crate::common::{boot, create_db_and_items, options, repo_field_dict};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wire_matrix_public_client_crud_and_typed_values() {
    let guard = FlakeGuard::new("A5 public Rust client wire matrix");
    let matrix = boot().await;
    guard.mark("stock server booted");
    let client = Client::connect_plain_with_body_codec(
        options(matrix.plain).with_body_codec(BodyCodec::Numeric),
    )
    .await
    .expect("public numeric client connects to stock server");
    client.ping().await.expect("typed Pong");
    guard.mark("typed ping passed");

    let db = "a5_wire_matrix";
    create_db_and_items(&client, db).await;
    let dict = repo_field_dict(&client, db, "main", &["sku", "marker", "wide", "payload"]).await;
    let mut insert_row = Batch::new();
    insert_row.id(1);
    let insert_op = insert("items")
        .row(
            doc! {
                "sku" => "a5-row",
                "marker" => "seeded",
                "payload" => QueryValue::Bin(vec![0x00, 0x7f, 0xff]),
            }
            // DVal::Uint is reserved for values above i64::MAX (§B).
            .set_dval("wide", DVal::Uint(u64::MAX)),
        )
        .build(dict.as_ref())
        .expect("insert build");
    insert_row.insert("put", insert_op);
    client
        .execute(db, insert_row.build())
        .await
        .expect("builder insert succeeds");

    let query = Query::from("items")
        .with_scope(dict.clone())
        .where_eq("marker", "seeded")
        .select(["sku", "marker", "wide", "payload"])
        .build()
        .expect("query build");
    let mut read = Batch::new();
    read.id(2);
    read.query("selected", query);
    let response = client
        .execute(db, read.build())
        .await
        .expect("filtered projected read succeeds");
    let records = &response.results[&OpSlot(0)].records;
    assert_eq!(records.len(), 1, "filter selects the seeded row");
    let row = &records[0];
    assert_eq!(row.get_value_str("sku"), Some("a5-row"));
    assert_eq!(row.get_value_str("marker"), Some("seeded"));
    assert_eq!(
        row.get_value("wide"),
        Some(&QueryValue::Str(u64::MAX.to_string())),
        "Big values use their documented decimal-string wire representation"
    );
    assert!(matches!(
        row.get_value("payload"),
        Some(shamir_types::types::value::QueryValue::Bin(bytes))
            if bytes == &[0x00, 0x7f, 0xff]
    ));
    let big_query = Query::from("items")
        .with_scope(dict.clone())
        .where_eq("wide", lit_u64(u64::MAX))
        .build()
        .expect("query build");
    let mut big_read = Batch::new();
    big_read.id(3);
    big_read.query("exact", big_query);
    let exact = client
        .execute(db, big_read.build())
        .await
        .expect("u64 max filter");
    assert_eq!(exact.results[&OpSlot(0)].records.len(), 1);

    let mut cursor = client.stream_cursor(
        db,
        Query::from("items").build().expect("query build"),
        1,
        Vec::new(),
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
    verify_update.query(
        "updated",
        Query::from("items")
            .with_scope(dict.clone())
            .where_eq("sku", "a5-row")
            .build()
            .expect("query build"),
    );
    let response = client
        .execute(db, verify_update.build())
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
            delete("items").where_(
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
    verify_delete.query(
        "remaining",
        Query::from("items").build().expect("query build"),
    );
    let response = client
        .execute(db, verify_delete.build())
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
    let receipt_op = insert("items")
        .row(doc! { "sku" => "a5-receipt-row", "marker" => "receipt" })
        .build(dict.as_ref())
        .expect("insert build");
    receipt_batch.insert("receipt-put", receipt_op);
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
    let tx_op = insert("items")
        .row(doc! { "sku" => "a5-tx-row", "marker" => "transactional" })
        .build(dict.as_ref())
        .expect("insert build");
    transactional.insert("tx-put", tx_op);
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
    verify_tx.query(
        "committed",
        Query::from("items")
            .with_scope(dict.clone())
            .where_eq("sku", "a5-tx-row")
            .build()
            .expect("query build"),
    );
    let response = client
        .execute(db, verify_tx.build())
        .await
        .expect("read committed row");
    assert_eq!(response.results[&OpSlot(0)].records.len(), 1);

    let mut batch = Batch::new();
    batch.id(12);
    batch.transactional();
    let rollback_op = insert("items")
        .row(doc! { "sku" => "a5-rollback-row", "marker" => "rollback" })
        .build(dict.as_ref())
        .expect("insert build");
    batch.insert("rolled-back", rollback_op);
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
        .execute(db, batch.build())
        .await
        .expect("rollback result is typed");
    let tx = response
        .transaction
        .as_ref()
        .expect("transaction outcome is returned");
    assert_eq!(tx.status, TransactionStatus::Aborted);
    // The plan-level skip_aborted abort carries no numeric abort code in
    // the current fold (only the fk_restrict path stamps one).
    assert_eq!(tx.abort_code, None);
    let after_rollback = client
        .execute(db, {
            let mut query = Batch::new();
            query.id(13);
            query.query(
                "absent",
                Query::from("items")
                    .with_scope(dict.clone())
                    .where_eq("sku", "a5-rollback-row")
                    .build()
                    .expect("query build"),
            );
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
            .with_scope(dict.clone())
            .where_eq("sku", "a5-no-such-row")
            .build()
            .expect("query build"),
        1,
        Vec::new(),
    );
    assert!(cursor.next().await.is_none(), "empty cursor yields no rows");
    cursor.close().await.expect("cursor close");
    guard.mark("update/delete/transactions/refusal/cursor typed results passed");

    client.close().await;
    matrix.shutdown().await;
}
