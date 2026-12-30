//! `read_log`, `read_audit` and `server_metrics` of the client against a
//! scripted server: what is sent, what comes back, and what a lost reply means.

use std::future::Future;
use std::time::Duration;

use shamir_connect::common::envelope::ResponseEnvelope;
use shamir_query_builder::batch::Batch;
use shamir_query_types::admin::observe::{
    AuditRecord, LogLevel, LogRecord, LogSource, MetricKind, MetricSample, MetricValue,
    ReadAuditReply, ReadAuditReq, ReadLogReply, ReadLogReq, ServerMetricsReply, ServerMetricsReq,
};
use shamir_query_types::batch::BatchOp;
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{DbRequest, DbResponse, WireFault, WireFaultCode};
use shamir_transport_tcp::framing::{read_frame, write_frame, MAX_FRAME_SIZE_DEFAULT};

use crate::client::{LifecycleHooks, TestRequestFrame};
use crate::{Client, ClientError, CloseCause, LostOutcome};

/// Answers the one request of `call` with `response`. Returns the operation
/// that was sent, the only one of its batch, and what `call` made of the reply.
async fn exchange<T, F, Fut>(response: DbResponse, call: F) -> (BatchOp, Result<T, ClientError>)
where
    F: FnOnce(Client) -> Fut,
    Fut: Future<Output = Result<T, ClientError>>,
{
    let (to_server, mut requests) = tokio::io::duplex(64 * 1024);
    let (mut replies, from_server) = tokio::io::duplex(64 * 1024);
    let client = Client::for_test(from_server, to_server, LifecycleHooks::default());
    let server = async {
        let frame = read_frame(&mut requests, MAX_FRAME_SIZE_DEFAULT)
            .await
            .expect("a request frame");
        let sent = TestRequestFrame::from_msgpack(&frame).expect("a request envelope");
        let envelope = ResponseEnvelope::ok(
            sent.request_id,
            wire_encode(&response).expect("the reply is written"),
        );
        let envelope = envelope.to_msgpack().expect("a reply envelope");
        write_frame(&mut replies, &envelope)
            .await
            .expect("the reply is sent");
        let request = wire_decode(&sent.req).expect("a numeric request");
        let DbRequest::Execute { batch, .. } = request else {
            panic!("the operation travels in a batch");
        };
        assert!(!batch.transactional);
        assert_eq!(batch.queries.len(), 1);
        let (_, entry) = batch.queries.into_iter().next().expect("one operation");
        entry.op
    };
    let both = async { tokio::join!(server, call(client)) };
    tokio::time::timeout(Duration::from_secs(10), both)
        .await
        .expect("the exchange ends")
}

fn refusal(code: WireFaultCode) -> DbResponse {
    DbResponse::Error {
        fault: Box::new(WireFault::code(code)),
    }
}

#[tokio::test]
async fn read_log_sends_its_request_and_returns_the_page() {
    let request = ReadLogReq {
        source: Some(LogSource::Ring),
        min_level: Some(LogLevel::Warn),
        continuation: Some("earlier".into()),
        ..Default::default()
    };
    let reply = ReadLogReply {
        records: vec![LogRecord {
            seq: Some(10),
            offset: None,
            time_ns: Some(2),
            level: LogLevel::Error,
            target: "shamir_server".into(),
            message: "refused".into(),
            truncated: false,
        }],
        continuation: Some("next".into()),
        ring_id: Some(u64::MAX),
        lost: 3,
        ..Default::default()
    };
    let sent = request.clone();
    let (op, read) = exchange(DbResponse::ReadLog(reply.clone()), |client| async move {
        client.read_log("app", sent).await
    })
    .await;
    assert_eq!(op, BatchOp::ReadLog(request));
    assert_eq!(read.expect("the page"), reply);
}

