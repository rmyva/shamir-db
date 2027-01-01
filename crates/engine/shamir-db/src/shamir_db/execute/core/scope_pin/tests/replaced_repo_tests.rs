//! A repository replaced WHILE a batch is between its scope check and an
//! operation. The interleaving is forced, not timed: the batch parks on the
//! namespace guard the test holds, and the replacement happens under it.

use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::doc;
use shamir_query_builder::query::Query;
use shamir_query_builder::write::insert;
use shamir_query_types::read::OpSlot;

use crate::engine::repo::{BoxRepoFactory, RepoConfig};
use crate::engine::table::TableConfig;
use crate::query::batch::BatchError;
use crate::shamir_db::dict_scope::field_scope;
use crate::shamir_db::shamir_db::ReplicationControlGuard;
use crate::ShamirDb;

fn main_repo() -> RepoConfig {
    RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items"))
}

async fn fixture() -> ShamirDb {
    let db = ShamirDb::init_memory().await.expect("init");
    db.create_db("testdb").await.expect("create db");
    db.add_repo("testdb", main_repo()).await.expect("add repo");
    db
}

async fn replace_main(db: &ShamirDb, control: &ReplicationControlGuard<'_>) {
    assert!(db
        .remove_repo_locked("testdb", "main", control)
        .await
        .expect("drop repo"));
    db.add_repo_as_with_durability_locked::<false>(
        "testdb",
        main_repo(),
        crate::access::Actor::System,
        None,
        control,
    )
    .await
    .expect("add repo");
}

async fn main_rows(db: &ShamirDb) -> usize {
    let mut batch = Batch::new();
    batch.query("all", Query::from("items").build().expect("query"));
    let response = db
        .execute("testdb", &batch.build())
        .await
        .expect("count rows");
    response.results[&OpSlot(0)].records.len()
}

fn code(error: BatchError) -> Option<String> {
    match error {
        BatchError::QueryError { code, .. } => code,
        BatchError::Rejected { fault, .. } => Some(fault.code.label().to_owned()),
        other => panic!("unexpected refusal: {other}"),
    }
}

#[tokio::test]
async fn a_later_write_never_follows_a_replacement_repository() {
    let db = fixture().await;
    let scope = field_scope(&db, "testdb", "main", &["a"]).await;
    let mut batch = Batch::new();
    let gate = batch.create_table("gate", ddl::create_table("side").repo("main").build());
    batch.insert_after(
        "row",
        insert("items")
            .row(doc! { "a" => 1_i64 })
            .build(scope.resolver.as_ref())
            .expect("insert"),
        &[&gate],
    );
    batch.scopes([scope.scope]);
    let request = batch.build();

    let control = db.lock_replication_control().await;
    let mut execution = Box::pin(db.execute("testdb", &request));
    assert!(futures::poll!(&mut execution).is_pending());
    replace_main(&db, &control).await;
    drop(control);
    execution
        .await
        .expect("the batch ran on its verified repository");

    assert_eq!(main_rows(&db).await, 0, "the replacement must stay empty");
}

#[tokio::test]
async fn field_ddl_is_refused_when_its_repository_is_replaced_mid_batch() {
    let db = fixture().await;
    let scope = field_scope(&db, "testdb", "main", &["a"]).await;
    let mut batch = Batch::new();
    batch.set_table_schema(
        "schema",
        ddl::set_table_schema("items")
            .repo("main")
            .rules([ddl::field(["a"])
                .int()
                .build(scope.resolver.as_ref())
                .expect("rule")]),
    );
    batch.scopes([scope.scope]);
    let request = batch.build();

    let control = db.lock_replication_control().await;
    let mut execution = Box::pin(db.execute("testdb", &request));
    assert!(futures::poll!(&mut execution).is_pending());
    replace_main(&db, &control).await;
    drop(control);

    let error = execution.await.expect_err("the replacement is refused");
    assert_eq!(code(error).as_deref(), Some("repository_replaced"));
}

#[tokio::test]
async fn an_advanced_history_epoch_retires_the_declared_incarnation() {
    let db = fixture().await;
    let scope = field_scope(&db, "testdb", "main", &["a"]).await;
    let repo = db.get_db("testdb").unwrap().get_repo("main").unwrap();
    repo.bump_history_epoch().await.expect("bump");

    let mut batch = Batch::new();
    batch.query("all", Query::from("items").build().expect("query"));
    batch.scopes([scope.scope]);
    let error = db
        .execute("testdb", &batch.build())
        .await
        .expect_err("stale incarnation");
    let BatchError::Rejected { fault, .. } = error else {
        panic!("expected marked scope refusal");
    };
    assert_eq!(fault.code.label(), "dictionary_mismatch");
    assert_eq!(fault.repo, Some(0));
}
