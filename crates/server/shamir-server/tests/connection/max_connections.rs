//! Global max-connections cap — verifies that the server refuses new
//! connections (TCP RST before TLS) when `max_active_connections` is hit.
//!
//! Cap = 2 → first two TCP+TLS handshakes succeed, the third one is
//! either reset by the server immediately or hangs and times out (the
//! exact behaviour depends on whether the server's accept loop has
//! polled the third connection yet — both outcomes are acceptable
//! evidence that the cap is enforced).

use std::path::PathBuf;
use std::time::Duration;

use tempfile::TempDir;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use zeroize::Zeroizing;

use shamir_transport_tcp::tls::{make_client_config_app_authenticated, AppLayerServerAuth};

use shamir_server::config::{
    Config, ConnectionSecurity, KdfConfig, ListenerConfig, ListenerKind, LoggingConfig,
    ProfileKind, SecurityConfig, TlsConfig,
};
use shamir_server::server::{BootstrapMode, ServerLauncher};

fn fast_kdf() -> KdfConfig {
    KdfConfig {
        memory_kb: 19_456,
        time: 2,
        parallelism: 1,
        argon2_version: 0x13,
    }
}

fn make_config(temp: &TempDir, max_conns: usize) -> Config {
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
            addr: "127.0.0.1:0".into(),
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
        security: SecurityConfig {
            connection: ConnectionSecurity {
                // Longer than the window in which a freed slot is retried: the
                // admission below must come from the dropped client, never
                // from this timeout ending the other one.
                auth_init_timeout_ms: 300_000,
                max_active_connections: max_conns,
                max_active_connections_per_ip: 0,
            },
            query_limits: Default::default(),
            tx: Default::default(),
            cursors: Default::default(),
            auth_init_rate_per_second: 1000,
            export_root: None,
            rest_listener: None,
            jack_listener: Default::default(),
        },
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cap_two_refuses_third_concurrent_client() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    let temp = TempDir::new().unwrap();
    let cfg = make_config(&temp, 2);
    let launcher = ServerLauncher {
        config: cfg,
        node_mode: Default::default(),
        bootstrap: BootstrapMode::Password {
            username: "admin".into(),
            password: Zeroizing::new(b"hunter2".to_vec()),
        },
    };
    let handle = launcher.launch().await.expect("launcher");
    let addr = handle.first_tls_exporter_addr().expect("bound");

    let connector = TlsConnector::from(
        make_client_config_app_authenticated(AppLayerServerAuth::exporter_bound()).unwrap(),
    );
    let server_name = rustls::pki_types::ServerName::try_from("localhost").unwrap();

    // First two — successful TLS handshakes. We HOLD them open (don't
    // drop) so the server's slot count stays at 2.
    let s1 = {
        let tcp = TcpStream::connect(addr).await.expect("tcp 1");
        connector
            .connect(server_name.clone(), tcp)
            .await
            .expect("tls 1")
    };
    let s2 = {
        let tcp = TcpStream::connect(addr).await.expect("tcp 2");
        connector
            .connect(server_name.clone(), tcp)
            .await
            .expect("tls 2")
    };

    // Third — the server should refuse via `try_acquire == None`. Since
    // the limiter check happens BEFORE TLS, the server kernel-closes the
    // socket immediately. Different OSes surface this differently:
    //
    //   * Linux/macOS: TLS handshake fails with "connection reset" /
    //     "early eof" / similar within a few ms.
    //   * Windows (including this CI host): the kernel may complete the
    //     TCP 3-way handshake before the userland accept-loop drops it,
    //     so `TcpStream::connect` succeeds; the TLS handshake then sees
    //     the abrupt close.
    //
    // Either way, the TLS handshake MUST NOT complete successfully.
    let attempt_name = server_name.clone();
    let attempt = async {
        let tcp = TcpStream::connect(addr).await?;
        connector.connect(attempt_name, tcp).await
    };
    let result = tokio::time::timeout(Duration::from_secs(2), attempt).await;
    match result {
        Ok(Ok(_tls_stream)) => {
            panic!(
                "server should NOT have completed TLS handshake — cap is 2 and we have 2 active"
            );
        }
        Ok(Err(_e)) => { /* TLS failed — expected */ }
        Err(_elapsed) => { /* TLS hung past timeout — also expected (kernel held SYN-RECEIVED) */
        }
    }

    drop(s1);
    let s3 = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            if let Ok(tcp) = TcpStream::connect(addr).await {
                if let Ok(Ok(stream)) = tokio::time::timeout(
                    Duration::from_secs(3),
                    connector.connect(server_name.clone(), tcp),
                )
                .await
                {
                    break stream;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("TLS must succeed after a connection slot is released");

    // The held clients go first, so that the shutdown does not wait for them.
    drop(s2);
    drop(s3);
    handle.shutdown().await;
}
