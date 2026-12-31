//! A rename, a drop or an index build whose request is given up while it still
//! waits for its turn is not carried out, and one the caller may not make waits
//! for nothing.

use std::sync::Arc;
use std::time::Duration;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_types::batch::{BatchError, BatchOp, BatchRequest, ExecPolicy};
use shamir_tx::CancelHandle;

use crate::access::{Actor, ResourceMeta, ResourcePath};
use crate::shamir_db::dict_scope::field_scope;
use crate::shamir_db::ShamirDb;
use crate::AdminExecOptions;

fn request(op: BatchOp) -> BatchRequest {
    let mut batch = Batch::new();
    batch.op("op", op);
    batch.try_build().expect("batch request encoding")
}

async fn fixture() -> ShamirDb {
    let db = ShamirDb::init_memory().await.unwrap();
    db.create_db("other").await.unwrap();
    db.create_db("a").await.unwrap();
    let mut batch = Batch::new();
    batch.create_repo("main", ddl::create_repo("main").tables(["t", "u"]));
    db.execute("a", &batch.try_build().expect("batch request encoding"))
        .await
        .unwrap();
    db
}

/// Send the request, which has to wait, and give it up. `then` runs before its
/// answer is asked for.
async fn given_up(
    db: &ShamirDb,
    serving: &str,
    request: &BatchRequest,
    then: impl FnOnce(),
) -> Result<(), BatchError> {
    let cancel = Arc::new(CancelHandle::default());
    let options = AdminExecOptions {
        policy: ExecPolicy::EMBEDDED,
        repo_admin_observer: None,
        cancel: Some(Arc::clone(&cancel)),
    };
    let mut running =
        Box::pin(db.execute_with_admin_options(Actor::System, serving, request, options));
    for _ in 0..64 {
        assert!(futures::poll!(&mut running).is_pending());
        tokio::task::yield_now().await;
    }
    cancel
        .try_cancel()
        .expect("nothing is claimed while the request waits");
    then();
    tokio::time::timeout(Duration::from_secs(60), running)
        .await
        .expect("the request waits on")
        .map(|_| ())
}

#[tokio::test]
async fn a_rename_or_drop_given_up_while_it_waits_changes_nothing() {
    let db = fixture().await;
    let ops = [
        ("a", ddl::rename_table("t", "t2").build()),
        ("a", ddl::drop_table("u").hmac("x").build().expect("op")),
        ("a", ddl::rename_repo("main", "moved").build()),
        ("other", ddl::rename_db("a", "b").build()),
        (
            "a",
            ddl::drop_repo("main")
                .hmac("x")
                .cascade()
                .build()
                .expect("op"),
        ),
        ("other", ddl::drop_db("a").hmac("x").build().expect("op")),
    ];
    for (serving, op) in ops {
        let control = db.lock_replication_control().await;
        let answer = given_up(&db, serving, &request(op), || drop(control)).await;
        assert!(matches!(answer, Err(BatchError::Cancelled)), "{answer:?}");
        let app = db.get_db("a").expect("the database keeps its name");
        let mut tables = app.list_tables("main").expect("the repository stays");
        tables.sort();
        assert_eq!(tables, ["t", "u"]);
    }
}

/// #2836 — an index build or rename waits until the drain has applied a commit
/// that broke off. The commit stays where it is, and the wait ends all the same.
///
/// Red while nothing but the drain ended that wait: the request hung, and with
/// it the stop of the server, which waits for its requests.
#[tokio::test]
async fn an_index_change_given_up_while_it_waits_for_the_drain_changes_nothing() {
    let db = fixture().await;
    let scope = field_scope(&db, "a", "main", &["n"]).await;
    let scoped = |op: BatchOp| {
        let mut batch = Batch::new();
        batch.scopes([scope.scope.clone()]);
        batch.op("op", op);
        batch.try_build().expect("batch request encoding")
    };
    let create = |name: &str| {
        let index = ddl::create_index(name, "t").field("n");
        index.build(scope.resolver.as_ref()).expect("op")
    };
    db.execute("a", &scoped(create("here"))).await.unwrap();

    let repo = db.get_db("a").unwrap().get_repo("main").unwrap();
    let table = repo.get_table("t").await.unwrap();
    let gate = repo.tx_gate().await.unwrap();
    let no_pass = repo.drainer().pause().acquire().await.expect("drain pause");
    let mut commit = gate.assign_next_version_guarded();
    commit.wal_accepted();
    let version = commit.version();
    drop(commit);
    assert_eq!(gate.unreplayed_commit(), Some(version));

    for op in [create("new"), ddl::rename_index("t", "here", "new").build()] {
        let answer = given_up(&db, "a", &scoped(op), || ()).await;
        assert!(matches!(answer, Err(BatchError::Cancelled)), "{answer:?}");
        assert!(table.index_exists("here").await);
        assert!(!table.index_exists("new").await);
    }

    // What the drain does with it; the changes left nothing in their own way.
    gate.complete_orphaned_post_wal(version);
    gate.mark_durable(version);
    gate.forget_orphaned_post_wal(version);
    drop(no_pass);
    for op in [
        create("new"),
        ddl::rename_index("t", "here", "there").build(),
    ] {
        db.execute("a", &scoped(op)).await.unwrap();
    }
    assert!(table.index_exists("new").await);
    assert!(table.index_exists("there").await);
}

#[tokio::test]
async fn a_rename_or_drop_of_a_database_is_refused_before_it_queues() {
    let db = fixture().await;
    db.set_resource_meta(&ResourcePath::database("other"), &ResourceMeta::open())
        .await
        .unwrap();
    let closed = ResourceMeta {
        owner: Actor::System,
        group: None,
        mode: 0o700,
    };
    db.set_resource_meta(&ResourcePath::database("a"), &closed)
        .await
        .unwrap();
    let _control = db.lock_replication_control().await;
    let ops = [
        ddl::rename_db("a", "b").build(),
        ddl::drop_db("a").hmac("x").build().expect("op"),
    ];
    for op in ops {
        let request = request(op);
        let answer = tokio::time::timeout(
            Duration::from_secs(60),
            db.execute_as(Actor::User(7), "other", &request),
        )
        .await
        .expect("the refusal waits for no lock");
        let refusal = answer.expect_err("not the owner");
        assert_eq!(refusal.code(), Some("access_denied"), "{refusal:?}");
    }
}
