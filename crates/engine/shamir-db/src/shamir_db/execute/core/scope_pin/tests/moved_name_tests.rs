//! A table name that changes hands between authorization and resolution. The
//! interleaving is forced: the test swaps the tables either between the two
//! calls itself or under the namespace guard the batch parks on.

use std::future::Future;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::doc;
use shamir_query_builder::query::Query;
use shamir_query_builder::write::insert;
use shamir_query_types::read::OpSlot;

use crate::access::{Action, Actor, ResourceMeta, ResourcePath};
use crate::engine::repo::{BoxRepoFactory, RepoConfig};
use crate::engine::table::TableConfig;
use crate::query::batch::{execute_batch, BatchRequest};
use crate::shamir_db::dict_scope::field_scope;
use crate::shamir_db::execute::scope_pin::{NamePins, PinnedRepos};
use crate::shamir_db::execute::table_resolver::DbTableResolver;
use crate::ShamirDb;

const DB: &str = "testdb";
const USER: Actor = Actor::User(42);

/// `open` is anyone's, `secret` holds one row and belongs to `System` alone.
async fn fixture() -> ShamirDb {
    let db = ShamirDb::init_memory().await.expect("init");
    db.create_db(DB).await.expect("create db");
    db.add_repo(
        DB,
        RepoConfig::new("main", BoxRepoFactory::in_memory())
            .add_table(TableConfig::new("open"))
            .add_table(TableConfig::new("secret")),
    )
    .await
    .expect("add repo");
    let private = ResourceMeta {
        owner: Actor::System,
        group: None,
        mode: 0o700,
    };
    for (path, meta) in [
        (ResourcePath::database(DB), ResourceMeta::open()),
        (ResourcePath::store(DB, "main"), ResourceMeta::open()),
        (
            ResourcePath::table(DB, "main", "open"),
            ResourceMeta::open(),
        ),
        (ResourcePath::table(DB, "main", "secret"), private),
    ] {
        db.set_resource_meta(&path, &meta).await.expect("set meta");
    }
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
    // Open both managers, so that only the namespace guard can park a batch.
    for table in ["open", "secret"] {
        db.get_table(DB, "main", table).await.expect("open table");
    }
    db
}

async fn rows(db: &ShamirDb, table: &str) -> usize {
    let mut batch = Batch::new();
    batch.query("all", Query::from(table).build().expect("query"));
    let response = db.execute(DB, &batch.build()).await.expect("count rows");
    response.results[&OpSlot(0)].records.len()
}

/// Drop `open` and move `secret`, grants and all, into its name.
async fn swap(db: &ShamirDb) {
    assert!(db.drop_table(DB, "main", "open").await.expect("drop"));
    db.rename_table(DB, "main", "secret", "open")
        .await
        .expect("rename");
}

/// Authorize as `USER`, swap, then run: the production gate and resolver.
async fn run_after_swap(db: &ShamirDb, request: &BatchRequest) -> Option<String> {
    let pinned = PinnedRepos::bind(db.get_db(DB).as_ref(), &request.scopes).expect("bind");
    let names = NamePins::new(db, &USER, DB, &pinned, request);
    let observe = |path: &ResourcePath, action: Action| names.capture(path, action);
    let auth = db
        .authorize_batch_observed(request, USER, DB, &observe)
        .await
        .expect("authorized on the open table");
    swap(db).await;
    let resolver = DbTableResolver {
        db: db.get_db(DB).expect("db"),
        validators: db.validators().clone(),
        pinned,
        names,
    };
    let error = execute_batch(auth, &resolver, None, None)
        .await
        .expect_err("the table under the name was never authorized");
    error.code().map(str::to_owned)
}

#[tokio::test]
async fn a_read_never_follows_a_name_to_another_table() {
    let db = fixture().await;
    let mut batch = Batch::new();
    batch.query("all", Query::from("open").build().expect("query"));

    let code = run_after_swap(&db, &batch.build()).await;

    assert_eq!(code.as_deref(), Some("access_denied"));
}