#[tokio::test]
async fn read_audit_sends_its_request_and_returns_the_page() {
    let request = ReadAuditReq {
        user: Some("alice".into()),
        limit: Some(50),
        ..Default::default()
    };
    let reply = ReadAuditReply {
        records: vec![AuditRecord {
            seq: 7,
            time_ns: 3,
            event: "alter_repo".into(),
            transport: "tcp".into(),
            user: "alice".into(),
            ip_subnet: "192.0.2.0/24".into(),
            session_id_prefix: vec![7; 8],
            result: "ok".into(),
            details: vec![0xc0],
        }],
        unreadable_files: vec!["audit.log.00000000000000000001".into()],
        ..Default::default()
    };
    let sent = request.clone();
    let (op, read) = exchange(DbResponse::ReadAudit(reply.clone()), |client| async move {
        client.read_audit("app", sent).await
    })
    .await;
    assert_eq!(op, BatchOp::ReadAudit(request));
    assert_eq!(read.expect("the page"), reply);
}

#[tokio::test]
async fn server_metrics_sends_its_request_and_returns_the_samples() {
    let request = ServerMetricsReq {
        name_prefix: Some("shamir_".into()),
        limit: None,
    };
    let reply = ServerMetricsReply {
        samples: vec![MetricSample {
            name: "shamir_sessions".into(),
            labels: Vec::new(),
            kind: MetricKind::Gauge,
            value: Some(MetricValue::Gauge(1.0)),
            buckets: Vec::new(),
            sum: None,
            count: None,
            quantiles: Vec::new(),
        }],
        total: 1,
        truncated: false,
    };
    let sent = request.clone();
    let (op, read) = exchange(
        DbResponse::ServerMetrics(reply.clone()),
        |client| async move { client.server_metrics("app", sent).await },
    )
    .await;
    assert_eq!(op, BatchOp::ServerMetrics(request));
    assert_eq!(read.expect("the samples"), reply);
}

/// A server without the readers refuses by name; so does one that is asked by
/// an ordinary user.
#[tokio::test]
async fn a_refusal_keeps_its_code() {
    for (code, label) in [
        (WireFaultCode::UnsupportedOperation, "unsupported_operation"),
        (WireFaultCode::PermissionDenied, "permission_denied"),
    ] {
        let (_, read) = exchange(refusal(code), |client| async move {
            client.read_log("app", ReadLogReq::default()).await
        })
        .await;
        let error = read.expect_err("the server refused");
        assert!(
            matches!(&error, ClientError::Db { code, .. } if code == label),
            "{error:?}"
        );
        assert!(!error.is_outcome_unknown());
    }
}

#[tokio::test]
async fn a_reply_of_another_kind_is_a_protocol_error() {
    let audit = DbResponse::ReadAudit(ReadAuditReply::default());
    let (_, read) = exchange(audit, |client| async move {
        client.read_log("app", ReadLogReq::default()).await
    })
    .await;
    assert!(matches!(read, Err(ClientError::Protocol(_))), "{read:?}");
    let log = || DbResponse::ReadLog(ReadLogReply::default());
    let (_, read) = exchange(log(), |client| async move {
        client.read_audit("app", ReadAuditReq::default()).await
    })
    .await;
    assert!(matches!(read, Err(ClientError::Protocol(_))), "{read:?}");
    let (_, read) = exchange(log(), |client| async move {
        client
            .server_metrics("app", ServerMetricsReq::default())
            .await
    })
    .await;
    assert!(matches!(read, Err(ClientError::Protocol(_))), "{read:?}");
}

/// They only read, so a lost reply leaves nothing in doubt and a timeout may be
/// followed by the same request.
#[test]
fn a_lost_reply_leaves_nothing_unknown() {
    for op in [
        shamir_query_builder::read_log(ReadLogReq::default()),
        shamir_query_builder::read_audit(ReadAuditReq::default()),
        shamir_query_builder::server_metrics(ServerMetricsReq::default()),
    ] {
        let mut batch = Batch::new();
        batch.op("read", op);
        let request = DbRequest::Execute {
            query_version: 5,
            db: "app".into(),
            batch: batch.build(),
        };
        let timeout = ClientError::RequestTimeout(Duration::from_secs(1), LostOutcome::Unknown)
            .of_request(&request);
        assert!(!timeout.is_outcome_unknown(), "{timeout}");
        assert!(timeout.is_retryable(), "{timeout}");
        let closed = ClientError::ConnectionClosed(CloseCause::PeerEof, LostOutcome::Unknown)
            .of_request(&request);
        assert!(!closed.is_outcome_unknown(), "{closed}");
    }
}
