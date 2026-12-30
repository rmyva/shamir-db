use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[cfg(target_os = "linux")]
use base64::engine::general_purpose::STANDARD as BASE64;
#[cfg(target_os = "linux")]
use base64::Engine as _;
use futures::future::join_all;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{
    CertificateError, DigitallySignedStruct, RootCertStore, ServerConfig, SignatureScheme,
};
use shamir_engine::function::{HttpRequest, HttpResponse, NetGatewayError, ResolvedPin};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio_rustls::TlsAcceptor;

use crate::shamir_db::gateway::http_exchange::{
    client_config, system_tls, tls_config, TLS_HANDSHAKE_LIMIT,
};
use crate::shamir_db::http_gateway::{prepare_request, HttpNetGateway};

const DEADLINE: Duration = Duration::from_secs(15);
/// Prefix of every certificate refusal of rustls.
const INVALID: &str = "invalid peer certificate";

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

/// What a [`ProbeVerifier`] has seen.
#[derive(Debug, Default)]
struct Calls {
    total: AtomicUsize,
    active: AtomicUsize,
    peak: AtomicUsize,
}

/// Stands in for the verifier of the operating system.
#[derive(Debug)]
struct ProbeVerifier {
    inner: Arc<dyn ServerCertVerifier>,
    started: Mutex<Option<oneshot::Sender<()>>>,
    calls: Arc<Calls>,
    sleep: Duration,
    refusal: Option<CertificateError>,
}

impl ServerCertVerifier for ProbeVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        // Deliberately blocks to exercise the platform-verifier offload boundary.
        self.calls.total.fetch_add(1, Ordering::AcqRel);
        let active = self.calls.active.fetch_add(1, Ordering::AcqRel) + 1;
        self.calls.peak.fetch_max(active, Ordering::AcqRel);
        if let Some(started) = self.started.lock().unwrap().take() {
            let _ = started.send(());
        }
        std::thread::sleep(self.sleep);
        self.calls.active.fetch_sub(1, Ordering::AcqRel);
        if let Some(refusal) = &self.refusal {
            return Err(rustls::Error::InvalidCertificate(refusal.clone()));
        }
        self.inner
            .verify_server_cert(end_entity, intermediates, server_name, ocsp_response, now)
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls12_signature(message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        self.inner.verify_tls13_signature(message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.inner.supported_verify_schemes()
    }
}

fn probe(
    certificates: Vec<CertificateDer<'static>>,
    sleep: Duration,
    refusal: Option<CertificateError>,
) -> (HttpNetGateway, Arc<Calls>, oneshot::Receiver<()>) {
    let mut roots = RootCertStore::empty();
    for certificate in certificates {
        roots.add(certificate).unwrap();
    }
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let inner = WebPkiServerVerifier::builder_with_provider(Arc::new(roots), provider)
        .build()
        .unwrap();
    let calls = Arc::new(Calls::default());
    let (started_tx, started_rx) = oneshot::channel();
    let config = client_config(Arc::new(ProbeVerifier {
        inner,
        started: Mutex::new(Some(started_tx)),
        calls: Arc::clone(&calls),
        sleep,
        refusal,
    }))
    .unwrap();
    let gateway = HttpNetGateway::new(vec![]).with_tls_config(config);
    (gateway, calls, started_rx)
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

fn assert_handshake_failed(result: Result<HttpResponse, NetGatewayError>, reason: &str) {
    match result {
        Err(NetGatewayError::Transport(message)) => assert!(
            message.contains("TLS handshake failed:") && message.contains(reason),
            "expected {reason:?} in {message}"
        ),
        other => panic!("expected a TLS failure, got {other:?}"),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn a_sleeping_certificate_verifier_does_not_block_the_runtime() {
    let (certificate, server) = self_signed("localhost");
    let (gateway, calls, started_rx) = probe(vec![certificate], Duration::from_secs(1), None);
    let fetch = tokio::spawn(async move { fetch_https(&gateway, "localhost", server).await });

    tokio::time::timeout(DEADLINE, started_rx)
        .await
        .expect("verifier did not start")
        .expect("verifier start signal was dropped");
    assert_eq!(
        calls.active.load(Ordering::Acquire),
        1,
        "the single-thread runtime did not progress while certificate verification slept"
    );

    let response = tokio::time::timeout(DEADLINE, fetch)
        .await
        .expect("https exchange timed out")
        .expect("fetch task panicked")
        .unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"secure");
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

#[tokio::test(flavor = "current_thread")]
async fn cancelling_a_tls_handshake_closes_its_socket() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (certificate, served) = self_signed("localhost");
    let (gateway, _, started_rx) = probe(vec![certificate], Duration::from_millis(300), None);
    let pin = ResolvedPin {
        host: "localhost".into(),
        port,
        pinned_ips: vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
    };
    let request = prepare_request(HttpRequest {
        method: "GET".into(),
        url: format!("https://localhost:{port}/"),
        headers: vec![],
        body: vec![],
    })
    .unwrap();
    let client = tokio::spawn(async move { gateway.send_pinned(request, &pin).await });
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        match TlsAcceptor::from(served).accept(stream).await {
            Err(_) => true,
            Ok(mut stream) => {
                let mut byte = [0u8; 1];
                matches!(stream.read(&mut byte).await, Ok(0) | Err(_))
            }
        }
    });

    tokio::time::timeout(DEADLINE, started_rx)
        .await
        .expect("verifier did not start")
        .expect("verifier start signal was dropped");
    client.abort();
    assert!(tokio::time::timeout(DEADLINE, client)
        .await
        .expect("client task did not cancel")
        .unwrap_err()
        .is_cancelled());
    assert!(
        tokio::time::timeout(DEADLINE, server)
            .await
            .expect("server handshake did not close")
            .expect("server task panicked"),
        "server handshake unexpectedly completed after client cancellation"
    );
}

