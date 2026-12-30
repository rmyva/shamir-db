//! `read_log`, `read_audit` and `server_metrics` at the wire entry of the
//! handler: whom they refuse, in which form, and with which arguments. Their
//! answers are in [`super::observe`].

use shamir_db::access::{principal64, Actor};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::wire::admin::{read_audit, read_log, server_metrics};
use shamir_query_types::admin::observe::{
    LogSource, ReadAuditReq, ReadLogReq, ServerMetricsReq, MAX_FILTER_BYTES,
};
use shamir_query_types::batch::{BatchOp, BatchRequest};
use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::read::OpSlot;
use shamir_query_types::wire::{DbRequest, DbResponse, WireFaultCode};

use super::observe::support::{alone, answer, execute, handler, refused, session, DB};
use crate::db_handler::{NodeMode, ServerReads};
use crate::version::CURRENT_QUERY_LANG_VERSION;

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

/// Requests that a superuser is refused for what they say.
fn malformed() -> Vec<BatchOp> {
    let long = Some("x".repeat(MAX_FILTER_BYTES + 1));
    let unknown = Some("not a continuation".to_owned());
    vec![
        read_log(ReadLogReq {
            limit: Some(0),
            ..Default::default()
        }),
        read_log(ReadLogReq {
            target_prefix: long.clone(),
            ..Default::default()
        }),
        read_log(ReadLogReq {
            substring: long.clone(),
            ..Default::default()
        }),
        read_log(ReadLogReq {
            continuation: unknown.clone(),
            ..Default::default()
        }),
        read_log(ReadLogReq {
            source: Some(LogSource::File),
            continuation: unknown.clone(),
            ..Default::default()
        }),
        read_audit(ReadAuditReq {
            limit: Some(0),
            ..Default::default()
        }),
        read_audit(ReadAuditReq {
            user: long.clone(),
            ..Default::default()
        }),
        read_audit(ReadAuditReq {
            event: long.clone(),
            ..Default::default()
        }),
        read_audit(ReadAuditReq {
            result: long.clone(),
            ..Default::default()
        }),
        read_audit(ReadAuditReq {
            continuation: unknown,
            ..Default::default()
        }),
        server_metrics(ServerMetricsReq {
            limit: Some(0),
            ..Default::default()
        }),
        server_metrics(ServerMetricsReq {
            name_prefix: long,
            ..Default::default()
        }),
    ]
}

/// A handler that no launch has made has no files and no metrics.
#[tokio::test]
async fn a_source_that_is_not_there_is_named_by_the_code() {
    let handler = handler(ServerReads::default()).await;
    let superuser = session(true);
    let codes = [
        WireFaultCode::NotFound,
        WireFaultCode::UnsupportedOperation,
        WireFaultCode::UnsupportedOperation,
    ];
    for (op, expected) in operations().into_iter().zip(codes) {
        let name = op.activity_name();
        let code = refused(&handler, &superuser, &execute(alone(op))).await;
        assert_eq!(code, expected, "{name}");
    }
}

/// They read this node, so a replica does not send the caller to its leader.
#[tokio::test]
async fn a_replica_answers_like_a_leader() {
    let handler = handler(ServerReads::default())
        .await
        .with_node_mode(NodeMode::ReadOnly);
    let request = execute(alone(read_log(ReadLogReq::default())));
    let (reply, _) = answer(&handler, &session(true), &request).await;
    assert!(matches!(reply, DbResponse::ReadLog(_)), "{reply:?}");
}

#[tokio::test]
async fn a_malformed_request_is_refused_before_anything_is_read() {
    let handler = handler(ServerReads::default()).await;
    let superuser = session(true);
    for (place, op) in malformed().into_iter().enumerate() {
        let code = refused(&handler, &superuser, &execute(alone(op))).await;
        assert_eq!(code, WireFaultCode::InvalidRequest, "request {place}");
    }
}

/// The rights come first: what is wrong with a request, and which sources there
/// are, only a superuser learns.
#[tokio::test]
async fn neither_a_user_nor_the_owner_of_the_database_learns_more_than_the_refusal() {
    let handler = handler(ServerReads::default()).await;
    let user = session(false);
    for owned in [false, true] {
        if owned {
            let owner = Actor::User(principal64(user.user_id));
            handler
                .db()
                .create_db_as_checked(DB, owner)
                .await
                .expect("a database of the user");
        }
        for (place, op) in operations().into_iter().chain(malformed()).enumerate() {
            let code = refused(&handler, &user, &execute(alone(op))).await;
            assert_eq!(code, WireFaultCode::PermissionDenied, "request {place}");
        }
    }
}

#[tokio::test]
async fn each_of_them_stands_alone_in_a_plain_batch() {
    let handler = handler(ServerReads::default()).await;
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

/// They run beside the engine, which alone judges a condition: a read with a
/// false one would run all the same.
#[tokio::test]
async fn none_of_them_takes_a_condition_or_a_dependency() {
    let handler = handler(ServerReads::default()).await;
    let superuser = session(true);
    for op in operations() {
        let name = op.activity_name();
        let mut conditioned = Batch::new();
        let read = conditioned.op("read", op.clone());
        conditioned.when(&read, Filter::And { filters: vec![] });
        let mut dependent = alone(op);
        for entry in dependent.queries.values_mut() {
            entry.after = vec![OpSlot(0)];
        }
        for batch in [conditioned.build(), dependent] {
            let code = refused(&handler, &superuser, &execute(batch)).await;
            assert_eq!(code, WireFaultCode::InvalidRequest, "{name}");
        }
    }
}

/// The form is checked before the handle, which names no transaction here.
#[tokio::test]
async fn an_interactive_transaction_takes_none_of_them_at_any_depth() {
    let handler = handler(ServerReads::default()).await;
    let superuser = session(true);
    for op in operations() {
        let name = op.activity_name();
        for batch in [alone(op.clone()), nested(op.clone()), looped(op)] {
            let request = DbRequest::TxExecute {
                query_version: CURRENT_QUERY_LANG_VERSION,
                db: DB.into(),
                tx_handle: 1,
                batch,
            };
            let code = refused(&handler, &superuser, &request).await;
            assert_eq!(code, WireFaultCode::InvalidRequest, "{name}");
        }
    }
}
