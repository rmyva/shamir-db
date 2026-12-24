//! An operation that returns stored content, or depends on it, needs `read`.

use shamir_db::engine::repo::repo_types::BoxRepoFactory;
use shamir_db::engine::repo::RepoConfig;
use shamir_db::engine::table::TableConfig;
use shamir_db::query::batch::{BatchRequest, BatchResponse};
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::doc;
use shamir_query_builder::filter::eq;
use shamir_query_builder::write::{delete, insert, update, upsert};
use shamir_query_types::read::{OpSlot, QueryRecord};
use shamir_query_types::write::DVal;
use shamir_types::access::{Actor, ResourceMeta, ResourcePath};

use crate::scope_util::{field_scope, RepoScope};

const DB: &str = "testdb";
const WRITER: Actor = Actor::User(2);

async fn set_table_mode(db: &ShamirDb, mode: u16) {
    let meta = ResourceMeta {
        owner: Actor::User(1),
        group: None,
        mode,
    };
    db.set_resource_meta(&ResourcePath::table(DB, "main", "items"), &meta)
        .await
        .expect("table mode");
}

/// `items` holds one row; the database and repository give `r-x` to others.
async fn setup(table_mode: u16) -> (ShamirDb, RepoScope) {
    let db = ShamirDb::init_memory().await.expect("database");
    db.create_db(DB).await.expect("create_db");
    let config =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items"));
    db.add_repo(DB, config).await.expect("add_repo");
    let traverse = ResourceMeta {
        owner: Actor::System,
        group: None,
        mode: 0o755,
    };
    for path in [ResourcePath::database(DB), ResourcePath::store(DB, "main")] {
        db.set_resource_meta(&path, &traverse)
            .await
            .expect("traverse");
    }
    set_table_mode(&db, table_mode).await;
    let scope = field_scope(&db, DB, "main", &["name", "price"]).await;
    let mut seed = Batch::new();
    seed.id(1);
    seed.scopes([scope.scope.clone()]);
    seed.try_insert(
        "ins",
        insert("items").rows([doc! { "name" => "widget", "price" => 42 }]),
        scope.resolver.as_ref(),
    )
    .expect("seed insert");
    db.execute(DB, &seed.try_build().expect("seed"))
        .await
        .expect("seed row");
    (db, scope)
}

fn upsert_price(scope: &RepoScope, price: i64) -> BatchRequest {
    let mut b = Batch::new();
    b.id(2);
    b.scopes([scope.scope.clone()]);
    b.try_upsert(
        "set",
        upsert("items")
            .scoped(scope.resolver.clone())
            .key(doc! { "name" => "widget" })
            .value(doc! { "price" => price }),
    )
    .expect("upsert");
    b.try_build().expect("request")
}

fn update_all_matching(scope: &RepoScope) -> BatchRequest {
    let mut b = Batch::new();
    b.id(3);
    b.scopes([scope.scope.clone()]);
    b.try_update(
        "upd",
        update("items")
            .scoped(scope.resolver.clone())
            .where_(eq(scope.resolver.as_ref(), "name", "widget").expect("filter"))
            .set(doc! { "price" => 1 }),
    )
    .expect("update");
    b.try_build().expect("request")
}

fn delete_matching(scope: &RepoScope) -> BatchRequest {
    let mut b = Batch::new();
    b.id(4);
    b.scopes([scope.scope.clone()]);
    b.try_delete(
        "del",
        delete("items")
            .where_(eq(scope.resolver.as_ref(), "name", "widget").expect("filter"))
            .returning(),
    )
    .expect("delete");
    b.try_build().expect("request")
}

/// Number of fields in the row a `set` answered with.
fn set_reply_width(response: &BatchResponse) -> usize {
    let QueryRecord::Full(DVal::Map(fields), _) = &response.results[&OpSlot(0)].records[0] else {
        panic!("a set answers one written row");
    };
    fields.len()
}

#[tokio::test]
async fn set_without_read_answers_only_what_it_was_given() {
    let (db, scope) = setup(0o702).await;
    let blind = db
        .execute_as(WRITER, DB, &upsert_price(&scope, 7))
        .await
        .expect("set needs write only");
    // `price` alone: no stored `name`, no `_created`.
    assert_eq!(set_reply_width(&blind), 1);

    set_table_mode(&db, 0o706).await;
    let seen = db
        .execute_as(WRITER, DB, &upsert_price(&scope, 8))
        .await
        .expect("set with read");
    assert!(set_reply_width(&seen) > 1, "the stored row");
}

#[tokio::test]
async fn update_and_delete_need_read() {
    let (db, scope) = setup(0o702).await;
    for request in [update_all_matching(&scope), delete_matching(&scope)] {
        let error = db
            .execute_as(WRITER, DB, &request)
            .await
            .expect_err("no read");
        assert_eq!(error.code(), Some("unknown_table"), "{error}");
    }
    set_table_mode(&db, 0o706).await;
    for request in [update_all_matching(&scope), delete_matching(&scope)] {
        let response = db
            .execute_as(WRITER, DB, &request)
            .await
            .expect("with read");
        assert_eq!(
            response.results[&OpSlot(0)].records.len(),
            usize::from(request.id == 4)
        );
    }
}

/// COMMIT needs what the batches needed, not `Write` on the database.
#[tokio::test]
async fn commit_checks_the_staged_tables_again() {
    let (db, scope) = setup(0o706).await;
    for revoked in [false, true] {
        set_table_mode(&db, 0o706).await;
        let (mut tx, _guard, _repo) = db
            .tx_begin_as(WRITER, DB, "main", "snapshot")
            .await
            .expect("begin");
        db.tx_execute_as(WRITER, DB, &upsert_price(&scope, 9), &mut tx)
            .await
            .expect("stage");
        if revoked {
            set_table_mode(&db, 0o700).await;
        }
        let outcome = db.tx_commit_as(WRITER, DB, "main", tx).await;
        match outcome {
            Ok(_) => assert!(!revoked, "a revoked right must stop the commit"),
            Err(error) => {
                assert!(revoked, "{error}");
                assert_eq!(error.code(), Some("access_denied"));
            }
        }
    }
}
