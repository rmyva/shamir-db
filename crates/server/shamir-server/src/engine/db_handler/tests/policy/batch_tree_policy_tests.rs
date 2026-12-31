//! Leaf-level wire policy checks over mixed Batch/ForEach trees.

use std::rc::Rc;
use std::sync::Arc;

use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::session::{Session, SessionPermissions};
use shamir_db::access::{principal64, Actor};
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl::{describe_table, drop_table};
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::doc;
use shamir_query_builder::query::Query;
use shamir_query_builder::val::lit;
use shamir_query_builder::write::insert;
use shamir_query_builder::{
    cancel_cursor_admin, cancel_request, cancel_tx, list_activity, list_shape_stats,
    reset_shape_stats,
};
use shamir_query_types::admin::{
    ActivityKind, ActivityScope, DropTableOp, ListActivityReq, ListShapeStatsReq, RequestExecId,
    ResetShapeStatsReq,
};
use shamir_query_types::batch::{BatchOp, BatchRequest};
use shamir_query_types::hmac::{canonical_batch_op, compute_tag_hex};
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::FieldId;
use shamir_query_types::read::OpSlot;
use shamir_query_types::read::ScopeTable;
use shamir_query_types::wire::CursorId;

use crate::db_handler::config::NodeMode;
use crate::db_handler::declare_live_scopes;
use crate::db_handler::execute::ExecuteCtx;
use crate::db_handler::handler::{DbResponse, ShamirDbHandler};
use crate::version::CURRENT_QUERY_LANG_VERSION;

fn session(superuser: bool) -> Session {
    Session::new(
        [0xAB; 16],
        "alice".into(),
        SessionPermissions::new(superuser, false, vec!["read_write".into()]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0; 32],
        0,
    )
}

async fn fixture(mode: NodeMode) -> (Arc<ShamirDb>, ShamirDbHandler) {
    let db = ShamirDb::init_memory().await.expect("init memory database");
    let owner = Actor::User(principal64([0xAB; 16]));
    db.create_db_as("app", owner.clone())
        .await
        .expect("create_db");
    db.add_repo_as(
        "app",
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items")),
        owner,
    )
    .await
    .expect("add repo");
    let db = Arc::new(db);
    let handler = ShamirDbHandler::new(db.clone()).with_node_mode(mode);
    (db, handler)
}

/// Resolver + wire scope fence for `app/main` (field `id`), built through
/// the public write-admission path; every field-bearing root batch carries
/// the returned scope, and nested bodies inherit it.
async fn repo_scope(db: &Arc<ShamirDb>) -> (Rc<dyn FieldResolver>, ScopeTable) {
    let instance = db
        .get_db("app")
        .expect("db exists")
        .get_repo("main")
        .expect("repo exists");
    let permit = instance
        .write_domain()
        .admit()
        .await
        .expect("write admission");
    let fence = instance
        .dictionary_incarnation_admitted(&permit)
        .await
        .expect("dictionary fence");
    let mgr = instance.repo_interner().await.expect("repo interner");
    let interner = mgr.get().await.expect("interner");
    let key = interner.touch_ind("id").expect("interner touch").into_key();
    let id = FieldId::new(key.id()).expect("interner issued a zero id");
    let mut dict = LocalFieldDictionary::new();
    dict.touch("id", id).expect("dictionary touch");
    (
        Rc::new(dict),
        ScopeTable {
            repo: "main".to_string(),
            incarnation: fence.incarnation.to_vec(),
        },
    )
}

fn destructive(tag: Option<&str>) -> BatchRequest {
    let mut batch = Batch::new();
    let op = if let Some(tag) = tag {
        drop_table("items")
            .repo("main")
            .hmac(tag)
            .build()
            .expect("build drop table")
    } else {
        // Unsigned on purpose: the builder requires a tag, so strip it.
        match drop_table("items")
            .repo("main")
            .hmac("unused")
            .build()
            .expect("build drop table")
        {
            shamir_query_types::batch::BatchOp::DropTable(mut unsigned) => {
                unsigned.hmac = None;
                shamir_query_types::batch::BatchOp::DropTable(unsigned)
            }
            other => other,
        }
    };
    batch.drop_table("destroy", op);
    batch.build()
}

fn nested(inner: BatchRequest, levels: usize) -> BatchRequest {
    let mut inner = inner;
    for level in 0..levels {
        let mut outer = Batch::new();
        if level % 2 == 0 {
            // Exactly one iteration: a valid tag must cause real execution,
            // not merely acceptance of an empty loop.
            outer.for_each("loop", vec![lit(1)], 0, inner);
        } else {
            outer.sub_batch_no_bind("body", inner);
        }
        inner = outer.build();
    }
    inner
}

