//! A table, repository or database is never open while it is being created or
//! renamed. The interleaving is forced: the operation parks on the system
//! catalogue's write admission (before its row is written) or on a catalogue
//! write's durability tail (right after it).

use std::future::Future;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::query::Query;

use crate::access::{Action, Actor, ResourceMeta, ResourcePath};
use crate::engine::repo::{BoxRepoFactory, RepoConfig, RepoWritePermit};
use crate::engine::table::TableConfig;
use crate::shamir_db::dict_scope::field_scope;
use crate::ShamirDb;

const DB: &str = "testdb";
const USER: Actor = Actor::User(42);

/// `secret` belongs to `System` alone, in a database and repository open to
/// everyone, so only the table's own meta keeps `USER` out.
async fn fixture() -> ShamirDb {
    let db = ShamirDb::init_memory().await.expect("init");
    db.create_db(DB).await.expect("create db");
    db.add_repo(
        DB,
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("secret")),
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
        (ResourcePath::table(DB, "main", "secret"), private),
    ] {
        db.set_resource_meta(&path, &meta).await.expect("set meta");
    }
    // Open every catalogue table the ACL and the renames read, so that only a
    // row write is left to wait for the catalogue admission.
    db.create_db("warm").await.expect("create warm db");
    db.add_repo(
        "warm",
        RepoConfig::new("w", BoxRepoFactory::in_memory()).add_table(TableConfig::new("t")),
    )
    .await
    .expect("add warm repo");
    db.rename_repo_as("warm", "w", "w2", Actor::System)
        .await
        .expect("warm repo rename");
    db.rename_db_as("warm", "warmed", Actor::System)
        .await
        .expect("warm database rename");
    assert!(!may_read(&db, DB, "main", "secret").await);
    db
}

async fn may_read(db: &ShamirDb, database: &str, repo: &str, table: &str) -> bool {
    db.authorize_access(
        &USER,
        &ResourcePath::table(database, repo, table),
        Action::Read,
    )
    .await
    .is_ok()
}

/// No catalogue row can be written while this is held.
async fn hold_catalogue(db: &ShamirDb) -> RepoWritePermit {
    db.system_store()
        .system_repo()
        .expect("system repo")
        .write_domain()
        .admit()
        .await
        .expect("catalogue admission")
}

/// Drives `operation` until only what the test holds can move it.
async fn park<F: Future + Unpin>(operation: &mut F) {
    for _ in 0..64 {
        assert!(futures::poll!(&mut *operation).is_pending());
        tokio::task::yield_now().await;
    }
}

fn registered(db: &ShamirDb, database: &str, repo: &str, table: &str) -> bool {
    db.get_db(database)
        .is_some_and(|db| db.has_table(repo, table))
}

#[tokio::test]
async fn a_new_table_is_not_registered_before_its_row() {
    let db = fixture().await;
    let catalogue = hold_catalogue(&db).await;
    let mut create = Box::pin(db.add_table(DB, "main", "fresh", false));
    park(&mut create).await;

    assert!(
        !registered(&db, DB, "main", "fresh") || !may_read(&db, DB, "main", "fresh").await,
        "a table without its row must not be open"
    );

    drop(catalogue);
    create.await.expect("create");
    assert!(!may_read(&db, DB, "main", "fresh").await);
}

#[tokio::test]
async fn a_table_created_with_a_schema_is_closed_before_its_row() {
    let db = fixture().await;
    let scope = field_scope(&db, DB, "main", &["name"]).await;
    let rule = ddl::field(["name"])
        .string()
        .build(scope.resolver.as_ref())
        .expect("build rule");
    let mut batch = Batch::new();
    batch.scopes([scope.scope]);
    batch.create_table("ct", ddl::create_table("typed").schema([rule]));
    let request = batch.try_build().expect("batch request encoding");

    let catalogue = hold_catalogue(&db).await;
    let mut create = Box::pin(db.execute(DB, &request));
    park(&mut create).await;

    assert!(
        !may_read(&db, DB, "main", "typed").await || !registered(&db, DB, "main", "typed"),
        "a table without its row must not be open"
    );

    drop(catalogue);
    create.await.expect("create");
    assert!(!may_read(&db, DB, "main", "typed").await);
}

