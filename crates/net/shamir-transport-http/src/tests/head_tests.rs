//! HTTP/1.1 request head parsing and bounded head reading tests.

use std::time::Duration;

use tokio::io::{duplex, AsyncWriteExt};

use crate::framing::head::{parse_head, read_head, HeadParseError, HeadReadError};

/// A minimal valid head used as a template.
const VALID_HEAD: &[u8] = b"GET /shamir/v1/ping HTTP/1.1\r\nHost: example\r\nX-Test: yes\r\n\r\n";

/// Valid heads parse with lowercased names and trimmed values.
#[test]
fn valid_head_parses() {
    let head = parse_head(VALID_HEAD, 64).unwrap();
    assert_eq!(head.method(), "GET");
    assert_eq!(head.target(), "/shamir/v1/ping");
    assert_eq!(head.content_length(), None);
    assert_eq!(head.single_header("host"), Some(b"example".as_slice()));
    assert!(head.has_header("x-test"));
}

/// `Content-Length` parses with surrounding whitespace trimmed.
#[test]
fn content_length_is_parsed_and_trimmed() {
    let raw = b"POST /shamir/v1/request HTTP/1.1\r\nContent-Length: 5 \r\n\r\n";
    let head = parse_head(raw, 64).unwrap();
    assert_eq!(head.content_length(), Some(5));
}

/// Header count above `max_headers` fails with `TooManyHeaders`.
#[test]
fn too_many_headers_is_rejected() {
    let raw = b"GET / HTTP/1.1\r\nA: 1\r\nB: 2\r\nC: 3\r\n\r\n";
    assert!(matches!(
        parse_head(raw, 2),
        Err(HeadParseError::TooManyHeaders)
    ));
}

/// Every malformed shape fails closed with `Malformed`.
#[test]
fn malformed_heads_are_rejected() {
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("missing suffix", b"GET / HTTP/1.1\r\nHost: x\r\n".to_vec()),
        ("missing token", b"GET /HTTP/1.1\r\n\r\n".to_vec()),
        ("extra token", b"GET / HTTP/1.1 extra\r\n\r\n".to_vec()),
        ("extra space", b"GET  / HTTP/1.1\r\n\r\n".to_vec()),
        ("http 1.0", b"GET / HTTP/1.0\r\n\r\n".to_vec()),
        ("tab in request line", b"GET /\tx HTTP/1.1\r\n\r\n".to_vec()),
        ("bare lf", b"GET / HTTP/1.1\nHost: x\n\n".to_vec()),
        ("bare cr", b"GET / HTTP/1.1\rHost: x\r\r".to_vec()),
        (
            "obs-fold",
            b"GET / HTTP/1.1\r\nA: 1\r\n  folded\r\n\r\n".to_vec(),
        ),
        (
            "bad field name",
            b"GET / HTTP/1.1\r\nBad Name: x\r\n\r\n".to_vec(),
        ),
        (
            "plus content length",
            b"GET / HTTP/1.1\r\nContent-Length: +1\r\n\r\n".to_vec(),
        ),
        (
            "non-digit content length",
            b"GET / HTTP/1.1\r\nContent-Length: 1x\r\n\r\n".to_vec(),
        ),
        (
            "empty content length",
            b"GET / HTTP/1.1\r\nContent-Length: \"\"\r\n\r\n".to_vec(),
        ),
        (
            "overflowing content length",
            b"GET / HTTP/1.1\r\nContent-Length: 18446744073709551616\r\n\r\n".to_vec(),
        ),
        (
            "duplicate content length",
            b"GET / HTTP/1.1\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\n".to_vec(),
        ),
        (
            "duplicate host",
            b"GET / HTTP/1.1\r\nHost: a\r\nHost: b\r\n\r\n".to_vec(),
        ),
        (
            "duplicate authorization",
            b"GET / HTTP/1.1\r\nAuthorization: a\r\nAuthorization: b\r\n\r\n".to_vec(),
        ),
        (
            "duplicate rest nonce",
            b"GET / HTTP/1.1\r\nx-shamir-rest-nonce: a\r\nx-shamir-rest-nonce: b\r\n\r\n".to_vec(),
        ),
        (
            "duplicate proof",
            b"GET / HTTP/1.1\r\nx-shamir-proof: a\r\nx-shamir-proof: b\r\n\r\n".to_vec(),
        ),
        (
            "duplicate request id",
            b"GET / HTTP/1.1\r\nx-shamir-request-id: 1\r\nx-shamir-request-id: 2\r\n\r\n".to_vec(),
        ),
        (
            "transfer encoding",
            b"GET / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec(),
        ),
        (
            "nul in value",
            b"GET / HTTP/1.1\r\nA: \x00\r\n\r\n".to_vec(),
        ),
        (
            "del in value",
            b"GET / HTTP/1.1\r\nA: \x7f\r\n\r\n".to_vec(),
        ),
    ];
    for (case, raw) in cases {
        assert!(
            matches!(parse_head(&raw, 64), Err(HeadParseError::Malformed)),
            "case {case:?} must be rejected"
        );
    }
}