/// Executing nested Batch/ForEach levels builds deep async frames that exceed the 2 MiB
/// test-thread stack in debug builds, so every test body runs on a roomy thread.
fn on_big_stack<F, Fut>(body: F)
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()>,
{
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("test runtime")
                .block_on(body())
        })
        .expect("spawn big-stack test thread")
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
}

async fn execute(
    handler: &ShamirDbHandler,
    session: &Session,
    mut batch: BatchRequest,
) -> DbResponse {
    declare_live_scopes(handler.db(), "app", &mut batch).await;
    handler
        .execute_with_rid(
            &ExecuteCtx::new(session, &ConnectionServices::without_push(0), None),
            CURRENT_QUERY_LANG_VERSION,
            "app",
            batch,
        )
        .await
}

fn error(response: DbResponse, expected: &str, _alias: &str) {
    match response {
        DbResponse::Error { fault } => {
            let (code, message) = crate::db_handler::db_fault_parts(&fault);
            assert_eq!(code, expected, "{message}");
            // Quoted, so a container message that merely says "is a write" cannot match.
        }
        other => panic!("expected {expected}, got {other:?}"),
    }
}

fn accepted(response: DbResponse, alias: &str, leaves: &[u64]) {
    let _ = alias;
    match response {
        DbResponse::Batch { response } => {
            let result = response
                .results
                .get(&OpSlot(0))
                .expect("returned root result");
            assert!(!result.skipped, "root must execute");
            // Sub-batches key their result maps by op slot; ForEach carries
            // one such map per iteration. Inspect those actual shapes.
            let mut pending = vec![result.value.as_ref().expect("nested result value")];
            let mut found = vec![false; leaves.len()];
            while let Some(value) = pending.pop() {
                match value {
                    QueryResultValue::SubBatch(map) => {
                        for (slot, sub) in map {
                            if let Some(index) = leaves.iter().position(|leaf| *leaf == slot.0) {
                                found[index] = true;
                            }
                            if let Some(nested) = sub.value.as_ref() {
                                pending.push(nested);
                            }
                        }
                    }
                    QueryResultValue::Loop(iterations) => {
                        for iteration in iterations {
                            for (slot, sub) in iteration {
                                if let Some(index) = leaves.iter().position(|leaf| *leaf == slot.0)
                                {
                                    found[index] = true;
                                }
                                if let Some(nested) = sub.value.as_ref() {
                                    pending.push(nested);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            assert!(found.iter().all(|found| *found), "missing nested leaves");
        }
        other => panic!("expected executed batch, got {other:?}"),
    }
}

async fn non_superuser_nested_admin_rejected_at_one_and_three_levels_body() {
    let (db, handler) = fixture(NodeMode::ReadWrite).await;
    let session = session(false);
    for levels in [1, 3] {
        error(
            execute(&handler, &session, nested(destructive(None), levels)).await,
            "permission_denied",
            "destroy",
        );
        assert!(db.get_table("app", "main", "items").await.is_ok());
    }
}

async fn tx_execute_rejects_nested_admin_before_execution_body() {
    let (db, handler) = fixture(NodeMode::ReadWrite).await;
    let session = session(false);
    let handle = match handler
        .tx_begin(&session, CURRENT_QUERY_LANG_VERSION, "app", "main", None)
        .await
    {
        DbResponse::TxOpened { tx_handle, .. } => tx_handle,
        other => panic!("expected open transaction, got {other:?}"),
    };
    for levels in [1, 3] {
        error(
            handler
                .tx_execute(
                    &session,
                    CURRENT_QUERY_LANG_VERSION,
                    "app",
                    handle,
                    nested(destructive(None), levels),
                )
                .await,
            "permission_denied",
            "destroy",
        );
    }
    assert!(db.get_table("app", "main", "items").await.is_ok());
    // Release the real transaction's guard rather than leaving it parked.
    let response = handler.tx_rollback(&session, "app", handle).await;
    assert!(
        matches!(response, DbResponse::TxRolledBack { .. }),
        "{response:?}",
    );
}

async fn superuser_nested_drop_requires_correct_hmac_and_executes_body() {
    let (db, handler) = fixture(NodeMode::ReadWrite).await;
    let session = session(true);
    error(
        execute(&handler, &session, nested(destructive(None), 3)).await,
        "hmac_required",
        "destroy",
    );
    assert!(db.get_table("app", "main", "items").await.is_ok());
    let wrong_op = BatchOp::DropTable(DropTableOp {
        drop_table: "different_table".into(),
        repo: "main".into(),
        hmac: None,
        if_exists: false,
        cascade: false,
    });
    let wrong = compute_tag_hex(
        &session.hmac_key(),
        &canonical_batch_op("app", &wrong_op).expect("drop-table canonical form"),
    );
    for tag in ["not-hex", wrong.as_str()] {
        error(
            execute(&handler, &session, nested(destructive(Some(tag)), 3)).await,
            "hmac_mismatch",
            "destroy",
        );
        assert!(db.get_table("app", "main", "items").await.is_ok());
    }
    let op = BatchOp::DropTable(DropTableOp {
        drop_table: "items".into(),
        repo: "main".into(),
        hmac: None,
        if_exists: false,
        cascade: false,
    });
    let tag = compute_tag_hex(
        &session.hmac_key(),
        &canonical_batch_op("app", &op).expect("drop-table canonical form"),
    );
    accepted(
        execute(&handler, &session, nested(destructive(Some(&tag)), 3)).await,
        "loop",
        &[0],
    );
    assert!(
        db.get_table("app", "main", "items").await.is_err(),
        "accepted nested drop must actually remove the table",
    );
}

async fn non_superuser_data_only_sub_batch_executes_write_body() {
    let (db, handler) = fixture(NodeMode::ReadWrite).await;
    let session = session(false);
    let (resolver, scope) = repo_scope(&db).await;
    let mut inner = Batch::new();
    inner
        .try_insert(
            "write",
            insert("items").row(doc! { "id" => "k1" }),
            resolver.as_ref(),
        )
        .expect("insert registers");
    let mut outer = Batch::new();
    outer.scopes([scope]);
    outer.sub_batch_no_bind("body", inner.build());
    accepted(
        execute(&handler, &session, outer.build()).await,
        "body",
        &[0],
    );
    let mut read = Batch::new();
    read.try_query("read", Query::from("items"))
        .expect("query registers");
    match execute(&handler, &session, read.build()).await {
        DbResponse::Batch { response } => {
            assert_eq!(response.results[&OpSlot(0)].records.len(), 1)
        }
        other => panic!("expected persisted nested insert, got {other:?}"),
    }
}

async fn readonly_nested_reads_and_exempt_admin_leaf_are_accepted_body() {
    let (_, handler) = fixture(NodeMode::ReadOnly).await;
    let session = session(false);
    let mut inner = Batch::new();
    inner
        .try_query("read", Query::from("items"))
        .expect("query registers");
    inner.describe_table("describe", describe_table("items").repo("main"));
    accepted(
        execute(&handler, &session, nested(inner.build(), 3)).await,
        "loop",
        &[0, 1],
    );
}

async fn readonly_nested_write_reports_leaf_alias_body() {
    let (_, handler) = fixture(NodeMode::ReadOnly).await;
    let session = session(false);
    let mut inner = Batch::new();
    inner
        .try_insert("write", insert("items").row(doc! { "id" => "k1" }), &dict())
        .expect("insert registers");
    error(
        execute(&handler, &session, nested(inner.build(), 3)).await,
        "read_only_replica",
        "write",
    );
    let mut read = Batch::new();
    read.try_query("read", Query::from("items"))
        .expect("query registers");
    match execute(&handler, &session, read.build()).await {
        DbResponse::Batch { response } => {
            assert!(response.results[&OpSlot(0)].records.is_empty())
        }
        other => panic!("expected unchanged table after rejection, got {other:?}"),
    }
}

/// Each of these stands alone in its batch. In a body it ran instead of the
/// whole batch, and what stood beside it was dropped without a word.
async fn nested_control_operation_is_refused_body() {
    let (_, handler) = fixture(NodeMode::ReadWrite).await;
    let session = session(true);
    let controls = [
        list_activity(ListActivityReq {
            scope: ActivityScope::Own,
            kind: ActivityKind::Requests,
            limit: None,
            continuation: None,
        }),
        cancel_request(RequestExecId(7)),
        cancel_tx(7),
        cancel_cursor_admin(CursorId(7)),
        list_shape_stats(ListShapeStatsReq {
            repo: "main".into(),
            limit: None,
        }),
        reset_shape_stats(ResetShapeStatsReq {
            repo: "main".into(),
        }),
    ];
    for control in controls {
        let mut inner = Batch::new();
        inner
            .try_insert("write", insert("items").row(doc! { "id" => "k1" }), &dict())
            .expect("insert registers");
        inner.op("control", control);
        let inner = inner.build();
        let mut in_batch = Batch::new();
        in_batch.sub_batch_no_bind("body", inner.clone());
        // In a loop, in a batch, and in a loop within a batch.
        for batch in [
            nested(inner.clone(), 1),
            in_batch.build(),
            nested(inner.clone(), 2),
        ] {
            error(
                execute(&handler, &session, batch).await,
                "invalid_request",
                "control",
            );
        }
    }
    let mut read = Batch::new();
    read.try_query("read", Query::from("items"))
        .expect("query registers");
    match execute(&handler, &session, read.build()).await {
        DbResponse::Batch { response } => {
            assert!(response.results[&OpSlot(0)].records.is_empty())
        }
        other => panic!("expected an unchanged table, got {other:?}"),
    }
}

#[test]
fn nested_control_operation_is_refused() {
    on_big_stack(nested_control_operation_is_refused_body);
}

#[test]
fn non_superuser_nested_admin_rejected_at_one_and_three_levels() {
    on_big_stack(non_superuser_nested_admin_rejected_at_one_and_three_levels_body);
}

#[test]
fn tx_execute_rejects_nested_admin_before_execution() {
    on_big_stack(tx_execute_rejects_nested_admin_before_execution_body);
}

fn foreach_drop(tag: Option<&str>) -> BatchRequest {
    let mut body = Batch::new();
    let op = if let Some(tag) = tag {
        drop_table("items")
            .repo("main")
            .hmac(tag)
            .build()
            .expect("build drop table")
    } else {
        BatchOp::DropTable(DropTableOp {
            drop_table: "items".into(),
            repo: "main".into(),
            hmac: None,
            if_exists: false,
            cascade: false,
        })
    };
    body.drop_table("destroy", op);
    let mut outer = Batch::new();
    outer.for_each("loop", vec![lit(1)], 0, body.build());
    outer.build()
}

async fn superuser_foreach_drop_requires_unresolved_template_hmac_body() {
    let (db, handler) = fixture(NodeMode::ReadWrite).await;
    let session = session(true);
    error(
        execute(&handler, &session, foreach_drop(None)).await,
        "hmac_required",
        "destroy",
    );
    assert!(db.get_table("app", "main", "items").await.is_ok());

    let wrong_op = BatchOp::DropTable(DropTableOp {
        drop_table: "other".into(),
        repo: "main".into(),
        hmac: None,
        if_exists: false,
        cascade: false,
    });
    let wrong = compute_tag_hex(
        &session.hmac_key(),
        &canonical_batch_op("app", &wrong_op).expect("canonical drop table"),
    );
    error(
        execute(&handler, &session, foreach_drop(Some(&wrong))).await,
        "hmac_mismatch",
        "destroy",
    );
    assert!(db.get_table("app", "main", "items").await.is_ok());

    let op = BatchOp::DropTable(DropTableOp {
        drop_table: "items".into(),
        repo: "main".into(),
        hmac: None,
        if_exists: false,
        cascade: false,
    });
    let valid = compute_tag_hex(
        &session.hmac_key(),
        &canonical_batch_op("app", &op).expect("canonical drop table"),
    );
    accepted(
        execute(&handler, &session, foreach_drop(Some(&valid))).await,
        "loop",
        &[0],
    );
    assert!(db.get_table("app", "main", "items").await.is_err());
}

#[test]
fn rv_query_types_a3d93402_foreach_template_hmac_checked_before_iteration() {
    on_big_stack(superuser_foreach_drop_requires_unresolved_template_hmac_body);
}

#[test]
fn superuser_nested_drop_requires_correct_hmac_and_executes() {
    on_big_stack(superuser_nested_drop_requires_correct_hmac_and_executes_body);
}

#[test]
fn non_superuser_data_only_sub_batch_executes_write() {
    on_big_stack(non_superuser_data_only_sub_batch_executes_write_body);
}

#[test]
fn readonly_nested_reads_and_exempt_admin_leaf_are_accepted() {
    on_big_stack(readonly_nested_reads_and_exempt_admin_leaf_are_accepted_body);
}

#[test]
fn readonly_nested_write_reports_leaf_alias() {
    on_big_stack(readonly_nested_write_reports_leaf_alias_body);
}

fn dict() -> LocalFieldDictionary {
    let mut dict = LocalFieldDictionary::new();
    dict.touch("id", FieldId::new(1).expect("nonzero field id"))
        .expect("dictionary touch");
    dict
}
