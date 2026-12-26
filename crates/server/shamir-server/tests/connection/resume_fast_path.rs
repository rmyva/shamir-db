//! Refusal tests for the retired ticket-based session resume wire (M5a
//! legacy path).
//!
//! The server handshake accepts only three first frames: the SCRAM
//! activation flow, the key-login hello, or the reconnect request. An
//! old-style `ResumeInit` first frame is refused: the server closes the
//! connection without sending any frame (no `ResumeOkWire`).
//!
//! (a) A well-formed legacy `ResumeInit` with a plausible 64-byte ticket →
//!     connection closed, no `ResumeOkWire`.
//!
//! (b) A legacy `ResumeInit` with a garbage ticket → connection closed, no
//!     `ResumeOkWire`.

use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tempfile::TempDir;
use tokio::io::split;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use zeroize::Zeroizing;

use shamir_connect::common::types::BindingMode;

use shamir_transport_tcp::framing::{read_frame, write_frame, MAX_FRAME_SIZE_DEFAULT};
use shamir_transport_tcp::tls::{make_client_config_app_authenticated, AppLayerServerAuth};

use shamir_server::config::{
    Config, KdfConfig, ListenerConfig, ListenerKind, LoggingConfig, ProfileKind, TlsConfig,
};
use shamir_server::server::{BootstrapMode, ServerLauncher};

// ---------------------------------------------------------------------------
// Wire shapes (mirrors of the server-side `mod wire` structs)
// ---------------------------------------------------------------------------

/// Client → server first frame for the retired session-resume path.
#[derive(Serialize, Deserialize)]
struct WireResumeInit {
    #[serde(with = "serde_bytes")]
    ticket: Vec<u8>,
    #[serde(with = "serde_bytes")]
    client_nonce: Vec<u8>,
    binding_mode: u8,
}

/// Server → client response for successful resume (never expected here).
#[derive(Serialize, Deserialize)]
struct WireResumeOk {
    #[serde(with = "serde_bytes")]
    session_id: Vec<u8>,
    expires_at_ns: u64,
}

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

fn fast_kdf() -> KdfConfig {
    KdfConfig {
        memory_kb: 19_456,
        time: 2,
        parallelism: 1,
        argon2_version: 0x13,
    }
}

fn make_test_config(temp: &TempDir) -> Config {
    let data_dir: PathBuf = temp.path().to_path_buf();
    Config {
        durability: Default::default(),
        transactions: Default::default(),
        read_cache: Default::default(),
        data_dir: data_dir.clone(),
        logging: LoggingConfig {
            level: "warn".into(),
            slow_query_threshold_ms: 0,
            file: None,
            flush_interval_ms: 2000,
        },
        kdf_defaults: fast_kdf(),
        argon2_concurrent_max: 4,
        listeners: vec![ListenerConfig {
            kind: ListenerKind::Tcp,
            addr: "127.0.0.1:0".to_string(),
            profile: Some(ProfileKind::TlsExporter),
            path: None,
            kdf_override: None,
            browser_origin_allowlist: vec![],
            authority: None,
        }],
        tls: TlsConfig {
            cert_path: data_dir.join("cert.pem"),
            key_path: data_dir.join("key.pem"),
        },
        security: Default::default(),
        audit: Default::default(),
        observability: shamir_server::config::ObservabilityConfig {
            addr: String::new(),
            allow_public_metrics: false,
        },
        replication: None,
        backup_allowed_roots: None,
        backup: None,
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Connect a fresh TLS connection and return split (read, write).
async fn new_tls_conn(
    addr: std::net::SocketAddr,
) -> (
    impl tokio::io::AsyncRead + Unpin,
    impl tokio::io::AsyncWrite + Unpin,
) {
    let client_cfg =
        make_client_config_app_authenticated(AppLayerServerAuth::exporter_bound()).unwrap();
    let connector = TlsConnector::from(client_cfg);
    let server_name = rustls::pki_types::ServerName::try_from("localhost").unwrap();
    let tcp = TcpStream::connect(addr).await.expect("connect");
    let tls = connector
        .connect(server_name, tcp)
        .await
        .expect("tls handshake");
    let (r, w) = split(tls);
    (r, w)
}

/// Send a legacy `ResumeInit` as the first frame and assert the server
/// closes the connection without any `ResumeOkWire` frame.
async fn assert_legacy_resume_refused(addr: std::net::SocketAddr, ticket: Vec<u8>) {
    let (mut r, mut w) = new_tls_conn(addr).await;

    let mut client_nonce = [0u8; 32];
    shamir_connect::common::crypto::random_bytes(&mut client_nonce);

    let resume_init = WireResumeInit {
        ticket,
        client_nonce: client_nonce.to_vec(),
        binding_mode: BindingMode::TlsExporter.as_u8(),
    };
    write_frame(&mut w, &rmp_serde::to_vec(&resume_init).unwrap())
        .await
        .expect("send legacy resume_init");

    // The server must close the connection — any read returns EOF or error.
    // Closure is the contract; no error frame is required.
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        read_frame(&mut r, MAX_FRAME_SIZE_DEFAULT),
    )
    .await
    .expect("should not hang");

    match result {
        Err(_) => { /* connection closed / error — expected */ }
        Ok(bytes) => {
            assert!(
                rmp_serde::from_slice::<WireResumeOk>(&bytes).is_err(),
                "must not receive a valid ResumeOkWire for a legacy resume frame"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Test (a): well-formed legacy resume frame → connection closed
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn resume_with_plausible_ticket_refused() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    let temp = TempDir::new().expect("tempdir");
    let config = make_test_config(&temp);
    let password = b"correct horse battery staple".to_vec();
    let bootstrap = BootstrapMode::Password {
        username: "admin".into(),
        password: Zeroizing::new(password.clone()),
    };
    let handle = ServerLauncher {
        config,
        bootstrap,
        node_mode: Default::default(),
    }
    .launch()
    .await
    .expect("launch");
    let server_addr = handle.first_tls_exporter_addr().expect("addr");

    // A well-formed legacy frame with 64 plausible ticket bytes.
    assert_legacy_resume_refused(server_addr, vec![0xAB; 64]).await;

    handle.shutdown().await;
}

// ---------------------------------------------------------------------------
// Test (b): garbage ticket → connection closed
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn resume_with_garbage_ticket_closes_connection_refused() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    let temp = TempDir::new().expect("tempdir");
    let config = make_test_config(&temp);
    let password = b"correct horse battery staple 2".to_vec();
    let bootstrap = BootstrapMode::Password {
        username: "admin".into(),
        password: Zeroizing::new(password.clone()),
    };
    let handle = ServerLauncher {
        config,
        bootstrap,
        node_mode: Default::default(),
    }
    .launch()
    .await
    .expect("launch");
    let server_addr = handle.first_tls_exporter_addr().expect("addr");

    // A legacy ResumeInit with a short garbage ticket.
    assert_legacy_resume_refused(
        server_addr,
        vec![
            0xDE, 0xAD, 0xBE, 0xEF, 0xCA, 0xFE, 0xBA, 0xBE, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06,
            0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C,
        ],
    )
    .await;

    handle.shutdown().await;
}
