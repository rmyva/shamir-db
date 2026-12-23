//! Admin ops that authorize a table name and act on it later. The interleaving
//! is forced: the op parks on the repository admission the test holds, and the
//! tables are swapped under that same admission.

use std::future::Future;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::doc;
use shamir_query_builder::write::insert;
use shamir_query_types::admin::Retention;

use crate::access::{Actor, ResourceMeta, ResourcePath};
use crate::engine::repo::{BoxRepoFactory, RepoConfig};
use crate::query::batch::BatchRequest;
use crate::shamir_db::dict_scope::field_scope;
use crate::ShamirDb;

const DB: &str = "testdb";
const USER: Actor = Actor::User(42);

/// `open` is `USER`'s own and never opened (it is registered after the seed
/// insert, so nothing has resolved it); `secret` holds one row and belongs to
/// `System` alone.
async fn fixture() -> ShamirDb {
    let db = ShamirDb::init_memory().await.expect("init");
    db.create_db(DB).await.expect("create db");
    db.add_repo(DB, RepoConfig::new("main", BoxRepoFactory::in_memory()))
        .await
        .expect("add repo");
    db.add_table(DB, "main", "secret", false)
        .await
        .expect("add secret");
    let scope = field_scope(&db, DB, "main", &["a"]).await;
    let mut seed = Batch::new();
    seed.insert(
        "seed",
        insert("secret")
            .row(doc! { "a" => 1_i64 })
            .build(scope.resolver.as_ref())
            .expect("insert"),
    );
    seed.scopes([scope.scope]);
    db.execute(DB, &seed.build()).await.expect("seed secret");
    db.add_table(DB, "main", "open", false)
        .await
        .expect("add open");
    let owned = ResourceMeta {
        owner: USER,
        group: None,
        mode: 0o700,
    };
    let private = ResourceMeta {
        owner: Actor::System,
        group: None,
        mode: 0o700,
    };
    for (path, meta) in [
        (ResourcePath::database(DB), ResourceMeta::open()),
        (ResourcePath::store(DB, "main"), ResourceMeta::open()),
        (ResourcePath::table(DB, "main", "open"), owned),
        (ResourcePath::table(DB, "main", "secret"), private),
    ] {
        db.set_resource_meta(&path, &meta).await.expect("set meta");
    }
    db
}

/// Drives `execution` until only the admission the test holds can move it.
async fn park<F: Future + Unpin>(execution: &mut F) {
    for _ in 0..64 {
        assert!(futures::poll!(&mut *execution).is_pending());
        tokio::task::yield_now().await;
    }
}

/// Run `request` as `USER` and move `secret` into the name `open` while it
/// waits for the repository.
async fn swap_while_parked(db: &ShamirDb, request: &BatchRequest) -> Option<String> {
    let repo = db.get_db(DB).expect("db").get_repo("main").expect("repo");
    let permit = repo.write_domain().admit().await.expect("admission");
    let mut execution = Box::pin(db.execute_as(USER, DB, request));
    park(&mut execution).await;
    assert!(repo
        .remove_table_admitted("open", &permit)
        .await
        .expect("remove"));
    assert!(repo
        .rename_table_stores_admitted("secret", "open", &permit)
        .await
        .expect("rename"));
    drop(permit);
    let error = execution
        .await
        .expect_err("the table under the name was never authorized");
    error.code().map(str::to_owned)
}

#[tokio::test]
async fn set_retention_never_follows_a_name_to_another_table() {
    let db = fixture().await;
    let mut batch = Batch::new();
    batch
        .try_op(
            "r",
            ddl::set_retention("open", Retention::current_only()).hmac("x"),
        )
        .expect("build set_retention");

    let code = swap_while_parked(&db, &batch.try_build().expect("encoding")).await;

    assert_eq!(code.as_deref(), Some("access_denied"));
}

#[tokio::test]
async fn get_buffer_config_never_follows_a_name_to_another_table() {
    let db = fixture().await;
    let mut batch = Batch::new();
    batch.op("b", ddl::get_buffer_config("open"));

    let code = swap_while_parked(&db, &batch.build()).await;

    assert_eq!(code.as_deref(), Some("access_denied"));
}

#[tokio::test]
async fn describe_table_never_follows_a_name_to_another_table() {
    let db = fixture().await;
    let mut batch = Batch::new();
    batch.op("d", ddl::describe_table("open"));

    let code = swap_while_parked(&db, &batch.build()).await;

    assert_eq!(code.as_deref(), Some("access_denied"));
}

#[tokio::test]
async fn start_migration_never_copies_a_table_that_took_the_name() {
    let db = fixture().await;
    db.enable_experimental_migration_api();
    let mut batch = Batch::new();
    batch
        .try_op(
            "m",
            ddl::start_migration("open", "cold", "in_memory").hmac("x"),
        )
        .expect("build start_migration");

    let code = swap_while_parked(&db, &batch.try_build().expect("encoding")).await;

    assert_eq!(code.as_deref(), Some("access_denied"));
    assert!(!db.get_db(DB).expect("db").has_repo("cold"));
}
