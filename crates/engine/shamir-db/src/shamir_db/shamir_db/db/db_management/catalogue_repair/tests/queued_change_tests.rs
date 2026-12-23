//! A rename or drop whose request is given up while it still waits for its
//! turn is not carried out, and one the caller may not make waits for nothing.

use std::sync::Arc;
use std::time::Duration;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_types::batch::{BatchError, BatchOp, BatchRequest, ExecPolicy};
use shamir_tx::CancelHandle;

use crate::access::{Actor, ResourceMeta, ResourcePath};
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

/// Send `op`, give the request up while it waits for the control lock, and
/// return what it answered once the lock is free.
async fn given_up(db: &ShamirDb, serving: &str, op: BatchOp) -> Result<(), BatchError> {
    let cancel = Arc::new(CancelHandle::default());
    let options = AdminExecOptions {
        policy: ExecPolicy::EMBEDDED,
        repo_admin_observer: None,
        cancel: Some(Arc::clone(&cancel)),
    };
    let request = request(op);
    let control = db.lock_replication_control().await;
    let mut running =
        Box::pin(db.execute_with_admin_options(Actor::System, serving, &request, options));
    for _ in 0..64 {
        assert!(futures::poll!(&mut running).is_pending());
        tokio::task::yield_now().await;
    }
    cancel
        .try_cancel()
        .expect("nothing is claimed while the request waits");
    drop(control);
    running.await.map(|_| ())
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
        let answer = given_up(&db, serving, op).await;
        assert!(matches!(answer, Err(BatchError::Cancelled)), "{answer:?}");
        let app = db.get_db("a").expect("the database keeps its name");
        let mut tables = app.list_tables("main").expect("the repository stays");
        tables.sort();
        assert_eq!(tables, ["t", "u"]);
    }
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