#[tokio::test]
async fn a_new_repository_is_not_registered_before_its_row() {
    let db = fixture().await;
    let catalogue = hold_catalogue(&db).await;
    let mut create = Box::pin(db.add_repo(
        DB,
        RepoConfig::new("new", BoxRepoFactory::in_memory()).add_table(TableConfig::new("t")),
    ));
    park(&mut create).await;

    assert!(
        !registered(&db, DB, "new", "t") || !may_read(&db, DB, "new", "t").await,
        "a repository without its rows must not be open"
    );

    drop(catalogue);
    create.await.expect("create");
    assert!(!may_read(&db, DB, "new", "t").await);
}

#[tokio::test]
async fn a_renamed_table_never_leaves_its_old_name_open() {
    let db = fixture().await;
    let mut tail = db.system_store().arm_durability_tail_rendezvous(1);
    let mut rename = Box::pin(db.rename_table(DB, "main", "secret", "moved"));
    loop {
        tokio::select! {
            _ = &mut rename => panic!("the moved row was never observed"),
            () = tail.parked() => {}
        }
        let row = db
            .system_store()
            .load_table_record(DB, "main", "secret")
            .await
            .expect("catalogue read");
        if row.is_none() {
            break;
        }
        let next = db.system_store().arm_durability_tail_rendezvous(1);
        tail.release();
        tail = next;
    }

    assert!(
        registered(&db, DB, "main", "secret"),
        "the registration has not been swapped yet"
    );
    assert!(!may_read(&db, DB, "main", "secret").await);

    tail.release();
    rename.await.expect("rename");
    assert!(!may_read(&db, DB, "main", "moved").await);
}

#[tokio::test]
async fn a_renamed_repository_is_not_live_before_its_row() {
    let db = fixture().await;
    let catalogue = hold_catalogue(&db).await;
    let mut rename = Box::pin(db.rename_repo_as(DB, "main", "moved", Actor::System));
    park(&mut rename).await;

    assert!(
        !registered(&db, DB, "moved", "secret") || !may_read(&db, DB, "moved", "secret").await,
        "a moved repository without its row must not be open"
    );

    drop(catalogue);
    rename.await.expect("rename");
    assert!(!may_read(&db, DB, "moved", "secret").await);
}

#[tokio::test]
async fn a_renamed_database_is_not_live_before_its_row() {
    let db = fixture().await;
    let catalogue = hold_catalogue(&db).await;
    let mut rename = Box::pin(db.rename_db_as(DB, "other", Actor::System));
    park(&mut rename).await;

    assert!(
        !registered(&db, "other", "main", "secret")
            || !may_read(&db, "other", "main", "secret").await,
        "a moved database without its row must not be open"
    );

    drop(catalogue);
    rename.await.expect("rename");
    assert!(!may_read(&db, "other", "main", "secret").await);
}

/// The destination of an engine migration is published without catalogue rows.
#[tokio::test]
async fn a_migration_destination_is_closed() {
    let db = fixture().await;
    db.enable_experimental_migration_api();
    let mut start = Batch::new();
    start
        .try_op(
            "m",
            ddl::start_migration("secret", "cold", "in_memory").hmac("x"),
        )
        .expect("build start_migration");
    db.execute(DB, &start.try_build().expect("batch request encoding"))
        .await
        .expect("start migration");

    assert!(!may_read(&db, DB, "cold", "secret").await);

    let mut read = Batch::new();
    read.query(
        "all",
        Query::with_repo("cold", "secret").build().expect("query"),
    );
    db.execute_as(USER, DB, &read.build())
        .await
        .expect_err("the copy of a private table is private");
}

/// The one dependent of the open default for a live name: a registration made
/// through the engine API, which never writes a catalogue row.
#[tokio::test]
async fn a_table_registered_through_the_engine_stays_open() {
    let db = fixture().await;
    db.get_db(DB)
        .expect("db")
        .create_table("main", "raw")
        .await
        .expect("engine registration");

    assert!(may_read(&db, DB, "main", "raw").await);
}
