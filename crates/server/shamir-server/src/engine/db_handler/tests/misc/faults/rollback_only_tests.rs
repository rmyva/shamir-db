//! A refused batch that staged writes: the handle only rolls back.

use std::sync::Arc;

use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::session::{Session, SessionPermissions};
use shamir_db::access::{principal64, Actor};
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::query::Query;
use shamir_query_builder::write::{doc, insert};
use shamir_query_types::batch::BatchRequest;
use shamir_query_types::read::OpSlot;
use shamir_query_types::wire::WireFaultCode;

use crate::db_handler::declare_live_scopes;
use crate::db_handler::handler::{DbResponse, ShamirDbHandler};
use crate::db_handler::tests::handlers::scope_helpers::repo_scope_and_dict;
use crate::version::CURRENT_QUERY_LANG_VERSION;

fn assert_fault(response: DbResponse, code: WireFaultCode) {
    assert!(
        matches!(&response, DbResponse::Error { fault } if fault.code == code),
        "expected {code:?}, got {response:?}"
    );
}

async fn run(handler: &ShamirDbHandler, session: &Session, handle: u64) {
    let (dict, scope) = repo_scope_and_dict(handler.db(), "app", "main", &["marker"]).await;

    // An insert stages, then a transactional sub-batch is refused.
    let mut body = Batch::new();
    body.transactional();
    body.try_query("q", Query::from("items")).unwrap();
    let mut batch = Batch::new();
    batch.scopes([scope]);
    let ins = batch
        .try_insert(
            "ins",
            insert("items").row(doc().set("marker", "half").unwrap()),
            &dict,
        )
        .unwrap();
    let sub = batch.sub_batch_no_bind("sub", body.build());
    batch.after(&sub, &ins);
    let response = execute(handler, session, handle, batch.build()).await;
    assert!(matches!(response, DbResponse::Error { .. }), "{response:?}");

    let mut next = Batch::new();
    next.try_query("q", Query::from("items")).unwrap();
    let mut tiny = next.build();
    assert_fault(
        execute(handler, session, handle, tiny.clone()).await,
        WireFaultCode::TxRollbackOnly,
    );
    // A tiny result limit does not hide it behind `result_too_large`.
    tiny.limits.max_result_size = 1;
    assert_fault(
        execute(handler, session, handle, tiny).await,
        WireFaultCode::TxRollbackOnly,
    );
    assert_fault(
        handler.tx_commit(session, "app", handle).await,
        WireFaultCode::TxRollbackOnly,
    );
    // The refused commit left the handle parked.
    let rolled_back = handler.tx_rollback(session, "app", handle).await;
    assert!(
        matches!(rolled_back, DbResponse::TxRolledBack { .. }),
        "{rolled_back:?}"
    );

    let mut read = Batch::new();
    read.try_query("q", Query::from("items")).unwrap();
    let response = handler
        .db()
        .execute_as(Actor::System, "app", &read.build())
        .await
        .expect("read");
    assert!(response.results[&OpSlot(0)].records.is_empty());
}

async fn execute(
    handler: &ShamirDbHandler,
    session: &Session,
    handle: u64,
    mut batch: BatchRequest,
) -> DbResponse {
    declare_live_scopes(handler.db(), "app", &mut batch).await;
    handler
        .tx_execute(session, CURRENT_QUERY_LANG_VERSION, "app", handle, batch)
        .await
}

// Without the mark the commit answers `TxCommitted` and stores the insert.
#[test]
fn a_refused_batch_leaves_only_rollback() {
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("test runtime")
                .block_on(async {
                    let session = Session::new(
                        [0xAB; 16],
                        "alice".into(),
                        SessionPermissions::new(false, false, vec!["read_write".into()]),
                        TransportKind::Tcp,
                        BindingMode::TlsExporter,
                        [0; 32],
                        0,
                    );
                    let db = ShamirDb::init_memory().await.expect("init memory database");
                    let owner = Actor::User(principal64(session.user_id));
                    db.create_db_as("app", owner.clone())
                        .await
                        .expect("create_db");
                    db.add_repo_as(
                        "app",
                        RepoConfig::new("main", BoxRepoFactory::in_memory())
                            .add_table(TableConfig::new("items")),
                        owner,
                    )
                    .await
                    .expect("add repo");
                    let handler = ShamirDbHandler::new(Arc::new(db));
                    let opened = handler
                        .tx_begin(&session, CURRENT_QUERY_LANG_VERSION, "app", "main", None)
                        .await;
                    let DbResponse::TxOpened { tx_handle, .. } = opened else {
                        panic!("begin: {opened:?}");
                    };
                    run(&handler, &session, tx_handle).await;
                });
        })
        .expect("spawn test thread")
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
}
