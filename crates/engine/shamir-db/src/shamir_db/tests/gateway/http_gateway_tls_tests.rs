use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::time::Duration;

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};
use rustls::{RootCertStore, ServerConfig};
use shamir_engine::function::{HttpRequest, HttpResponse, NetGatewayError, ResolvedPin};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

use crate::shamir_db::gateway::http_exchange::{system_tls, tls_config};
use crate::shamir_db::http_gateway::{prepare_request, HttpNetGateway};

const DEADLINE: Duration = Duration::from_secs(15);

fn self_signed(name: &str) -> (CertificateDer<'static>, Arc<ServerConfig>) {
    let certified = rcgen::generate_simple_self_signed(vec![name.to_string()]).unwrap();
    let certificate = certified.cert.der().clone();
    let key = PrivatePkcs8KeyDer::from(certified.key_pair.serialize_der());
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![certificate.clone()], key.into())
        .unwrap();
    (certificate, Arc::new(config))
}

fn trusting(certificate: CertificateDer<'static>) -> HttpNetGateway {
    let mut roots = RootCertStore::empty();
    roots.add(certificate).unwrap();
    HttpNetGateway::new(vec![]).with_tls_config(tls_config(roots).unwrap())
}

/// `https://<host>` against a local server that shows `served`.
async fn fetch_https(
    gateway: &HttpNetGateway,
    host: &str,
    served: Arc<ServerConfig>,
) -> Result<HttpResponse, NetGatewayError> {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let pin = ResolvedPin {
        host: host.to_string(),
        port,
        pinned_ips: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
    };
    let server = async {
        let (stream, _) = listener.accept().await.unwrap();
        // The client refuses a bad certificate during the handshake.
        let Ok(mut stream) = TlsAcceptor::from(served).accept(stream).await else {
            return;
        };
        let mut request = Vec::new();
        let mut chunk = [0u8; 1024];
        while !request.windows(4).any(|window| window == b"\r\n\r\n") {
            match stream.read(&mut chunk).await {
                Ok(n) if n > 0 => request.extend_from_slice(&chunk[..n]),
                _ => return,
            }
        }
        let _ = stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\nsecure")
            .await;
        let _ = stream.shutdown().await;
    };
    let request = prepare_request(HttpRequest {
        method: "GET".into(),
        url: format!("https://{host}:{port}/"),
        headers: vec![],
        body: vec![],
    })
    .unwrap();
    let (result, ()) = tokio::time::timeout(DEADLINE, async {
        tokio::join!(gateway.send_pinned(request, &pin), server)
    })
    .await
    .expect("https exchange timed out");
    result
}

fn assert_handshake_failed(result: Result<HttpResponse, NetGatewayError>) {
    match result {
        Err(NetGatewayError::Transport(message)) => {
            assert!(message.contains("TLS handshake failed"), "{message}")
        }
        other => panic!("expected a TLS failure, got {other:?}"),
    }
}

#[tokio::test]
async fn https_with_a_trusted_certificate_succeeds() {
    // A DNS name and an IP address are both checked against the certificate.
    for host in ["localhost", "127.0.0.1"] {
        let (certificate, server) = self_signed(host);
        let response = fetch_https(&trusting(certificate), host, server)
            .await
            .unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"secure");
    }
}

#[tokio::test]
async fn https_with_an_untrusted_certificate_is_refused() {
    let (_, server) = self_signed("localhost");
    let (other, _) = self_signed("localhost");
    assert_handshake_failed(fetch_https(&trusting(other), "localhost", server).await);
}

#[tokio::test]
async fn https_with_a_certificate_of_another_host_is_refused() {
    for host in ["localhost", "127.0.0.1"] {
        let (certificate, server) = self_signed("other.test");
        assert_handshake_failed(fetch_https(&trusting(certificate), host, server).await);
    }
}

#[test]
fn a_configured_certificate_file_is_read_once_and_an_empty_one_is_retried() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("trusted.pem");
    std::fs::write(&store, "").unwrap();
    // Before the runtime starts its threads; nextest gives each test a process.
    std::env::set_var("SSL_CERT_FILE", &store);
    std::env::remove_var("SSL_CERT_DIR");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let gateway = HttpNetGateway::new(vec![]);
        let (certificate, server) = self_signed("localhost");

        match system_tls().await {
            Err(NetGatewayError::Transport(message)) => {
                assert!(message.contains("no trusted certificates"), "{message}")
            }
            other => panic!("expected an empty store, got {other:?}"),
        }

        let pem = format!(
            "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
            BASE64.encode(&certificate)
        );
        std::fs::write(&store, pem).unwrap();
        let response = fetch_https(&gateway, "localhost", server).await.unwrap();
        assert_eq!(response.body, b"secure");

        // Read once: the file is no longer needed.
        std::fs::remove_file(&store).unwrap();
        system_tls().await.expect("kept certificates");
    });
}

/// Linux may have no certificate package; these systems always have a store.
#[cfg(any(windows, target_os = "macos"))]
#[tokio::test]
async fn the_store_of_the_operating_system_is_loaded() {
    system_tls().await.expect("trusted certificates");
}
