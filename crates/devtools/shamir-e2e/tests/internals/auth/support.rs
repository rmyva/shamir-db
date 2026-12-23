//! A TLS-TCP server on a given data directory and a client for it.

use std::net::SocketAddr;
use std::path::PathBuf;

use tempfile::TempDir;
use zeroize::Zeroizing;

use shamir_client::{Client, ClientError, ConnectOptions};
use shamir_server::config::{
    Config, KdfConfig, ListenerConfig, ListenerKind, LoggingConfig, ProfileKind, SecurityConfig,
    TlsConfig,
};
use shamir_server::server::{BootstrapMode, ServerHandle, ServerLauncher};

pub(super) fn config(temp: &TempDir) -> Config {
    let data_dir: PathBuf = temp.path().to_path_buf();
    Config {
        data_dir: data_dir.clone(),
        logging: LoggingConfig {
            level: "warn".into(),
            slow_query_threshold_ms: 0,
            file: None,
            flush_interval_ms: 2000,
        },
        durability: Default::default(),
        transactions: Default::default(),
        read_cache: Default::default(),
        kdf_defaults: KdfConfig {
            memory_kb: 19_456,
            time: 2,
            parallelism: 1,
            argon2_version: 0x13,
        },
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
        // The default rate allows 2 logins at once during the 60 s boot warmup.
        security: SecurityConfig {
            auth_init_rate_per_second: 1_000,
            ..Default::default()
        },
        audit: Default::default(),
        observability: shamir_server::config::ObservabilityConfig {
            addr: String::new(),
            allow_public_metrics: false,
        },
        replication: None,
        backup: None,
    }
}

/// Launches on `temp`, riding out the directory lock a just-stopped server
/// releases a moment after its shutdown resolves.
pub(super) async fn launch(temp: &TempDir, bootstrap: impl Fn() -> BootstrapMode) -> ServerHandle {
    for _ in 0..200 {
        let launched = ServerLauncher {
            node_mode: Default::default(),
            config: config(temp),
            bootstrap: bootstrap(),
        }
        .launch()
        .await;
        match launched {
            Ok(handle) => return handle,
            Err(e) if format!("{e:?}").contains("Locked") => {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            Err(e) => panic!("launcher boot failed: {e:?}"),
        }
    }
    panic!("the data directory stayed locked");
}

/// Opens a store of a stopped server, riding out the same late lock release.
pub(super) async fn reopen<T, E: std::fmt::Debug>(open: impl Fn() -> Result<T, E>) -> T {
    for _ in 0..200 {
        match open() {
            Ok(store) => return store,
            Err(e) if format!("{e:?}").contains("Locked") => {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            Err(e) => panic!("store open failed: {e:?}"),
        }
    }
    panic!("the store stayed locked");
}

pub(super) async fn connect(
    addr: SocketAddr,
    username: &str,
    password: &str,
) -> Result<Client, ClientError> {
    Client::connect(ConnectOptions {
        addr,
        server_name: "localhost".into(),
        username: username.into(),
        password: Zeroizing::new(password.as_bytes().to_vec()),
        accept_new_host: true,
        trusted_pin: None,
        connect_timeout: None,
        handshake_timeout: None,
        request_timeout: None,
    })
    .await
}

pub(super) fn with_password(username: &str, password: &str) -> impl Fn() -> BootstrapMode {
    let username = username.to_owned();
    let password = Zeroizing::new(password.as_bytes().to_vec());
    move || BootstrapMode::Password {
        username: username.clone(),
        password: password.clone(),
    }
}

pub(super) fn with_token() -> BootstrapMode {
    BootstrapMode::RandomToken {
        username: None,
        token_path: None,
    }
}