#[tokio::test]
async fn https_with_an_untrusted_certificate_is_refused() {
    let (_, server) = self_signed("localhost");
    let (other, _) = self_signed("localhost");
    assert_handshake_failed(
        fetch_https(&trusting(other), "localhost", server).await,
        INVALID,
    );
}

#[tokio::test]
async fn https_with_a_certificate_of_another_host_is_refused() {
    for host in ["localhost", "127.0.0.1"] {
        let (certificate, server) = self_signed("other.test");
        assert_handshake_failed(
            fetch_https(&trusting(certificate), host, server).await,
            "not valid for name",
        );
    }
}

#[tokio::test]
async fn a_revoked_certificate_is_refused_by_name() {
    let (certificate, server) = self_signed("localhost");
    let (gateway, _, _started) = probe(
        vec![certificate],
        Duration::ZERO,
        Some(CertificateError::Revoked),
    );
    assert_handshake_failed(fetch_https(&gateway, "localhost", server).await, "Revoked");
}

/// A resumed session would skip the verifier.
#[tokio::test]
async fn every_connection_verifies_the_certificate_again() {
    let (certificate, server) = self_signed("localhost");
    let (gateway, calls, _started) = probe(vec![certificate], Duration::ZERO, None);
    for _ in 0..3 {
        let response = fetch_https(&gateway, "localhost", Arc::clone(&server))
            .await
            .unwrap();
        assert_eq!(response.body, b"secure");
    }
    assert_eq!(calls.total.load(Ordering::Acquire), 3);
}

#[tokio::test(flavor = "current_thread")]
async fn simultaneous_verifications_stay_within_the_limit() {
    let (certificate, server) = self_signed("localhost");
    let (gateway, calls, _started) = probe(vec![certificate], Duration::from_millis(200), None);
    let requests = TLS_HANDSHAKE_LIMIT + 6;
    let results =
        join_all((0..requests).map(|_| fetch_https(&gateway, "localhost", Arc::clone(&server))))
            .await;
    assert!(results.iter().all(Result::is_ok), "{results:?}");
    assert_eq!(calls.total.load(Ordering::Acquire), requests);
    assert!(calls.peak.load(Ordering::Acquire) <= TLS_HANDSHAKE_LIMIT);
}

#[cfg(target_os = "linux")]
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

#[tokio::test]
async fn https_with_an_untrusted_system_certificate_is_refused() {
    let (_, server) = self_signed("localhost");
    let system = match system_tls().await {
        Ok(config) => config,
        Err(NetGatewayError::Transport(message))
            if cfg!(target_os = "linux") && message.contains("no trusted certificates") =>
        {
            return;
        }
        Err(error) => panic!("could not load system TLS verifier: {error:?}"),
    };
    let gateway = HttpNetGateway::new(vec![]).with_tls_config(system);
    assert_handshake_failed(fetch_https(&gateway, "localhost", server).await, INVALID);
}

/// Linux may have no certificate package; these systems always have a store.
#[cfg(any(windows, target_os = "macos"))]
#[tokio::test]
async fn the_store_of_the_operating_system_is_loaded() {
    system_tls().await.expect("trusted certificates");
}
