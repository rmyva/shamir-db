//! Interactive transactions of the Rust SDK against a live server.

use shamir_client::builder::batch::Batch;
use shamir_client::builder::write::upsert;
use shamir_client::builder::{doc, Query};
use shamir_client::{
    BatchRequest, Client, ClientError, CommitResult, IsolationLevel, TransactionAbortReason,
};
use shamir_query_types::read::OpSlot;

use crate::common::{
    boot, create_db_and_items, options, reconnect_options, repo_field_dict, Matrix,
};

async fn setup(matrix: &Matrix, db: &str) -> Client {
    let client = Client::connect(options(matrix.tcp)).await.expect("connect");
    create_db_and_items(&client, db).await;
    client
}

async fn write(client: &Client, db: &str, sku: &str, qty: i64) -> BatchRequest {
    let dict = repo_field_dict(client, db, "main", &["sku", "qty"]).await;
    let mut batch = Batch::new();
    batch.id(10);
    batch
        .try_upsert(
            "w",
            upsert("items")
                .scoped(dict)
                .key(doc! { "sku" => sku })
                .value(doc! { "sku" => sku, "qty" => qty }),
        )
        .expect("upsert op builds");
    batch.build()
}

async fn read(client: &Client, db: &str) -> BatchRequest {
    let dict = repo_field_dict(client, db, "main", &["sku", "qty"]).await;
    let mut batch = Batch::new();
    batch.id(11);
    batch
        .try_query("r", Query::from("items").with_scope(dict))
        .expect("query builds");
    batch.build()
}

/// Rows of `items` outside any transaction.
async fn rows(client: &Client, db: &str) -> usize {
    let request = read(client, db).await;
    let response = client.execute(db, request).await.expect("read");
    response
        .results
        .get(&OpSlot(0))
        .expect("rows")
        .records
        .len()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn commit_publishes_and_rollback_discards() {
    let matrix = boot().await;
    let db = "tx_commit";
    let client = setup(&matrix, db).await;
    let first = write(&client, db, "a", 1).await;
    let second = write(&client, db, "b", 2).await;

    let tx = client.transaction(db, "main", None).await.expect("begin");
    assert_eq!(tx.isolation(), IsolationLevel::Snapshot);
    tx.execute(first).await.expect("write in tx");
    assert_eq!(rows(&client, db).await, 0, "staged writes stay private");
    let CommitResult::Committed { transaction, .. } = tx.commit(None).await.expect("commit");
    assert!(transaction.is_committed());
    assert_eq!(rows(&client, db).await, 1);

    let tx = client.transaction(db, "main", None).await.expect("begin");
    let handle = tx.handle();
    tx.execute(second).await.expect("write in tx");
    tx.rollback().await.expect("rollback");
    assert_eq!(rows(&client, db).await, 1);
    let ended = client.tx_rollback(db, handle).await;
    assert!(matches!(ended, Err(ClientError::Db { .. })), "{ended:?}");

    client.close().await;
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_serializable_conflict_aborts_the_later_commit() {
    let matrix = boot().await;
    let db = "tx_conflict";
    let first = setup(&matrix, db).await;
    let second = Client::connect(options(matrix.tcp))
        .await
        .expect("second session");
    for sku in ["x", "y"] {
        let seed = write(&first, db, sku, 1).await;
        first.execute(db, seed).await.expect("seed");
    }
    let read_first = read(&first, db).await;
    let read_second = read(&second, db).await;
    let write_first = write(&first, db, "x", 2).await;
    let write_second = write(&second, db, "y", 2).await;

    let isolation = Some(IsolationLevel::Serializable);
    let one = first
        .transaction(db, "main", isolation)
        .await
        .expect("begin one");
    let two = second
        .transaction(db, "main", isolation)
        .await
        .expect("begin two");
    one.execute(read_first).await.expect("read one");
    two.execute(read_second).await.expect("read two");
    one.execute(write_first).await.expect("write one");
    two.execute(write_second).await.expect("write two");

    let CommitResult::Committed { .. } = one.commit(None).await.expect("first commit wins");
    let error = two.commit(None).await.expect_err("second commit aborts");
    assert_eq!(
        error.abort_reason(),
        Some(TransactionAbortReason::TxConflict),
        "{error}"
    );
    assert!(error.is_retryable());
    assert!(!error.is_outcome_unknown());

    first.close().await;
    second.close().await;
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_dropped_scope_is_rolled_back() {
    let matrix = boot().await;
    let db = "tx_drop";
    let client = setup(&matrix, db).await;
    let staged = write(&client, db, "a", 1).await;

    {
        let tx = client.transaction(db, "main", None).await.expect("begin");
        tx.execute(staged).await.expect("write in tx");
    }

    // One open transaction per session: this opens only after the rollback.
    let again = client
        .transaction(db, "main", None)
        .await
        .expect("the dropped transaction was rolled back");
    again.rollback().await.expect("rollback");
    assert_eq!(rows(&client, db).await, 0);

    client.close().await;
    matrix.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_handle_outlives_its_connection_for_its_own_session_only() {
    let matrix = boot().await;
    let db = "tx_disconnect";
    let first = setup(&matrix, db).await;
    let staged = write(&first, db, "a", 1).await;
    let probe = read(&first, db).await;

    let opened = first.tx_begin(db, "main", None).await.expect("begin");
    first
        .tx_execute(db, opened.tx_handle, staged)
        .await
        .expect("write in tx");

    let other = Client::connect(options(matrix.tcp))
        .await
        .expect("another login");
    let refused = other.tx_execute(db, opened.tx_handle, probe.clone()).await;
    assert!(
        matches!(&refused, Err(ClientError::Db { code, .. }) if code == "access_denied"),
        "{refused:?}"
    );

    let resumed = first
        .reconnect(reconnect_options(matrix.tcp))
        .await
        .expect("reconnect");
    first.close().await;
    assert_eq!(rows(&other, db).await, 0, "a disconnect commits nothing");
    resumed
        .tx_execute(db, opened.tx_handle, probe)
        .await
        .expect("the resumed session keeps the transaction");
    let CommitResult::Committed { .. } = resumed
        .tx_commit(db, opened.tx_handle, None)
        .await
        .expect("commit after reconnect");
    assert_eq!(rows(&other, db).await, 1);

    other.close().await;
    resumed.close().await;
    matrix.shutdown().await;
}
