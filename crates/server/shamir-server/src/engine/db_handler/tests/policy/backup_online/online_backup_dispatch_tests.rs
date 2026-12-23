//! Wire/dispatch round-trip for the node-local online-backup admin ops
//! (R2a step 3a, design `online-backup.md` §4.7 decision D6): each op is
//! built through `shamir-query-builder`, sent through the normal batch
//! entry (`ShamirDbHandler::execute`), and asserted to reach the registry
//! boundary — a stub `OnlineBackupAdminPort` installed on the engine — and
//! to return the standard single-record admin response.
//!
//! The superuser bridge (`entry.op.is_admin()`, `handler.rs`) must admit a
//! superuser session for all three ops; a non-superuser session is refused
//! before dispatch. The follower refusal for `StartBackup`/`CancelBackup`
//! lives in the read-only-replica gate (`online_backup_follower_read_only`);
//! `BackupStatus` is allowed anywhere.

use std::sync::Arc;

use async_trait::async_trait;
use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::session::{Session, SessionPermissions};

use shamir_db::ShamirDb;
use shamir_db::{OnlineBackupAdminError, OnlineBackupAdminPort};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl::{backup_status, cancel_backup, start_backup};
use shamir_query_types::read::receipts::{
    BackupProgress, BackupReceiptDto, CancelBackupReceipt, StartBackupReceipt, StatusBackupReceipt,
    TypedReplyDto,
};
use shamir_query_types::read::OpSlot;
use shamir_query_types::read::QueryRecord;
use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;

use crate::db_handler::config::NodeMode;
use crate::db_handler::execute::ExecuteCtx;
use crate::db_handler::handler::{DbResponse, ShamirDbHandler};
use crate::version::CURRENT_QUERY_LANG_VERSION;

/// What the stub port observed at the registry boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Call {
    Start(String),
    Status,
    Cancel,
}

/// Records the dispatch; answers with fixed records so the response shape
/// can be asserted without a real backup run.
#[derive(Default)]
struct StubPort {
    calls: std::sync::Mutex<Vec<Call>>,
}

impl StubPort {
    fn record(&self, call: Call) {
        self.calls.lock().expect("stub lock").push(call);
    }
}

#[async_trait]
impl OnlineBackupAdminPort for StubPort {
    async fn start(&self, to: String) -> Result<QueryValue, OnlineBackupAdminError> {
        self.record(Call::Start(to.clone()));
        let mut value = new_map();
        value.insert("backup_id".to_string(), QueryValue::Str("ob-1".into()));
        value.insert("destination".to_string(), QueryValue::Str(to));
        Ok(QueryValue::Map(value))
    }

    async fn status(&self) -> Result<QueryValue, OnlineBackupAdminError> {
        self.record(Call::Status);
        let mut value = new_map();
        value.insert("backup_id".to_string(), QueryValue::Str("ob-1".into()));
        value.insert(
            "destination".to_string(),
            QueryValue::Str("/backups".into()),
        );
        value.insert(
            "started_at_unix_ns".to_string(),
            QueryValue::Str("123".into()),
        );
        value.insert("running".to_string(), QueryValue::Bool(false));
        value.insert("cancel_requested".to_string(), QueryValue::Bool(false));
        value.insert("stage".to_string(), QueryValue::Str("Idle".into()));
        let mut progress = new_map();
        progress.insert("stage".to_string(), QueryValue::Str("Idle".into()));
        progress.insert(
            "started_at_unix_ns".to_string(),
            QueryValue::Str("0".into()),
        );
        progress.insert("per_repo".to_string(), QueryValue::List(Vec::new()));
        value.insert("progress".to_string(), QueryValue::Map(progress));
        value.insert("excluded_repos".to_string(), QueryValue::List(Vec::new()));
        value.insert("repos_in_snapshot".to_string(), QueryValue::Int(0));
        value.insert("repos_created_during".to_string(), QueryValue::Int(0));
        Ok(QueryValue::Map(value))
    }

