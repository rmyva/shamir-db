//! End-to-end HTTP server tests over real TLS connections.

use std::net::IpAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Notify;

use crate::dispatch::{
    RestConnectionGate, RestDispatchError, RestDispatcher, RestHeld, RestSessionVerifier,
    RestUnsupportedOperation, RestVerifyError,
};
use crate::tests::support::*;
use crate::{RestLimits, RestServerConfig};

fn default_config() -> RestServerConfig {
    RestServerConfig::new("api.example:8443").unwrap()
}

/// `ping` needs no verifier, dispatcher or security headers.
#[tokio::test]
async fn ping_is_unauthenticated() {
    let verifier = std::sync::Arc::new(AcceptVerifier::accepting());
    let verifier_dyn: std::sync::Arc<dyn RestSessionVerifier> = verifier.clone();
    let dispatcher = std::sync::Arc::new(RecordingDispatcher::replying(vec![1]));
    let dispatcher_dyn: std::sync::Arc<dyn RestDispatcher> = dispatcher.clone();
    let server = spawn_server(default_config(), verifier_dyn, dispatcher_dyn).await;

    let raw = http_request(
        "GET",
        "/shamir/v1/ping",
        &[header("Host", "api.example:8443")],
        b"",
    );
    let response = send(&server, &raw).await;
    assert_eq!(response.status, 200);
    assert!(response.body.is_empty());
    assert_eq!(response.header("content-type"), Some("application/msgpack"));
    assert_eq!(response.header("content-length"), Some("0"));
    assert_eq!(response.header("cache-control"), Some("no-store"));
    assert_eq!(response.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(
        response.header("strict-transport-security"),
        Some("max-age=31536000")
    );
    assert_eq!(response.header("connection"), Some("close"));
    assert_eq!(verifier.calls(), 0);
    assert!(dispatcher.seen().is_empty());
    server.stop().await;
}

/// The fixed route table answers method errors and unknown targets.
#[tokio::test]
async fn fixed_route_table_and_method_allow() {
    let verifier = std::sync::Arc::new(AcceptVerifier::accepting());
    let verifier_dyn: std::sync::Arc<dyn RestSessionVerifier> = verifier.clone();
    let dispatcher = std::sync::Arc::new(RecordingDispatcher::replying(vec![1]));
    let dispatcher_dyn: std::sync::Arc<dyn RestDispatcher> = dispatcher.clone();
    let server = spawn_server(default_config(), verifier_dyn, dispatcher_dyn).await;

    let post_ping = http_request(
        "POST",
        "/shamir/v1/ping",
        &[header("Host", "api.example:8443")],
        b"",
    );
    let response = send(&server, &post_ping).await;
    assert_eq!(response.status, 405);
    assert_eq!(response.header("allow"), Some("GET"));

    let get_request = http_request(
        "GET",
        "/shamir/v1/request",
        &[header("Host", "api.example:8443")],
        b"",
    );
    let response = send(&server, &get_request).await;
    assert_eq!(response.status, 405);
    assert_eq!(response.header("allow"), Some("POST"));

    let unknown = http_request(
        "GET",
        "/shamir/v1/other",
        &[header("Host", "api.example:8443")],
        b"",
    );
    assert_eq!(send(&server, &unknown).await.status, 404);

    let ping_query = http_request(
        "GET",
        "/shamir/v1/ping?x=1",
        &[header("Host", "api.example:8443")],
        b"",
    );
    assert_eq!(send(&server, &ping_query).await.status, 400);

    let request_query = http_request(
        "POST",
        "/shamir/v1/request?x=1",
        &signed_stub_headers(0),
        b"",
    );
    assert_eq!(send(&server, &request_query).await.status, 400);

    let no_host = http_request("GET", "/shamir/v1/ping", &[], b"");
    assert_eq!(send(&server, &no_host).await.status, 400);

    server.stop().await;
}

/// Garbage request lines and wrong versions fail closed with `400`.
#[tokio::test]
async fn malformed_request_line_rejected() {
    let verifier = std::sync::Arc::new(AcceptVerifier::accepting());
    let verifier_dyn: std::sync::Arc<dyn RestSessionVerifier> = verifier.clone();
    let dispatcher = std::sync::Arc::new(RecordingDispatcher::replying(vec![1]));
    let dispatcher_dyn: std::sync::Arc<dyn RestDispatcher> = dispatcher.clone();
    let server = spawn_server(default_config(), verifier_dyn, dispatcher_dyn).await;

    assert_eq!(send(&server, b"BADREQUEST\r\n\r\n").await.status, 400);
    let http10 = b"GET /shamir/v1/ping HTTP/1.0\r\nHost: x\r\n\r\n".to_vec();
    assert_eq!(send(&server, &http10).await.status, 400);
    assert_eq!(verifier.calls(), 0);
    server.stop().await;
}

/// Duplicate security and framing headers are rejected at head parse time.
#[tokio::test]
async fn duplicate_security_headers_rejected() {
    let verifier = std::sync::Arc::new(AcceptVerifier::accepting());
    let verifier_dyn: std::sync::Arc<dyn RestSessionVerifier> = verifier.clone();
    let dispatcher = std::sync::Arc::new(RecordingDispatcher::replying(vec![1]));
    let dispatcher_dyn: std::sync::Arc<dyn RestDispatcher> = dispatcher.clone();
    let server = spawn_server(default_config(), verifier_dyn, dispatcher_dyn).await;

    let stubs = signed_stub_headers(0);
    for name in [
        "Authorization",
        "X-Shamir-Rest-Nonce",
        "X-Shamir-Proof",
        "X-Shamir-Request-Id",
        "Content-Type",
        "Content-Length",
        "Host",
    ] {
        let mut headers = stubs.clone();
        let value = headers
            .iter()
            .find(|(field, _)| field == name)
            .map(|(_, value)| value.clone())
            .unwrap_or_else(|| "x".to_owned());
        headers.push(header(name, &value));
        let raw = http_request("POST", "/shamir/v1/request", &headers, b"");
        let response = send(&server, &raw).await;
        assert_eq!(response.status, 400, "duplicate {name} must be rejected");
    }
    assert_eq!(verifier.calls(), 0);
    assert!(dispatcher.seen().is_empty());
    server.stop().await;
}

/// The request route demands exact framing headers before verification.
#[tokio::test]
async fn request_route_requires_exact_framing_headers() {
    let verifier = std::sync::Arc::new(AcceptVerifier::accepting());
    let verifier_dyn: std::sync::Arc<dyn RestSessionVerifier> = verifier.clone();
    let dispatcher = std::sync::Arc::new(RecordingDispatcher::replying(vec![1]));
    let dispatcher_dyn: std::sync::Arc<dyn RestDispatcher> = dispatcher.clone();
    let server = spawn_server(default_config(), verifier_dyn, dispatcher_dyn).await;

    let missing_length: Vec<(String, String)> = signed_stub_headers(0)
        .into_iter()
        .filter(|(name, _)| name != "Content-Length")
        .collect();
    let raw = http_request("POST", "/shamir/v1/request", &missing_length, b"");
    assert_eq!(send(&server, &raw).await.status, 411);

    let mut wrong_type = signed_stub_headers(0);
    for (name, value) in &mut wrong_type {
        if name == "Content-Type" {
            *value = "application/json".to_owned();
        }
    }
    let raw = http_request("POST", "/shamir/v1/request", &wrong_type, b"");
    assert_eq!(send(&server, &raw).await.status, 415);

    let missing_type: Vec<(String, String)> = signed_stub_headers(0)
        .into_iter()
        .filter(|(name, _)| name != "Content-Type")
        .collect();
    let raw = http_request("POST", "/shamir/v1/request", &missing_type, b"");
    assert_eq!(send(&server, &raw).await.status, 415);

    let mut encoded = signed_stub_headers(0);
    encoded.push(header("Content-Encoding", "gzip"));
    let raw = http_request("POST", "/shamir/v1/request", &encoded, b"");
    assert_eq!(send(&server, &raw).await.status, 415);

    let mut expect = signed_stub_headers(0);
    expect.push(header("Expect", "100-continue"));
    let raw = http_request("POST", "/shamir/v1/request", &expect, b"");
    assert_eq!(send(&server, &raw).await.status, 400);

    let chunked =
        b"POST /shamir/v1/request HTTP/1.1\r\nHost: api.example:8443\r\nTransfer-Encoding: chunked\r\n\r\n"
            .to_vec();
    assert_eq!(send(&server, &chunked).await.status, 400);

    assert_eq!(verifier.calls(), 0);
    server.stop().await;
}

/// A verified request delivers exact body bytes and reply bytes.
#[tokio::test]
async fn valid_request_delivers_exact_body_and_reply_bytes() {
    let reply = vec![0x00, 0xff, 0x81, 0x92, 0x01, 0x02, 0xfe];
    let verifier = std::sync::Arc::new(AcceptVerifier::accepting());
    let verifier_dyn: std::sync::Arc<dyn RestSessionVerifier> = verifier.clone();
    let dispatcher = std::sync::Arc::new(RecordingDispatcher::replying(reply.clone()));
    let dispatcher_dyn: std::sync::Arc<dyn RestDispatcher> = dispatcher.clone();
    let server = spawn_server(default_config(), verifier_dyn, dispatcher_dyn).await;

    let body = vec![0x94, 0x01, 0x00, 0x80, 0xff, 0xc1, 0x02];
    let raw = http_request(
        "POST",
        "/shamir/v1/request",
        &signed_stub_headers(body.len()),
        &body,
    );
    let response = send(&server, &raw).await;
    assert_eq!(response.status, 200);
    assert_eq!(response.body, reply);
    assert_eq!(response.header("content-type"), Some("application/msgpack"));
    assert_eq!(dispatcher.seen(), vec![(7, body)]);
    assert_eq!(verifier.calls(), 1);
    server.stop().await;
}

/// Heads above the configured byte limit fail with `431`.
#[tokio::test]
async fn oversize_head_rejected_with_431() {
    let config = default_config().with_limits(RestLimits {
        max_head_bytes: 128,
        ..RestLimits::default()
    });
    let verifier = std::sync::Arc::new(AcceptVerifier::accepting());
    let verifier_dyn: std::sync::Arc<dyn RestSessionVerifier> = verifier.clone();
    let dispatcher = std::sync::Arc::new(RecordingDispatcher::replying(vec![1]));
    let dispatcher_dyn: std::sync::Arc<dyn RestDispatcher> = dispatcher.clone();
    let server = spawn_server(config, verifier_dyn, dispatcher_dyn).await;

    let headers = vec![
        header("Host", "api.example:8443"),
        header("X-Pad", &"a".repeat(300)),
    ];
    let raw = http_request("GET", "/shamir/v1/ping", &headers, b"");
    let response = send(&server, &raw).await;
    assert_eq!(response.status, 431);
    assert_eq!(verifier.calls(), 0);
    server.stop().await;
}

/// Bodies above the limit fail with `413`; the boundary value succeeds.
#[tokio::test]
async fn oversize_body_rejected_with_413() {
    let config = default_config().with_limits(RestLimits {
        max_body_bytes: 32,
        ..RestLimits::default()
    });
    let verifier = std::sync::Arc::new(AcceptVerifier::accepting());
    let verifier_dyn: std::sync::Arc<dyn RestSessionVerifier> = verifier.clone();
    let dispatcher = std::sync::Arc::new(RecordingDispatcher::replying(vec![1]));
    let dispatcher_dyn: std::sync::Arc<dyn RestDispatcher> = dispatcher.clone();
    let server = spawn_server(config, verifier_dyn, dispatcher_dyn).await;

    let body = vec![0xab; 33];
    let raw = http_request(
        "POST",
        "/shamir/v1/request",
        &signed_stub_headers(body.len()),
        &body,
    );
    assert_eq!(send(&server, &raw).await.status, 413);
    assert_eq!(verifier.calls(), 0);

    let body = vec![0xcd; 32];
    let raw = http_request(
        "POST",
        "/shamir/v1/request",
        &signed_stub_headers(body.len()),
        &body,
    );
    let response = send(&server, &raw).await;
    assert_eq!(response.status, 200);
    assert_eq!(dispatcher.seen(), vec![(7, body)]);
    server.stop().await;
}

/// An incomplete head past the deadline answers `408`.
#[tokio::test]
async fn slow_head_times_out_with_408() {
    let config = default_config().with_limits(RestLimits {
        head_timeout: Duration::from_millis(100),
        ..RestLimits::default()
    });
    let verifier = std::sync::Arc::new(AcceptVerifier::accepting());
    let verifier_dyn: std::sync::Arc<dyn RestSessionVerifier> = verifier.clone();
    let dispatcher = std::sync::Arc::new(RecordingDispatcher::replying(vec![1]));
    let dispatcher_dyn: std::sync::Arc<dyn RestDispatcher> = dispatcher.clone();
    let server = spawn_server(config, verifier_dyn, dispatcher_dyn).await;

    let mut stream = server.connect().await;
    let partial = b"GET /shamir/v1/ping HTTP/1.1\r\nHost: api.example:8443\r\n".to_vec();
    stream.write_all(&partial).await.unwrap();
    stream.flush().await.unwrap();
    let mut response = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut response))
        .await
        .expect("response read timeout")
        .unwrap();
    assert_eq!(parse_response(&response).status, 408);
    server.stop().await;
}

