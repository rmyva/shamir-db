//! Embedded use: the facade refuses to commit a half-staged transaction.

use crate::engine::repo::{BoxRepoFactory, RepoConfig};
use crate::engine::table::TableConfig;
use crate::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::write::{doc, insert};
use shamir_query_builder::Query;
use shamir_query_types::read::OpSlot;

use crate::shamir_db::dict_scope::field_scope;

// Without the mark `tx_commit` answers committed and stores the insert.
#[tokio::test]
async fn embedded_commit_of_a_refused_batch_is_refused() {
    let home = ShamirDb::init_memory().await.unwrap();
    home.create_db("app").await.expect("create_db");
    home.add_repo(
        "app",
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("rows")),
    )
    .await
    .expect("add_repo");
    let scope = field_scope(&home, "app", "main", &["marker"]).await;

    let mut body = Batch::new();
    body.transactional();
    body.try_query("q", Query::from("rows")).unwrap();
    let mut batch = Batch::new();
    batch.scopes([scope.scope.clone()]);
    let ins = batch
        .try_insert(
            "ins",
            insert("rows").row(doc().set("marker", "half").unwrap()),
            scope.resolver.as_ref(),
        )
        .unwrap();
    let sub = batch.sub_batch_no_bind("sub", body.try_build().expect("body"));
    batch.after(&sub, &ins);

    let (mut tx, _guard, _) = home
        .tx_begin("app", "main", "snapshot")
        .await
        .expect("tx_begin");
    home.tx_execute("app", &batch.try_build().expect("batch"), &mut tx)
        .await
        .expect_err("a transactional sub-batch is refused inside a tx");

    let err = home
        .tx_commit("app", "main", tx)
        .await
        .expect_err("commit refused");
    assert_eq!(err.code(), Some("tx_rollback_only"), "{err:?}");

    let mut read = Batch::new();
    read.try_query("q", Query::from("rows")).unwrap();
    let response = home
        .execute("app", &read.try_build().expect("read"))
        .await
        .expect("read");
    assert!(response.results[&OpSlot(0)].records.is_empty());
}
