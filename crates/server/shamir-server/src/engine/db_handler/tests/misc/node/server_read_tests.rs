//! `read_log`, `read_audit` and `server_metrics` at the wire entry of the
//! handler. Their readers are not connected yet (#2830): a superuser gets one
//! named refusal, and everything that has to be refused before a read already is.

use std::sync::Arc;

use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::dispatch::RequestHandler;
use shamir_connect::server::session::{Session, SessionPermissions};
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::wire::admin::{read_audit, read_log, server_metrics};
use shamir_query_types::admin::observe::{LogSource, ReadAuditReq, ReadLogReq, ServerMetricsReq};
use shamir_query_types::batch::{BatchOp, BatchRequest};
use shamir_query_types::filter::FilterValue;
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::WireFaultCode;

use crate::db_handler::{DbRequest, DbResponse, NodeMode, ShamirDbHandler};
use crate::version::CURRENT_QUERY_LANG_VERSION;

fn session(superuser: bool) -> Session {
    Session::new(
        [0xCD; 16],
        "operator".into(),
        SessionPermissions::new(superuser, false, vec!["read_write".into()]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0; 32],
        1_000_000,
    )
}

async fn handler() -> ShamirDbHandler {
    let db = ShamirDb::init_memory()
        .await
        .expect("an in-memory database");
    ShamirDbHandler::new(Arc::new(db))
}

/// The three operations, one of them with every kind of member.
fn operations() -> [BatchOp; 3] {
    [
        read_log(ReadLogReq {
            source: Some(LogSource::File),
            substring: Some("refused".into()),
            limit: Some(10),
            ..Default::default()
        }),
        read_audit(ReadAuditReq::default()),
        server_metrics(ServerMetricsReq::default()),
    ]
}

fn alone(op: BatchOp) -> BatchRequest {
    let mut batch = Batch::new();
    batch.op("read", op);
    batch.build()
}

fn nested(op: BatchOp) -> BatchRequest {
    let mut outer = Batch::new();
    outer.sub_batch_no_bind("inner", alone(op));
    outer.build()
}

fn looped(op: BatchOp) -> BatchRequest {
    let mut outer = Batch::new();
    outer.for_each(
        "loop",
        FilterValue::Array(vec![FilterValue::Int(1)]),
        0,
        alone(op),
    );
    outer.build()
}

fn execute(batch: BatchRequest) -> DbRequest {
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "app".into(),
        batch,
    }
}

/// The code of the refusal, through the numeric codec in both directions.
async fn refused(
    handler: &ShamirDbHandler,
    session: &Session,
    request: &DbRequest,
) -> WireFaultCode {
    let bytes = wire_encode(request).expect("the request is written");
    let reply = handler
        .handle(session, &bytes, &ConnectionServices::without_push(0))
        .await
        .expect("the handler answers");
    match wire_decode(&reply).expect("the reply is read") {
        DbResponse::Error { fault } => fault.code,
        other => panic!("a refusal was expected, not {other:?}"),
    }
}

#[tokio::test]
async fn a_superuser_is_told_that_this_build_cannot_read_them() {
    let handler = handler().await;
    let superuser = session(true);
    for op in operations() {
        let name = op.activity_name();
        let code = refused(&handler, &superuser, &execute(alone(op))).await;
        assert_eq!(code, WireFaultCode::UnsupportedOperation, "{name}");
    }
}

/// They read this node, so a replica does not send the caller to its leader.
#[tokio::test]
async fn a_replica_answers_like_a_leader() {
    let handler = handler().await.with_node_mode(NodeMode::ReadOnly);
    let superuser = session(true);
    for op in operations() {
        let name = op.activity_name();
        let code = refused(&handler, &superuser, &execute(alone(op))).await;
        assert_eq!(code, WireFaultCode::UnsupportedOperation, "{name}");
    }
}

#[tokio::test]
async fn an_ordinary_user_is_refused_by_rights() {
    let handler = handler().await;
    let user = session(false);
    for op in operations() {
        let name = op.activity_name();
        let code = refused(&handler, &user, &execute(alone(op))).await;
        assert_eq!(code, WireFaultCode::PermissionDenied, "{name}");
    }
}

#[tokio::test]
async fn each_of_them_stands_alone_in_a_plain_batch() {
    let handler = handler().await;
    let superuser = session(true);
    for op in operations() {
        let name = op.activity_name();
        let mut transactional = Batch::new();
        transactional.transactional();
        transactional.op("read", op.clone());
        let mut mixed = Batch::new();
        mixed.op("read", op.clone());
        mixed.op("metrics", server_metrics(ServerMetricsReq::default()));
        let forms = [
            transactional.build(),
            mixed.build(),
            nested(op.clone()),
            looped(op),
        ];
        for batch in forms {
            let code = refused(&handler, &superuser, &execute(batch)).await;
            assert_eq!(code, WireFaultCode::InvalidRequest, "{name}");
        }
    }
}

/// The form is checked before the handle, which names no transaction here.
#[tokio::test]
async fn an_interactive_transaction_takes_none_of_them_at_any_depth() {
    let handler = handler().await;
    let superuser = session(true);
    for op in operations() {
        let name = op.activity_name();
        for batch in [alone(op.clone()), nested(op.clone()), looped(op)] {
            let request = DbRequest::TxExecute {
                query_version: CURRENT_QUERY_LANG_VERSION,
                db: "app".into(),
                tx_handle: 1,
                batch,
            };
            let code = refused(&handler, &superuser, &request).await;
            assert_eq!(code, WireFaultCode::InvalidRequest, "{name}");
        }
    }
}