/// An incomplete body past the deadline answers `408`.
#[tokio::test]
async fn slow_body_times_out_with_408() {
    let config = default_config().with_limits(RestLimits {
        body_timeout: Duration::from_millis(100),
        ..RestLimits::default()
    });
    let verifier = std::sync::Arc::new(AcceptVerifier::accepting());
    let verifier_dyn: std::sync::Arc<dyn RestSessionVerifier> = verifier.clone();
    let dispatcher = std::sync::Arc::new(RecordingDispatcher::replying(vec![1]));
    let dispatcher_dyn: std::sync::Arc<dyn RestDispatcher> = dispatcher.clone();
    let server = spawn_server(config, verifier_dyn, dispatcher_dyn).await;

    let headers = signed_stub_headers(10);
    let mut raw = http_request("POST", "/shamir/v1/request", &headers, b"");
    raw.extend_from_slice(b"ab");
    let mut stream = server.connect().await;
    stream.write_all(&raw).await.unwrap();
    stream.flush().await.unwrap();
    let mut response = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut response))
        .await
        .expect("response read timeout")
        .unwrap();
    assert_eq!(parse_response(&response).status, 408);
    server.stop().await;
}

/// Plaintext bytes on the TLS port never yield an HTTP 200 response.
#[tokio::test]
async fn plain_http_is_refused() {
    let verifier = std::sync::Arc::new(AcceptVerifier::accepting());
    let verifier_dyn: std::sync::Arc<dyn RestSessionVerifier> = verifier.clone();
    let dispatcher = std::sync::Arc::new(RecordingDispatcher::replying(vec![1]));
    let dispatcher_dyn: std::sync::Arc<dyn RestDispatcher> = dispatcher.clone();
    let server = spawn_server(default_config(), verifier_dyn, dispatcher_dyn).await;

    let mut tcp = tokio::net::TcpStream::connect(server.addr).await.unwrap();
    let plain = b"GET /shamir/v1/ping HTTP/1.1\r\nHost: api.example:8443\r\n\r\n".to_vec();
    tcp.write_all(&plain).await.unwrap();
    tcp.flush().await.unwrap();
    let mut response = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), tcp.read_to_end(&mut response))
        .await
        .expect("response read timeout")
        .unwrap();
    assert!(!response.starts_with(b"HTTP/"));
    assert!(!response.windows(12).any(|window| window == b"HTTP/1.1 200"));
    assert_eq!(verifier.calls(), 0);
    assert!(dispatcher.seen().is_empty());
    server.stop().await;
}

