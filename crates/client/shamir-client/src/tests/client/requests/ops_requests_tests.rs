//! Scripted wire tests for the typed operational-observation client methods.

use std::future::Future;
use std::time::Duration;

use shamir_connect::common::envelope::ResponseEnvelope;
use shamir_query_builder::batch::Batch;
use shamir_query_types::admin::backup::observe::{
    AuditRecord, LogLevel, LogRecord, MetricBucket, MetricKind, MetricLabel, MetricSample,
    ReadAuditReply, ReadAuditReq, ReadLogReply, ReadLogReq, ReadLogSource, ServerMetricsReply,
    ServerMetricsReq,
};
use shamir_query_types::batch::{BatchOp, BatchRequest};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{DbRequest, DbResponse};
use shamir_transport_tcp::framing::write_frame;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

use crate::client::{LifecycleHooks, TestRequestFrame};
use crate::{Client, ClientError, LostOutcome};

const BOUND: Duration = Duration::from_secs(30);

async fn bound<F: Future>(future: F) -> F::Output {
    tokio::time::timeout(BOUND, future)
        .await
        .expect("scripted client exchange completes")
}

struct Peer {
    requests: DuplexStream,
    replies: DuplexStream,
}

impl Peer {
    fn connect() -> (Client, Self) {
        let (client_writer, requests) = tokio::io::duplex(64 * 1024);
        let (replies, client_reader) = tokio::io::duplex(64 * 1024);
        let client = Client::for_test(client_reader, client_writer, LifecycleHooks::default());
        (client, Self { requests, replies })
    }

    async fn request(&mut self) -> (Option<u32>, DbRequest) {
        let mut prefix = [0u8; 4];
        self.requests.read_exact(&mut prefix).await.expect("prefix");
        let mut frame = vec![0; u32::from_be_bytes(prefix) as usize];
        self.requests.read_exact(&mut frame).await.expect("frame");
        let envelope = TestRequestFrame::from_msgpack(&frame).expect("envelope");
        let request = wire_decode(&envelope.req).expect("typed request");
        (envelope.request_id, request)
    }

    async fn reply(&mut self, rid: Option<u32>, response: DbResponse) {
        let payload = wire_encode(&response).expect("typed reply encodes");
        let envelope = ResponseEnvelope::ok(rid, payload);
        write_frame(
            &mut self.replies,
            &envelope.to_msgpack().expect("envelope encodes"),
        )
        .await
        .expect("write reply");
    }
}

fn sole_op(request: &DbRequest) -> (&BatchRequest, &BatchOp) {
    let DbRequest::Execute { batch, .. } = request else {
        panic!("expected a standalone Execute, got {request:?}");
    };
    assert!(!batch.transactional);
    assert_eq!(batch.queries.len(), 1);
    let entry = batch.queries.values().next().expect("sole op");
    (batch, &entry.op)
}

