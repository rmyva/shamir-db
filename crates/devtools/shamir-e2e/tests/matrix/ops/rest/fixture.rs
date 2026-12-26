//! A server with one TLS stream listener and the HTTPS REST listener, both on
//! ephemeral ports.

use std::net::SocketAddr;

use tempfile::TempDir;
use zeroize::Zeroizing;

use shamir_server::config::{
    Config, ConnectionSecurity, KdfConfig, ListenerConfig, ListenerKind, LoggingConfig,
    ObservabilityConfig, ProfileKind, RestListenerConfig, SecurityConfig, TlsConfig,
};
use shamir_server::server::{BootstrapMode, ServerHandle, ServerLauncher};

use crate::common::{PASSWORD, USERNAME};

pub struct Settings {
    pub nonce_ttl_ms: u32,
    pub connections_per_ip: usize,
    /// The authority the server is configured with; `None` is its own address.
    pub authority: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            nonce_ttl_ms: 30_000,
            connections_per_ip: 100,
            authority: None,
        }
    }
}

pub struct Fixture {
    pub handle: ServerHandle,
    /// The TLS stream listener.
    pub tcp: SocketAddr,
    /// `host:port` of the REST listener.
    pub authority: String,
    _temp: TempDir,
}

pub async fn boot(settings: Settings) -> Fixture {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let temp = TempDir::new().expect("tempdir");
    let configured = settings.authority.clone();
    let launcher = ServerLauncher {
        node_mode: Default::default(),
        config: make_config(&temp, settings),
        bootstrap: BootstrapMode::Password {
            username: USERNAME.into(),
            password: Zeroizing::new(PASSWORD.to_vec()),
        },
    };
    let handle = launcher.launch().await.expect("launcher boot");
    let tcp = handle.first_tls_exporter_addr().expect("stream listener");
    let rest = handle.rest_addr.expect("REST listener");
    Fixture {
        handle,
        tcp,
        authority: configured.unwrap_or_else(|| format!("127.0.0.1:{}", rest.port())),
        _temp: temp,
    }
}

fn make_config(temp: &TempDir, settings: Settings) -> Config {
    let data_dir = temp.path().to_path_buf();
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
        security: SecurityConfig {
            // Above the default, which starves repeated logins during the
            // limiter's post-boot warmup.
            auth_init_rate_per_second: 1_000,
            connection: ConnectionSecurity {
                max_active_connections_per_ip: settings.connections_per_ip,
                ..Default::default()
            },
            rest_listener: Some(RestListenerConfig {
                enabled: true,
                addr: "127.0.0.1:0".into(),
                authority: settings.authority.unwrap_or_else(|| "127.0.0.1:0".into()),
                nonce_ttl_ms: settings.nonce_ttl_ms,
            }),
            ..Default::default()
        },
        audit: Default::default(),
        observability: ObservabilityConfig {
            addr: String::new(),
            allow_public_metrics: false,
        },
        replication: None,
        backup_allowed_roots: None,
        backup: None,
    }
}
