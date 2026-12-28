//! The REST exchange: authority parsing, reply heads and the unknown outcome
//! of a lost reply.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::CertificateDer;
use shamir_connect::common::crypto::sha256;
use shamir_transport_tcp::tls::{generate_self_signed_server_cert, make_server_config_from_pem};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

use crate::client::api::admin::rest::http::{
    exchange, parse_head, split_authority, HeadBuf, HeadScan,
};
use crate::client::api::admin::rest::trust::pinned_connector;

#[test]
fn authorities_split_into_host_and_port() {
    assert_eq!(split_authority("db.example.com"), ("db.example.com", 443));
    assert_eq!(split_authority("localhost:8443"), ("localhost", 8443));
    assert_eq!(split_authority("[::1]:8443"), ("::1", 8443));
    assert_eq!(split_authority("[::1]"), ("::1", 443));
}

#[test]
fn reply_heads_give_status_and_length() {
    assert_eq!(
        parse_head(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n"),
        Some((401, 0))
    );
    assert_eq!(parse_head(b"HTTP/1.0 200 OK\r\n\r\n"), None);
    assert_eq!(parse_head(b"HTTP/1.1 200 OK\r\n\r\n"), None);
}

/// A response head of exactly `total` bytes ending with the delimiter.
fn head_of(total: usize) -> Vec<u8> {
    let prefix = b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nX-Pad: ";
    let mut head = prefix.to_vec();
    head.resize(total - 4, b'a');
    head.extend_from_slice(b"\r\n\r\n");
    head
}

fn push_all(head: &mut HeadBuf, splits: &[usize]) -> Result<HeadScan, crate::error::ClientError> {
    let bytes = head_of(splits.iter().sum());
    let mut at = 0;
    let mut last = HeadScan::Partial;
    for size in splits {
        last = head.push(&bytes[at..at + size])?;
        if matches!(last, HeadScan::Complete { .. }) {
            return Ok(last);
        }
        at += size;
    }
    Ok(last)
}

/// The head-limit verdict must not depend on how the stream split the
/// bytes: 16 384 bytes pass at any split, 16 385 fail at any split —
/// including when the body rides in the same read.
#[test]
fn head_limit_is_split_independent() {
    // A head at the limit passes at every split.
    for splits in [
        &[16_384][..],
        &[4_096, 4_096, 4_096, 4_096][..],
        &[8_192, 8_192][..],
    ] {
        let mut head = HeadBuf::default();
        assert!(matches!(
            push_all(&mut head, splits).unwrap(),
            HeadScan::Complete { .. }
        ));
        assert_eq!(head.bytes().len(), 16_384);
    }
    // One byte over fails at every split — the old code accepted the
    // `4096 × 4 + 2` split by checking the buffer size before the delimiter
    // search on every read.
    for splits in [
        &[16_385][..],
        &[4_096, 4_096, 4_096, 4_096, 1][..],
        &[4_096, 4_096, 4_096, 4_095, 1, 1][..],
    ] {
        let mut head = HeadBuf::default();
        assert!(push_all(&mut head, splits).is_err());
    }
    // A head over the limit with body bytes in the same read still fails.
    let mut head = HeadBuf::default();
    let mut bytes = head_of(16_385);
    bytes.extend_from_slice(b"body");
    assert!(head.push(&bytes).is_err());
    // Body bytes of a legal head are handed back, not counted against it.
    let mut head = HeadBuf::default();
    let mut bytes = head_of(100);
    bytes.extend_from_slice(b"body");
    match head.push(&bytes).unwrap() {
        HeadScan::Complete { body } => {
            assert_eq!(head.bytes().len(), 100);
            assert_eq!(body, b"body");
        }
        HeadScan::Partial => panic!("head should be complete"),
    }
}

/// A server that takes the request and closes, and its certificate hash.
async fn mute_server() -> (String, [u8; 32]) {
    let (cert, key) = generate_self_signed_server_cert(vec!["localhost".to_owned()]).unwrap();
    let der = CertificateDer::from_pem_slice(cert.as_bytes()).unwrap();
    let acceptor = TlsAcceptor::from(make_server_config_from_pem(&cert, &key).unwrap());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                if let Ok(mut tls) = acceptor.accept(tcp).await {
                    let mut request = [0u8; 1024];
                    let _ = tls.read(&mut request).await;
                    let _ = tls.shutdown().await;
                }
            });
        }
    });
    (format!("127.0.0.1:{port}"), sha256(&der))
}

#[tokio::test]
async fn a_reply_lost_after_the_request_is_marked_sent() {
    let (authority, pin) = mute_server().await;
    let connector = pinned_connector(pin).unwrap();
    let sent = Arc::new(AtomicBool::new(false));
    assert!(
        exchange(&connector, &authority, b"POST / HTTP/1.1\r\n\r\n", &sent)
            .await
            .is_err()
    );
    assert!(sent.load(Ordering::Acquire));
}

#[tokio::test]
async fn another_certificate_is_refused_before_anything_is_sent() {
    let (authority, mut pin) = mute_server().await;
    pin[0] ^= 1;
    let connector = pinned_connector(pin).unwrap();
    let sent = AtomicBool::new(false);
    assert!(
        exchange(&connector, &authority, b"POST / HTTP/1.1\r\n\r\n", &sent)
            .await
            .is_err()
    );
    assert!(!sent.load(Ordering::Acquire));
}