    async fn cancel(&self) -> Result<QueryValue, OnlineBackupAdminError> {
        self.record(Call::Cancel);
        let mut value = new_map();
        value.insert("cancelled".to_string(), QueryValue::Bool(false));
        Ok(QueryValue::Map(value))
    }
}

fn superuser_session() -> Session {
    Session::new(
        [0xAB; 16],
        "alice".into(),
        SessionPermissions::new(true, false, vec!["read_write".into()]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0u8; 32],
        UnixNanos::now().as_u64(),
    )
}

fn plain_session() -> Session {
    Session::new(
        [0xCD; 16],
        "bob".into(),
        SessionPermissions::new(false, false, vec!["read_write".into()]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0u8; 32],
        UnixNanos::now().as_u64(),
    )
}

/// In-memory engine with database `app` created on the engine and the
/// stub port installed. The handler resolves the addressed database before
/// the admin dispatch reaches the stub port, so the catalogue row for
/// `app` must exist; no journal/repo is touched, so the in-memory system
/// store suffices (engine tests create databases on `init_memory` too).
async fn build_handler() -> (ShamirDbHandler, Arc<StubPort>) {
    let shamir = ShamirDb::init_memory().await.expect("init shamir");
    shamir.create_db("app").await.expect("create app db");
    let stub = Arc::new(StubPort::default());
    shamir.set_online_backup_admin_port(Arc::clone(&stub) as Arc<dyn OnlineBackupAdminPort>);
    (ShamirDbHandler::new(Arc::new(shamir)), stub)
}

fn single_op_batch(
    alias: &str,
    op: shamir_query_types::batch::BatchOp,
) -> shamir_query_builder::BatchRequest {
    let mut b = Batch::new();
    b.op(alias, op);
    b.build()
}

/// Pull the single typed reply record out of a successful single-alias
/// response.
fn typed_reply(resp: DbResponse) -> TypedReplyDto {
    match resp {
        DbResponse::Batch { mut response } => {
            let mut result = response
                .results
                .shift_remove(&OpSlot(0))
                .expect("alias present");
            match result.records.pop() {
                Some(QueryRecord::TypedReply(reply)) => *reply,
                other => panic!("expected one typed reply record, got: {other:?}"),
            }
        }
        other => panic!("expected success, got: {other:?}"),
    }
}

#[tokio::test]
async fn start_backup_round_trips_to_registry_boundary() {
    let (handler, stub) = build_handler().await;
    let conn = ConnectionServices::without_push(0);
    let batch = single_op_batch("start", start_backup("backup-root".to_string()));

    let resp = handler
        .execute_with_rid(
            &ExecuteCtx::new(&superuser_session(), &conn, None),
            CURRENT_QUERY_LANG_VERSION,
            "app",
            batch,
        )
        .await;

    let reply = typed_reply(resp);
    assert_eq!(
        stub.calls.lock().expect("stub lock").as_slice(),
        [Call::Start("backup-root".to_string())]
    );
    assert_eq!(
        reply,
        TypedReplyDto::BackupReceipt(BackupReceiptDto::Start(StartBackupReceipt {
            backup_id: "ob-1".into(),
            destination: "backup-root".into()
        }))
    );
}