/// A head plus trailing body bytes in one write yields the head and
/// leftover body bytes.
#[tokio::test]
async fn read_head_returns_leftover_body_bytes() {
    let (mut client, mut server) = duplex(1024);
    let mut raw = VALID_HEAD.to_vec();
    raw.extend_from_slice(b"BODY");
    client.write_all(&raw).await.unwrap();
    client.flush().await.unwrap();
    let read = read_head(&mut server, 1024, 64, Duration::from_secs(1))
        .await
        .unwrap();
    assert_eq!(read.head.method(), "GET");
    assert_eq!(read.leftover, b"BODY".to_vec());
}

/// A head delivered across many small reads parses correctly.
#[tokio::test]
async fn read_head_assembles_split_writes() {
    let (mut client, mut server) = duplex(8);
    let writer = tokio::spawn(async move {
        for chunk in VALID_HEAD.chunks(4) {
            client.write_all(chunk).await.unwrap();
            client.flush().await.unwrap();
        }
    });
    let read = read_head(&mut server, 1024, 64, Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(read.head.target(), "/shamir/v1/ping");
    writer.await.unwrap();
}

/// Heads above `max_bytes` fail with `TooLarge`.
#[tokio::test]
async fn read_head_rejects_oversize_head() {
    let (mut client, mut server) = duplex(1024);
    client.write_all(VALID_HEAD).await.unwrap();
    client.flush().await.unwrap();
    let error = read_head(&mut server, 32, 64, Duration::from_secs(1))
        .await
        .err()
        .expect("expected head read error");
    assert!(matches!(error, HeadReadError::TooLarge));
}

/// A bare LF in the stream fails immediately with `Malformed`.
#[tokio::test]
async fn read_head_rejects_bare_lf() {
    let (mut client, mut server) = duplex(1024);
    client.write_all(b"GET / HTTP/1.1\n").await.unwrap();
    client.flush().await.unwrap();
    let error = read_head(&mut server, 1024, 64, Duration::from_secs(1))
        .await
        .err()
        .expect("expected head read error");
    assert!(matches!(error, HeadReadError::Malformed));
}

/// EOF before a complete head fails with `Incomplete`.
#[tokio::test]
async fn read_head_rejects_incomplete_head() {
    let (mut client, mut server) = duplex(1024);
    client
        .write_all(b"GET /shamir/v1/ping HTTP/1.1\r\nHost: x\r\n")
        .await
        .unwrap();
    client.flush().await.unwrap();
    drop(client);
    let error = read_head(&mut server, 1024, 64, Duration::from_secs(1))
        .await
        .err()
        .expect("expected head read error");
    assert!(matches!(error, HeadReadError::Incomplete));
}

/// An idle client past the deadline fails with `Timeout`.
#[tokio::test(start_paused = true)]
async fn read_head_times_out() {
    let (mut client, mut server) = duplex(1024);
    client
        .write_all(b"GET /shamir/v1/ping HTTP/1.1\r\nHost: x\r\n")
        .await
        .unwrap();
    client.flush().await.unwrap();
    let error = read_head(&mut server, 1024, 64, Duration::from_secs(1))
        .await
        .err()
        .expect("expected head read error");
    assert!(matches!(error, HeadReadError::Timeout));
}
