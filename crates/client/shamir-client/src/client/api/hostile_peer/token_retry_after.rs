//! LIVE HTTP response-writer tests for the `Retry-After` parse inside
//! the private `TokenTransport::attempt` (`http_conn.rs`) and its
//! surface at the caller through `map_ping_reply`. Each case runs a
//! real loopback HTTP/1.1 exchange against a small in-file TCP peer
//! (a `TcpListener` that reads the actual request and writes a raw
//! HTTP/1.1 response whose body is the producer-encoded
//! `rmp_serde::to_vec_named(&DbResponse::Pong)` — never hand-fed reply
//! structs), so the header travels through hyper's header map exactly
//! as a hostile peer would emit it.
//!
//! Oracles: the live `TokenReply.retry_after` value and the exact
//! `ClientError::Http` the caller observes (status, code, retry_after).
//! Every await is bounded; there are no sleeps.

use std::time::Duration;

use shamir_query_types::wire::DbResponse;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::client::transport::token::{map_ping_reply, TokenEndpoint, TokenTransport};
use crate::error::ClientError;

/// Producer-encoded Pong body the loopback peer sends verbatim.
fn pong_body() -> Vec<u8> {
    rmp_serde::to_vec_named(&DbResponse::Pong).expect("encode Pong seed")
}

/// One-shot loopback HTTP/1.1 peer: accepts exactly one connection,
/// reads the request head, writes one raw response with `status`, an
/// optional `retry-after` header and a msgpack Pong body, then closes.
async fn serve_one(listener: TcpListener, status: u16, retry_after: Option<&str>) {
    let (mut stream, _) = listener.accept().await.expect("accept the ping dial");
    // Read until the end of the request head (we only need the client to
    // have spoken; the request itself is not asserted here).
    let mut head = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let read = stream.read(&mut buf).await.expect("read request head");
        assert!(read > 0, "peer saw EOF before the request head arrived");
        head.extend_from_slice(&buf[..read]);
        if head.ends_with(b"\r\n\r\n") {
            break;
        }
    }
    let body = pong_body();
    let mut response = format!("HTTP/1.1 {status} TEST\r\ncontent-type: application/msgpack\r\n");
    if let Some(value) = retry_after {
        response.push_str(&format!("retry-after: {value}\r\n"));
    }
    response.push_str(&format!("content-length: {}\r\n\r\n", body.len()));
    stream
        .write_all(response.as_bytes())
        .await
        .expect("write response head");
    stream.write_all(&body).await.expect("write response body");
    stream.shutdown().await.expect("close the connection");
}

/// Bind a fresh loopback listener and an anonymous plain-loopback
/// transport pointed at it, plus the serve task for one scripted reply.
async fn one_reply(
    status: u16,
    retry_after: Option<&str>,
) -> (TokenTransport, impl std::future::Future<Output = ()> + '_) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback listener");
    let endpoint = TokenEndpoint::plain_loopback(listener.local_addr().expect("local addr"))
        .expect("loopback endpoint");
    let transport = TokenTransport::anonymous(&endpoint, None, Some(Duration::from_secs(5)))
        .expect("anonymous transport");
    let serve = serve_one(listener, status, retry_after);
    (transport, serve)
}

/// Drives one live ping and returns the parsed reply value plus the
/// caller-level mapping outcome.
async fn live_ping(
    status: u16,
    retry_after: Option<&str>,
) -> (Option<Duration>, Result<(), ClientError>) {
    let (transport, serve) = one_reply(status, retry_after).await;
    tokio::pin!(serve);
    let reply = tokio::time::timeout(Duration::from_secs(5), async {
        let (_serve_done, reply) = tokio::join!(&mut serve, transport.get_ping());
        reply
    })
    .await
    .expect("bounded live ping")
    .expect("transport exchange succeeds");
    let parsed = reply.retry_after;
    let mapped = map_ping_reply(reply);
    (parsed, mapped)
}

fn assert_http_retry(case: &str, header: &str, outcome: ClientError, expected: Option<Duration>) {
    match outcome {
        ClientError::Http {
            status: 429,
            code: None,
            retry_after: got,
        } => {
            assert_eq!(got, expected, "case={case} header={header:?}");
        }
        other => panic!("case={case} header={header:?} unexpected outcome {other}"),
    }
}

#[tokio::test]
async fn live_429_surfaces_delta_seconds_at_caller() {
    let (parsed, mapped) = live_ping(429, Some("30")).await;
    assert_eq!(parsed, Some(Duration::from_secs(30)));
    match mapped.expect_err("429 refuses") {
        ClientError::Http {
            status: 429,
            code: None,
            retry_after,
        } => assert_eq!(retry_after, Some(Duration::from_secs(30))),
        other => panic!("unexpected outcome {other}"),
    }
}

#[tokio::test]
async fn live_503_surfaces_delta_seconds_at_caller() {
    let (parsed, mapped) = live_ping(503, Some("7")).await;
    assert_eq!(parsed, Some(Duration::from_secs(7)));
    match mapped.expect_err("503 refuses") {
        ClientError::Http {
            status: 503,
            code: None,
            retry_after,
        } => assert_eq!(retry_after, Some(Duration::from_secs(7))),
        other => panic!("unexpected outcome {other}"),
    }
}

#[tokio::test]
async fn missing_retry_after_on_429_surfaces_no_delay() {
    let (parsed, mapped) = live_ping(429, None).await;
    assert_eq!(parsed, None, "no header must parse to no delay");
    assert_http_retry("absent", "", mapped.expect_err("429 refuses"), None);
}

#[tokio::test]
async fn hostile_header_values_never_surface_as_retry_delay() {
    // HTTP-date and garbage must parse to None; 0 clamps to 1 s; huge
    // clamps to 3600 s — all observed AT THE CALLER over live HTTP.
    let cases: &[(&str, Option<u64>)] = &[
        ("Fri, 01 Jan 2027 00:00:00 GMT", None),
        ("soon", None),
        ("-3", None),
        ("12x", None),
        ("", None),
        ("0", Some(1)),
        ("99999", Some(3600)),
        ("18446744073709551616", Some(3600)),
        (" 12 ", Some(12)),
    ];
    for (header, expected_secs) in cases {
        let (parsed, mapped) = live_ping(429, Some(header)).await;
        let expected = expected_secs.map(Duration::from_secs);
        assert_eq!(parsed, expected, "header={header:?}");
        assert_http_retry(header, header, mapped.expect_err("429 refuses"), expected);
    }
}

#[tokio::test]
async fn retry_after_off_200_ping_is_not_surfaced_as_a_refusal() {
    // 200 pong with a retry-after header: the caller sees Ok (the
    // header only matters on the failure statuses).
    let (transport, serve) = one_reply(200, Some("9999")).await;
    tokio::pin!(serve);
    let reply = tokio::time::timeout(Duration::from_secs(5), async {
        let (_, reply) = tokio::join!(&mut serve, transport.get_ping());
        reply
    })
    .await
    .expect("bounded live ping")
    .expect("exchange succeeds");
    assert_eq!(reply.status, 200);
    assert_eq!(reply.retry_after, Some(Duration::from_secs(3600)));
    map_ping_reply(reply).expect("200 ping accepts despite the header");
}