#[tokio::test]
async fn backup_status_round_trips_to_registry_boundary() {
    let (handler, stub) = build_handler().await;
    let conn = ConnectionServices::without_push(0);
    let batch = single_op_batch("status", backup_status());

    let resp = handler
        .execute_with_rid(
            &ExecuteCtx::new(&superuser_session(), &conn, None),
            CURRENT_QUERY_LANG_VERSION,
            "app",
            batch,
        )
        .await;

    let reply = typed_reply(resp);
    assert_eq!(
        stub.calls.lock().expect("stub lock").as_slice(),
        [Call::Status]
    );
    assert_eq!(
        reply,
        TypedReplyDto::BackupReceipt(BackupReceiptDto::Status(Box::new(StatusBackupReceipt {
            backup_id: "ob-1".into(),
            destination: "/backups".into(),
            dest_dir: None,
            started_at_unix_ns: "123".into(),
            running: false,
            cancel_requested: false,
            stage: "Idle".into(),
            progress: BackupProgress {
                stage: "Idle".into(),
                failed_stage: None,
                started_at_unix_ns: "0".into(),
                per_repo: Vec::new(),
                last_error: None
            },
            excluded_repos: Vec::new(),
            repos_in_snapshot: 0,
            repos_created_during: 0,
            last_error: None,
            schedule: None
        })))
    );
}

#[tokio::test]
async fn cancel_backup_round_trips_to_registry_boundary() {
    let (handler, stub) = build_handler().await;
    let conn = ConnectionServices::without_push(0);
    let batch = single_op_batch("cancel", cancel_backup());

    let resp = handler
        .execute_with_rid(
            &ExecuteCtx::new(&superuser_session(), &conn, None),
            CURRENT_QUERY_LANG_VERSION,
            "app",
            batch,
        )
        .await;

    let reply = typed_reply(resp);
    assert_eq!(
        stub.calls.lock().expect("stub lock").as_slice(),
        [Call::Cancel]
    );
    assert_eq!(
        reply,
        TypedReplyDto::BackupReceipt(BackupReceiptDto::Cancel(CancelBackupReceipt {
            cancelled: false
        }))
    );
}

/// The superuser bridge covers all three ops: a non-superuser session is
/// refused before dispatch (the stub sees nothing).
#[tokio::test]
async fn non_superuser_is_refused_before_dispatch() {
    let (handler, stub) = build_handler().await;
    let conn = ConnectionServices::without_push(0);
    let batch = single_op_batch("status", backup_status());

    let resp = handler
        .execute_with_rid(
            &ExecuteCtx::new(&plain_session(), &conn, None),
            CURRENT_QUERY_LANG_VERSION,
            "app",
            batch,
        )
        .await;

    match resp {
        DbResponse::Error { fault } => {
            let (code, _message) = crate::db_handler::db_fault_parts(&fault);
            assert_eq!(code, "permission_denied")
        }
        other => panic!("non-superuser must be refused, got: {other:?}"),
    }
    assert!(stub.calls.lock().expect("stub lock").is_empty());
}

/// Follower refusal: `BackupStatus` is allowed on a read-only replica, and
/// the write arms carry the stable `online_backup_follower_read_only` code.
#[tokio::test]
async fn follower_allows_status_but_refuses_start_and_cancel() {
    let (handler, _stub) = build_handler().await;
    let follower = handler.with_node_mode(NodeMode::ReadOnly);
    let conn = ConnectionServices::without_push(0);
    let session = superuser_session();

    let status = follower
        .execute_with_rid(
            &ExecuteCtx::new(&session, &conn, None),
            CURRENT_QUERY_LANG_VERSION,
            "app",
            single_op_batch("status", backup_status()),
        )
        .await;
    assert!(
        matches!(status, DbResponse::Batch { .. }),
        "status must pass on a follower"
    );

    for (alias, op) in [
        ("start", start_backup("backup-root")),
        ("cancel", cancel_backup()),
    ] {
        let resp = follower
            .execute_with_rid(
                &ExecuteCtx::new(&session, &conn, None),
                CURRENT_QUERY_LANG_VERSION,
                "app",
                single_op_batch(alias, op),
            )
            .await;
        match resp {
            DbResponse::Error { fault } => {
                let (code, message) = crate::db_handler::db_fault_parts(&fault);
                assert_eq!(
                    code, "online_backup_follower_read_only",
                    "message: {message}"
                );
            }
            other => panic!("follower must refuse {alias}, got: {other:?}"),
        }
    }
}