#[tokio::test]
async fn typed_read_methods_send_one_readonly_op_and_decode_matching_reply() {
    let (client, mut peer) = Peer::connect();
    let log_request = ReadLogReq {
        source: Some(ReadLogSource::Ring),
        min_level: Some(LogLevel::Warn),
        target_prefix: Some("shamir::".into()),
        substring: Some("started".into()),
        from_ns: Some(1),
        to_ns: Some(2),
        limit: Some(1000),
        continuation: Some("opaque-log-cursor".into()),
    };
    let log_reply = ReadLogReply {
        entries: vec![LogRecord {
            seq: 10,
            timestamp_ns: 2,
            level: LogLevel::Warn,
            target: "shamir::server".into(),
            message: "started".into(),
        }],
        continuation: Some("opaque-next-log".into()),
        dropped: false,
    };
    let audit_request = ReadAuditReq {
        from_ns: None,
        to_ns: None,
        user: Some("alice".into()),
        event: None,
        result: None,
        limit: Some(100),
        continuation: Some("opaque-in".into()),
    };
    let audit_reply = ReadAuditReply {
        records: vec![AuditRecord {
            timestamp_ns: 3,
            user: Some("alice".into()),
            event: "login".into(),
            result: "ok".into(),
        }],
        continuation: Some("opaque-out".into()),
        unreadable_files: Vec::new(),
    };
    let metrics_request = ServerMetricsReq {
        name_prefix: Some("shamir_".into()),
        limit: Some(100),
    };
    let metrics_reply = ServerMetricsReply {
        samples: vec![MetricSample {
            name: "shamir_connections".into(),
            labels: vec![MetricLabel {
                name: "state".into(),
                value: "open".into(),
            }],
            value: 1.0,
            kind: MetricKind::Gauge,
            histogram_buckets: vec![MetricBucket {
                upper_bound: None,
                cumulative_count: 1,
            }],
        }],
        truncated: false,
    };

    let server_log_request = log_request.clone();
    let server_log_reply = log_reply.clone();
    let server_audit_request = audit_request.clone();
    let server_audit_reply = audit_reply.clone();
    let server_metrics_request = metrics_request.clone();
    let server_metrics_reply = metrics_reply.clone();
    let server = async move {
        let (rid, request) = peer.request().await;
        let (batch, op) = sole_op(&request);
        assert_eq!(
            batch.queries.values().next().expect("one log op").op,
            BatchOp::ReadLog(server_log_request)
        );
        assert!(!op.is_write());
        peer.reply(
            rid,
            DbResponse::ReadLog {
                reply: server_log_reply,
            },
        )
        .await;

        let (rid, request) = peer.request().await;
        let (batch, op) = sole_op(&request);
        assert_eq!(
            batch.queries.values().next().expect("one audit op").op,
            BatchOp::ReadAudit(server_audit_request)
        );
        assert!(!op.is_write());
        peer.reply(
            rid,
            DbResponse::ReadAudit {
                reply: server_audit_reply,
            },
        )
        .await;

        let (rid, request) = peer.request().await;
        let (batch, op) = sole_op(&request);
        assert_eq!(
            batch.queries.values().next().expect("one metrics op").op,
            BatchOp::ServerMetrics(server_metrics_request)
        );
        assert!(!op.is_write());
        peer.reply(
            rid,
            DbResponse::ServerMetrics {
                reply: server_metrics_reply,
            },
        )
        .await;
    };

    let caller = async {
        assert_eq!(
            bound(client.read_log("db", log_request))
                .await
                .expect("log page"),
            log_reply
        );
        let audit = bound(client.read_audit("db", audit_request))
            .await
            .expect("audit page");
        assert_eq!(audit.continuation.as_deref(), Some("opaque-out"));
        assert_eq!(audit.records.len(), 1);
        assert_eq!(
            bound(client.server_metrics("db", metrics_request))
                .await
                .expect("metrics"),
            metrics_reply
        );
    };
    tokio::join!(caller, server);
}

#[tokio::test]
async fn a_wrong_typed_reply_is_a_protocol_error_and_is_not_retried() {
    let (client, mut peer) = Peer::connect();
    let server = async move {
        let (rid, request) = peer.request().await;
        let (_, request_op) = sole_op(&request);
        assert!(matches!(request_op, BatchOp::ReadLog(_)));
        peer.reply(rid, DbResponse::Pong).await;
    };
    let caller = async {
        let error = bound(client.read_log(
            "db",
            ReadLogReq {
                source: None,
                min_level: None,
                target_prefix: None,
                substring: None,
                from_ns: None,
                to_ns: None,
                limit: None,
                continuation: None,
            },
        ))
        .await
        .expect_err("unexpected response kind");
        assert!(matches!(error, ClientError::Protocol(_)));
        assert!(!error.is_retryable());
    };
    tokio::join!(caller, server);
}

#[test]
fn all_three_observation_ops_are_retryable_only_for_known_safe_timeouts() {
    for op in [
        shamir_query_builder::read_log(ReadLogReq {
            source: None,
            min_level: None,
            target_prefix: None,
            substring: None,
            from_ns: None,
            to_ns: None,
            limit: None,
            continuation: None,
        }),
        shamir_query_builder::read_audit(ReadAuditReq {
            from_ns: None,
            to_ns: None,
            user: None,
            event: None,
            result: None,
            limit: None,
            continuation: None,
        }),
        shamir_query_builder::server_metrics(ServerMetricsReq {
            name_prefix: None,
            limit: None,
        }),
    ] {
        let mut read_batch = Batch::new();
        read_batch.op("observe", op);
        let read = DbRequest::Execute {
            query_version: 5,
            db: "db".into(),
            batch: read_batch.build(),
        };
        let read_error = ClientError::RequestTimeout(Duration::from_secs(1), LostOutcome::Unknown)
            .of_request(&read);
        assert!(!read_error.is_outcome_unknown());
        assert!(read_error.is_retryable());

        let closed =
            ClientError::ConnectionClosed(crate::CloseCause::PeerEof, LostOutcome::Unknown)
                .of_request(&read);
        assert!(!closed.is_outcome_unknown());
        assert!(!closed.is_retryable());
    }

    let mut write_batch = Batch::new();
    write_batch.create_db("create", shamir_query_builder::ddl::create_db("new_db"));
    let write = DbRequest::Execute {
        query_version: 5,
        db: "db".into(),
        batch: write_batch.build(),
    };
    let write_error = ClientError::RequestTimeout(Duration::from_secs(1), LostOutcome::Unknown)
        .of_request(&write);
    assert!(write_error.is_outcome_unknown());
    assert!(!write_error.is_retryable());
}