/// Verifier failures map to `401` / `503` without touching the dispatcher.
#[tokio::test]
async fn verifier_failures_map_to_401_and_503() {
    for (error, expected) in [
        (RestVerifyError::Unauthorized, 401),
        (RestVerifyError::RateLimited, 429),
        (RestVerifyError::Capacity, 503),
        (RestVerifyError::Unavailable, 503),
    ] {
        let verifier = std::sync::Arc::new(AcceptVerifier::with_error(error));
        let verifier_dyn: std::sync::Arc<dyn RestSessionVerifier> = verifier.clone();
        let dispatcher = std::sync::Arc::new(RecordingDispatcher::replying(vec![1]));
        let dispatcher_dyn: std::sync::Arc<dyn RestDispatcher> = dispatcher.clone();
        let server = spawn_server(default_config(), verifier_dyn, dispatcher_dyn).await;

        let body = b"x".to_vec();
        let raw = http_request(
            "POST",
            "/shamir/v1/request",
            &signed_stub_headers(body.len()),
            &body,
        );
        let response = send(&server, &raw).await;
        assert_eq!(response.status, expected, "case {error:?}");
        assert_eq!(verifier.calls(), 1);
        assert!(dispatcher.seen().is_empty());
        server.stop().await;
    }
}

/// Dispatch failures map to their typed status codes.
#[tokio::test]
async fn dispatch_errors_map_to_typed_statuses() {
    for (error, expected) in [
        (
            RestDispatchError::Unsupported(RestUnsupportedOperation::Transaction),
            403,
        ),
        (
            RestDispatchError::Unsupported(RestUnsupportedOperation::Cursor),
            403,
        ),
        (
            RestDispatchError::Unsupported(RestUnsupportedOperation::Subscription),
            403,
        ),
        (
            RestDispatchError::Unsupported(RestUnsupportedOperation::Replication),
            403,
        ),
        (
            RestDispatchError::Unsupported(RestUnsupportedOperation::CredentialAdministration),
            403,
        ),
        (RestDispatchError::InvalidRequest, 400),
        (RestDispatchError::Internal, 500),
    ] {
        let verifier = std::sync::Arc::new(AcceptVerifier::accepting());
        let verifier_dyn: std::sync::Arc<dyn RestSessionVerifier> = verifier.clone();
        let dispatcher = std::sync::Arc::new(RecordingDispatcher::failing(error));
        let dispatcher_dyn: std::sync::Arc<dyn RestDispatcher> = dispatcher.clone();
        let server = spawn_server(default_config(), verifier_dyn, dispatcher_dyn).await;

        let body = b"x".to_vec();
        let raw = http_request(
            "POST",
            "/shamir/v1/request",
            &signed_stub_headers(body.len()),
            &body,
        );
        let response = send(&server, &raw).await;
        assert_eq!(response.status, expected, "case {error:?}");
        assert_eq!(verifier.calls(), 1);
        server.stop().await;
    }
}

