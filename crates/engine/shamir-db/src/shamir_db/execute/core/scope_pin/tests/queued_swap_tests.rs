//! A table swapped under a name between an operation's check and its write.
//! The control lock is fair, so a swap queued behind the authorization runs
//! before the write the operation then asks the lock for.

use std::future::Future;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::doc;
use shamir_query_builder::query::Query;
use shamir_query_builder::write::insert;
use shamir_query_types::batch::{BatchError, BatchRequest, TransactionStatus};
use shamir_query_types::wire::WireFaultCode;
use shamir_query_types::WriteOp;

use crate::access::{Action, Actor, ResourceMeta, ResourcePath};
use crate::engine::repo::{BoxRepoFactory, RepoConfig};
use crate::engine::table::TableConfig;
use crate::engine::validator::Validation;
use crate::shamir_db::dict_scope::field_scope;
use crate::shamir_db::execute::scope_pin::{NamePins, PinnedRepos};
use crate::ShamirDb;

const DB: &str = "testdb";
const USER: Actor = Actor::User(42);

fn owned(owner: Actor) -> ResourceMeta {
    ResourceMeta {
        owner,
        group: None,
        mode: 0o700,
    }
}

fn open_table() -> ResourcePath {
    ResourcePath::table(DB, "main", "open")
}

/// `open` belongs to the user, `secret` to `System` alone.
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
    for (path, meta) in [
        (ResourcePath::database(DB), ResourceMeta::open()),
        (ResourcePath::store(DB, "main"), ResourceMeta::open()),
        (open_table(), owned(USER)),
        (
            ResourcePath::table(DB, "main", "secret"),
            owned(Actor::System),
        ),
    ] {
        db.set_resource_meta(&path, &meta).await.expect("set meta");
    }
    for table in ["open", "secret"] {
        db.get_table(DB, "main", table).await.expect("open table");
    }
    db
}

/// Drives `execution` until only the control lock the test holds can move it.
async fn park<F: Future + Unpin>(execution: &mut F) {
    for _ in 0..64 {
        assert!(futures::poll!(&mut *execution).is_pending());
        tokio::task::yield_now().await;
    }
}

/// Run `request` as `USER`; between its authorization and its write drop
/// `open` and move `secret`, grants and all, into the name.
async fn swap_after_check(db: &ShamirDb, request: &BatchRequest) -> Result<(), BatchError> {
    let held = db.lock_replication_control().await;
    let mut execution = Box::pin(db.execute_as(USER, DB, request));
    park(&mut execution).await;
    let mut swapper = Box::pin(db.lock_replication_control());
    assert!(futures::poll!(&mut swapper).is_pending());
    drop(held);
    let control = tokio::select! {
        biased;
        control = &mut swapper => control,
        done = &mut execution => panic!("ran past the swap: {done:?}"),
    };
    assert!(db
        .drop_table_locked(DB, "main", "open", &control)
        .await
        .expect("drop"));
    db.rename_table_as_locked(DB, "main", "secret", "open", Actor::System, &control)
        .await
        .expect("rename");
    drop(control);
    execution.await.map(|_| ())
}

#[tokio::test]
async fn chmod_does_not_write_to_a_table_that_took_the_name_after_its_check() {
    let db = fixture().await;
    let mut batch = Batch::new();
    batch
        .try_op(
            "chmod",
            ddl::chmod(ddl::res::table(DB, "main", "open"), 0o777).hmac("x"),
        )
        .expect("chmod builds");

    let result = swap_after_check(&db, &batch.build()).await;

    let code = result.expect_err("the table was never authorized");
    assert_eq!(code.code(), Some("access_denied"));
    let meta = db.resource_meta(&open_table()).await.expect("meta");
    assert_eq!((meta.owner, meta.mode), (Actor::System, 0o700));
}

#[tokio::test]
async fn bind_validator_does_not_bind_a_table_that_took_the_name_after_its_check() {
    let db = fixture().await;
    db.register_native_validator("v", false, |_, _, _| Validation::accept())
        .await
        .expect("register");
    let mut batch = Batch::new();
    batch.bind_validator(
        "bind",
        ddl::bind_validator("v", "open")
            .db(DB)
            .ops([WriteOp::Insert]),
    );

    let result = swap_after_check(&db, &batch.build()).await;

    assert_eq!(
        result.expect_err("never authorized").code(),
        Some("access_denied")
    );
    let bindings = db.list_validator_bindings(DB, "main", "open").await;
    assert!(bindings.expect("bindings").is_empty());
}

/// A batch with DDL of its own re-authorizes a moved name, but the table it
/// already resolved has to be the one authorized.
#[tokio::test]
async fn reauthorization_covers_the_resolved_table_only() {
    let db = fixture().await;
    let mut batch = Batch::new();
    batch.create_table("gate", ddl::create_table("side").repo("main").build());
    batch.query("all", Query::from("open").build().expect("query"));
    let request = batch.build();
    let pinned = PinnedRepos::bind(db.get_db(DB).as_ref(), &request.scopes).expect("bind");
    let names = NamePins::new(&db, &USER, DB, &pinned, &request);
    names.capture(&open_table(), Action::Read);

    // The name resolves to the closed table, then moves on to an open one.
    db.drop_table(DB, "main", "open").await.expect("drop");
    db.rename_table(DB, "main", "secret", "open")
        .await
        .expect("rename");
    let closed = db.get_table(DB, "main", "open").await.expect("resolve");
    db.drop_table(DB, "main", "open").await.expect("drop");
    db.add_table(DB, "main", "open", false)
        .await
        .expect("create");
    db.set_resource_meta(&open_table(), &owned(USER))
        .await
        .expect("set meta");

    assert!(!names.is_current("main", "open", &closed));
    assert!(names.reauthorize("main", "open", &closed).await.is_err());
    let current = db.get_table(DB, "main", "open").await.expect("resolve");
    assert!(names.reauthorize("main", "open", &current).await.is_ok());
    assert!(names.is_current("main", "open", &current));
}

/// A parked transaction does not commit into a re-created table, even when
/// its actor holds the same rights on the new one (commit's identity check).
#[tokio::test]
async fn a_parked_transaction_does_not_commit_into_a_recreated_table() {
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
    let (mut tx, _snapshot, _repo) = db
        .tx_begin_as(USER, DB, "main", "snapshot")
        .await
        .expect("begin");
    db.tx_execute_as(USER, DB, &batch.build(), &mut tx)
        .await
        .expect("stage");

    db.drop_table(DB, "main", "open").await.expect("drop");
    db.add_table(DB, "main", "open", false)
        .await
        .expect("create");
    // Without this the commit's rights check refuses before the identity check.
    db.set_resource_meta(&open_table(), &owned(USER))
        .await
        .expect("set meta");
    let info = db
        .tx_commit_as(USER, DB, "main", tx)
        .await
        .expect("an outcome");

    assert_eq!(info.status, TransactionStatus::Aborted);
    assert_eq!(
        info.abort_code,
        Some(WireFaultCode::TableRenameInProgress as u64)
    );
    let mut count = Batch::new();
    count.query("all", Query::from("open").build().expect("query"));
    let response = db.execute(DB, &count.build()).await.expect("count");
    assert!(response
        .results
        .values()
        .all(|result| result.records.is_empty()));
}
