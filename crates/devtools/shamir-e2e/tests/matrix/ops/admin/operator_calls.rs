//! Operator calls of the Rust SDK against a live server: DDL operation status,
//! cursor cancellation, shape statistics, journal holds and visibility wait.

use shamir_client::builder::batch::Batch;
use shamir_client::builder::write::insert;
use shamir_client::builder::{doc, Query};
use shamir_client::{Client, ClientError, CommitResult, VisibilityState, VisibilityWait};
use shamir_query_types::admin::activity::CancelOutcome;
use shamir_query_types::admin::shape_stats::{ListShapeStatsReq, ResetShapeStatsReq};
use shamir_query_types::wire::CursorId;

use crate::common::{boot, create_db_and_items, options, repo_field_dict};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn operator_calls_answer_on_a_live_server() {
    let matrix = boot().await;
    let db = "operator_calls";
    let admin = Client::connect(options(matrix.tcp))
        .await
        .expect("admin login");
    create_db_and_items(&admin, db).await;

    let status = admin
        .get_ddl_op_status(db, "main", "items", "8C2kCzsB2fJy9MiZos1mS")
        .await
        .expect("ddl operation status");
    assert!(status.is_none(), "{status:?}");

    let dict = repo_field_dict(&admin, db, "main", &["sku"]).await;
    let mut write = Batch::new();
    write.id(20);
    write
        .try_insert("w", insert("items").row(doc! { "sku" => "a" }), &*dict)
        .expect("insert op builds");
    let tx = admin.transaction(db, "main", None).await.expect("begin");
    tx.execute(write.build()).await.expect("write in tx");
    let CommitResult::Committed { transaction, .. } = tx.commit(None).await.expect("commit");
    let version = transaction.commit_version.expect("commit position");
    let visibility = admin
        .wait_for_visibility(db, "main", version, VisibilityWait::Strict)
        .await
        .expect("visibility wait");
    assert_eq!(visibility, VisibilityState::Visible);

    let mut read = Batch::new();
    read.id(21);
    read.try_query("r", Query::from("items").with_scope(dict))
        .expect("query builds");
    admin.execute(db, read.build()).await.expect("read");

    let list = || ListShapeStatsReq {
        repo: "main".into(),
        limit: None,
    };
    let page = admin
        .list_shape_stats(db, list())
        .await
        .expect("shape statistics");
    assert!(!page.rows.is_empty(), "the read is a counted shape");
    admin
        .reset_shape_stats(
            db,
            ResetShapeStatsReq {
                repo: "main".into(),
            },
        )
        .await
        .expect("reset shape statistics");
    let page = admin
        .list_shape_stats(db, list())
        .await
        .expect("shape statistics after reset");
    assert!(page.rows.is_empty(), "{:?}", page.rows);

    let outcome = admin
        .cancel_cursor_admin(db, CursorId(u64::MAX >> 2))
        .await
        .expect("cancel an unknown cursor");
    assert_eq!(outcome, CancelOutcome::AlreadyFinished);

    let holds = admin
        .list_journal_holds(db, "main")
        .await
        .expect("journal holds");
    assert!(holds.is_empty(), "no follower, no hold: {holds:?}");
    let refused = admin.cancel_journal_hold(db, "main", "unknown").await;
    assert!(
        matches!(&refused, Err(ClientError::Db { code, .. }) if code == "not_found"),
        "{refused:?}"
    );

    admin.close().await;
    matrix.shutdown().await;
}