/// Gate counting the connection slots that are held right now.
#[derive(Default)]
struct CountingGate {
    live: Arc<AtomicUsize>,
    released: Arc<Notify>,
}

/// One held slot of [`CountingGate`].
struct CountedSlot {
    live: Arc<AtomicUsize>,
    released: Arc<Notify>,
}

impl RestConnectionGate for CountingGate {
    fn admit(&self, _peer: IpAddr) -> Option<RestHeld> {
        self.live.fetch_add(1, Ordering::SeqCst);
        Some(Box::new(CountedSlot {
            live: Arc::clone(&self.live),
            released: Arc::clone(&self.released),
        }))
    }
}

impl Drop for CountedSlot {
    fn drop(&mut self) {
        self.live.fetch_sub(1, Ordering::SeqCst);
        self.released.notify_one();
    }
}

/// A connection keeps its slot from admission until its response is sent.
#[tokio::test]
async fn connection_holds_its_slot_until_it_is_served() {
    let gate = CountingGate::default();
    let live = Arc::clone(&gate.live);
    let released = Arc::clone(&gate.released);
    let config = default_config().with_limits(RestLimits {
        head_timeout: Duration::from_secs(600),
        ..RestLimits::default()
    });
    let server = spawn_gated_server(
        config,
        Arc::new(AcceptVerifier::accepting()),
        Arc::new(RecordingDispatcher::replying(vec![1])),
        Arc::new(gate),
    )
    .await;

    // The finished TLS handshake proves the server is past the admission.
    let mut stream = server.connect().await;
    assert_eq!(live.load(Ordering::SeqCst), 1, "held after the handshake");
    let raw = http_request(
        "GET",
        "/shamir/v1/ping",
        &[header("Host", "api.example:8443")],
        b"",
    );
    let (head_start, head_end) = raw.split_at(raw.len() / 2);
    stream.write_all(head_start).await.unwrap();
    stream.flush().await.unwrap();
    assert_eq!(
        live.load(Ordering::SeqCst),
        1,
        "held while the head arrives"
    );

    stream.write_all(head_end).await.unwrap();
    stream.flush().await.unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.unwrap();
    assert_eq!(parse_response(&response).status, 200);
    tokio::time::timeout(Duration::from_secs(30), released.notified())
        .await
        .expect("the slot is released after the response");
    assert_eq!(live.load(Ordering::SeqCst), 0);
    server.stop().await;
}
