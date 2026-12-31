//! A launched server collects its metrics over HTTP or without it, never both,
//! and `server_metrics` answers with live values either way.

use std::path::Path;
use std::time::Duration;

use shamir_client::{Client, ConnectOptions};
use shamir_query_types::admin::observe::{MetricValue, ServerMetricsReq};
use zeroize::Zeroizing;

use crate::config::{
    Config, KdfConfig, ListenerConfig, ListenerKind, LoggingConfig, ObservabilityConfig,
    ProfileKind, TlsConfig,
};
use crate::server::{BootstrapMode, ServerHandle, ServerLauncher};

const CALL_TIMEOUT: Duration = Duration::from_secs(120);
const USERNAME: &str = "metrics_fixture";
const PASSWORD: &[u8] = b"launcher metrics fixture password";
const CONNECTION_LIMIT: usize = 7;

fn config(data_dir: &Path, observability: &str) -> Config {
    let mut config = Config {
        data_dir: data_dir.to_path_buf(),
        logging: LoggingConfig {
            level: "warn".into(),
            ..LoggingConfig::default()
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
            profile: Some(ProfileKind::Plain),
            path: None,
            kdf_override: None,
            browser_origin_allowlist: Vec::new(),
            authority: None,
        }],
        tls: TlsConfig {
            cert_path: data_dir.join("cert.pem"),
            key_path: data_dir.join("key.pem"),
        },
        security: Default::default(),
        audit: Default::default(),
        observability: ObservabilityConfig {
            addr: observability.into(),
            allow_public_metrics: false,
        },
        replication: None,
        backup_allowed_roots: None,
        backup: None,
    };
    config.security.auth_init_rate_per_second = 64;
    config.security.connection.max_active_connections = CONNECTION_LIMIT;
    config
}

async fn launch(data_dir: &Path, observability: &str) -> (ServerHandle, Client) {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let launcher = ServerLauncher {
        config: config(data_dir, observability),
        bootstrap: BootstrapMode::Password {
            username: USERNAME.into(),
            password: Zeroizing::new(PASSWORD.to_vec()),
        },
        node_mode: Default::default(),
    };
    let handle = Box::pin(launcher.launch()).await.expect("launcher boot");
    let mut options = ConnectOptions::new(
        handle.bound_addrs[0].expect("plain TCP port bound"),
        "localhost".into(),
        USERNAME.into(),
        Zeroizing::new(PASSWORD.to_vec()),
    );
    options.accept_new_host = true;
    options.connect_timeout = Some(CALL_TIMEOUT);
    options.handshake_timeout = Some(CALL_TIMEOUT);
    options.request_timeout = Some(CALL_TIMEOUT);
    let client = Box::pin(Client::connect_plain(options))
        .await
        .expect("superuser login");
    (handle, client)
}

/// The value of the only sample whose name begins with `name`.
async fn gauge(client: &Client, name: &str) -> f64 {
    let request = ServerMetricsReq {
        name_prefix: Some(name.into()),
        limit: None,
    };
    let reply = client
        .server_metrics("default", request)
        .await
        .expect("metrics");
    match reply.samples.as_slice() {
        [sample] if sample.name == name => match sample.value {
            Some(MetricValue::Gauge(value)) => value,
            other => panic!("{name} is no gauge: {other:?}"),
        },
        other => panic!("one sample of {name} was expected: {other:?}"),
    }
}

/// Zeros and missing series are what a state without its sources gives.
async fn assert_live(client: &Client) {
    assert_eq!(gauge(client, "shamir_active_requests").await, 1.0);
    assert_eq!(gauge(client, "shamir_active_sessions").await, 1.0);
    assert_eq!(gauge(client, "shamir_connections_active").await, 1.0);
    let limit = gauge(client, "shamir_connections_limit").await;
    assert_eq!(limit, CONNECTION_LIMIT as f64);
}

async fn stop(mut handle: ServerHandle, client: Client) {
    client.close().await;
    drop(handle.activity_test_seam.take());
    let report = Box::pin(handle.shutdown()).await;
    assert!(report.is_clean(), "{report:?}");
}

/// One boot over `observability`, and whether it runs the endpoint. A boot needs
/// more stack than a test thread has.
fn boots(observability: &'static str, endpoint: bool) {
    let body = move || async move {
        let temp = tempfile::tempdir().expect("boot tempdir");
        let (handle, client) = Box::pin(launch(temp.path(), observability)).await;
        assert_eq!(handle.observability.is_some(), endpoint);
        assert_eq!(handle.metrics_only.is_some(), !endpoint);
        assert_live(&client).await;
        stop(handle, client).await;
    };
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("test runtime")
                .block_on(body());
        })
        .expect("spawn test thread")
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
}

#[test]
fn without_the_endpoint_the_metrics_are_collected_and_stop_with_the_server() {
    boots("", false);
}

#[test]
fn with_the_endpoint_its_collection_is_the_only_one() {
    boots("127.0.0.1:0", true);
}
