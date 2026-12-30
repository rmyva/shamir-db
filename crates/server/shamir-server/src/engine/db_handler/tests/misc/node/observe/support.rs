//! A handler whose sources belong to the test, asked through the numeric codec.

use std::path::Path;
use std::sync::Arc;

use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::dispatch::RequestHandler;
use shamir_connect::server::session::{Session, SessionPermissions};
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::wire::admin::read_log;
use shamir_query_types::admin::observe::{ReadLogReply, ReadLogReq};
use shamir_query_types::batch::{BatchOp, BatchRequest};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{DbRequest, DbResponse, WireFaultCode};
use shamir_server_security::ops::LogFileSource;

use crate::config::LoggingConfig;
use crate::db_handler::{ServerReads, ShamirDbHandler};
use crate::version::CURRENT_QUERY_LANG_VERSION;

pub(in super::super) const DB: &str = "app";

pub(in super::super) fn session(superuser: bool) -> Session {
    let mut session = Session::new(
        [0xCD; 16],
        "operator".into(),
        SessionPermissions::new(superuser, false, vec!["read_write".into()]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0; 32],
        1_000_000,
    );
    session.session_id = [0xB7; 32];
    session
}

pub(in super::super) async fn handler(reads: ServerReads) -> ShamirDbHandler {
    let db = ShamirDb::init_memory()
        .await
        .expect("an in-memory database");
    ShamirDbHandler::new(Arc::new(db)).with_server_reads(reads)
}

pub(in super::super) fn alone(op: BatchOp) -> BatchRequest {
    let mut batch = Batch::new();
    batch.op("read", op);
    batch.build()
}

pub(in super::super) fn execute(batch: BatchRequest) -> DbRequest {
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: DB.into(),
        batch,
    }
}

/// The reply and the number of its bytes.
pub(in super::super) async fn answer(
    handler: &ShamirDbHandler,
    session: &Session,
    request: &DbRequest,
) -> (DbResponse, usize) {
    let bytes = wire_encode(request).expect("the request is written");
    let reply = handler
        .handle(session, &bytes, &ConnectionServices::without_push(0))
        .await
        .expect("the handler answers");
    (wire_decode(&reply).expect("the reply is read"), reply.len())
}

/// The code of the refusal of `request`.
pub(in super::super) async fn refused(
    handler: &ShamirDbHandler,
    session: &Session,
    request: &DbRequest,
) -> WireFaultCode {
    match answer(handler, session, request).await.0 {
        DbResponse::Error { fault } => fault.code,
        other => panic!("a refusal was expected, not {other:?}"),
    }
}

/// `op` of a superuser as the only operation of a batch.
pub(super) async fn ask(handler: &ShamirDbHandler, op: BatchOp) -> DbResponse {
    let superuser = session(true);
    answer(handler, &superuser, &execute(alone(op))).await.0
}

/// [`ask`] with `cap` bytes for the reply, which it obeys.
pub(super) async fn ask_within(handler: &ShamirDbHandler, op: BatchOp, cap: usize) -> DbResponse {
    let mut batch = alone(op);
    batch.limits.max_result_size = cap;
    let superuser = session(true);
    let (reply, bytes) = answer(handler, &superuser, &execute(batch)).await;
    assert!(bytes <= cap, "{bytes} bytes, but {cap} is the limit");
    reply
}

pub(super) async fn refusal(handler: &ShamirDbHandler, op: BatchOp) -> WireFaultCode {
    refused(handler, &session(true), &execute(alone(op))).await
}

/// The file at `path` as the log of the server.
pub(super) fn log_file(path: &Path) -> LogFileSource {
    let logging = LoggingConfig {
        file: Some(path.display().to_string()),
        ..LoggingConfig::default()
    };
    LogFileSource::resolve(&logging).expect("the log file")
}

pub(super) fn log_of(reply: DbResponse) -> ReadLogReply {
    match reply {
        DbResponse::ReadLog(reply) => reply,
        other => panic!("lines of the log were expected, not {other:?}"),
    }
}

pub(super) async fn log(handler: &ShamirDbHandler, request: ReadLogReq) -> ReadLogReply {
    log_of(ask(handler, read_log(request)).await)
}

pub(super) fn messages(reply: &ReadLogReply) -> Vec<&str> {
    reply
        .records
        .iter()
        .map(|line| line.message.as_str())
        .collect()
}
