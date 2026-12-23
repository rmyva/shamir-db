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

use crate::client::api::admin::rest::http::{exchange, parse_head, split_authority};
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