#[tokio::test]
async fn a_write_never_follows_a_name_to_another_table() {
    let db = fixture().await;
    let scope = field_scope(&db, DB, "main", &["a"]).await;
    let mut batch = Batch::new();
    batch.insert(
        "row",
        insert("open")
            .row(doc! { "a" => 2_i64 })
            .build(scope.resolver.as_ref())
            .expect("insert"),
    );
    batch.scopes([scope.scope]);

    let code = run_after_swap(&db, &batch.build()).await;

    assert_eq!(code.as_deref(), Some("access_denied"));
    assert_eq!(rows(&db, "open").await, 1, "the moved table is untouched");
}

/// Drives `execution` until only the namespace guard the test holds can move it.
async fn park<F: Future + Unpin>(execution: &mut F) {
    for _ in 0..64 {
        assert!(futures::poll!(&mut *execution).is_pending());
        tokio::task::yield_now().await;
    }
}

/// Run `request` as `USER` and swap the tables while it is parked on the
/// namespace guard, after its authorization.
async fn swap_while_parked(db: &ShamirDb, request: &BatchRequest) -> Option<String> {
    let control = db.lock_replication_control().await;
    let mut execution = Box::pin(db.execute_as(USER, DB, request));
    park(&mut execution).await;
    assert!(db
        .drop_table_locked(DB, "main", "open", &control)
        .await
        .expect("drop"));
    db.rename_table_as_locked(DB, "main", "secret", "open", Actor::System, &control)
        .await
        .expect("rename");
    drop(control);
    let error = execution
        .await
        .expect_err("the table under the name was never authorized");
    error.code().map(str::to_owned)
}

/// A batch with DDL of its own may move a name, so the new table is authorized
/// instead of refused outright; `secret` still is not the actor's.
#[tokio::test]
async fn a_batch_with_ddl_authorizes_the_table_that_took_the_name() {
    let db = fixture().await;
    let mut batch = Batch::new();
    let gate = batch.create_table("gate", ddl::create_table("side").repo("main").build());
    batch.query_after("all", Query::from("open").build().expect("query"), &[&gate]);

    let code = swap_while_parked(&db, &batch.build()).await;

    assert_eq!(code.as_deref(), Some("access_denied"));
}

#[tokio::test]
async fn drop_table_never_follows_a_name_to_another_table() {
    let db = fixture().await;
    let mut batch = Batch::new();
    batch.op(
        "drop",
        ddl::drop_table("open")
            .repo("main")
            .hmac("x")
            .build()
            .expect("drop builds"),
    );

    let code = swap_while_parked(&db, &batch.build()).await;

    assert_eq!(code.as_deref(), Some("access_denied"));
    assert_eq!(rows(&db, "open").await, 1, "the moved table survives");
}

#[tokio::test]
async fn a_batch_uses_the_table_it_creates() {
    let db = fixture().await;
    let scope = field_scope(&db, DB, "main", &["a"]).await;
    let mut batch = Batch::new();
    let created = batch.create_table("new", ddl::create_table("fresh").repo("main").build());
    let row = batch.insert_after(
        "row",
        insert("fresh")
            .row(doc! { "a" => 1_i64 })
            .build(scope.resolver.as_ref())
            .expect("insert"),
        &[&created],
    );
    batch.query_after("all", Query::from("fresh").build().expect("query"), &[&row]);
    batch.scopes([scope.scope]);

    db.execute_as(USER, DB, &batch.build())
        .await
        .expect("the creator owns the new table");

    assert_eq!(rows(&db, "fresh").await, 1);
}

/// `if_not_exists` leaves an existing table as it is: naming it in a
/// `create_table` grants no read of it.
#[tokio::test]
async fn create_if_not_exists_does_not_open_an_existing_table() {
    let db = fixture().await;
    let mut batch = Batch::new();
    let created = batch.create_table(
        "new",
        ddl::create_table("secret")
            .repo("main")
            .if_not_exists()
            .build(),
    );
    batch.query_after(
        "all",
        Query::from("secret").build().expect("query"),
        &[&created],
    );

    let error = db
        .execute_as(USER, DB, &batch.build())
        .await
        .expect_err("secret is closed to the actor");

    assert_eq!(error.code(), Some("unknown_table"));
}
