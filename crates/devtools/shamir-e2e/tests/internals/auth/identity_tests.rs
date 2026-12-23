//! Initial SCRAM identity rejection tests (RV-CLIENT-2D0142DD).

use tempfile::TempDir;
use zeroize::Zeroizing;

use shamir_client::{Client, ConnectOptions, ReconnectOptions, CURRENT_QUERY_LANG_VERSION};
use shamir_server::server::{BootstrapMode, ServerLauncher};

use super::support::config;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rv_client_2d0142dd_trusted_pin_rejects_substituted_identity() {
    let temp = TempDir::new().expect("tempdir");
    let password = b"correct horse battery staple".to_vec();
    let launcher = ServerLauncher {
        node_mode: Default::default(),
        config: config(&temp),
        bootstrap: BootstrapMode::Password {
            username: "admin".into(),
            password: Zeroizing::new(password.clone()),
        },
    };
    let handle = launcher.launch().await.expect("launcher boot");
    let addr = handle.first_tls_exporter_addr().expect("bound");
    let result = Client::connect(ConnectOptions {
        addr,
        server_name: "localhost".into(),
        username: "admin".into(),
        password: Zeroizing::new(password),
        accept_new_host: false,
        trusted_pin: Some([0xA5; 32]),
        connect_timeout: None,
        handshake_timeout: None,
        request_timeout: None,
    })
    .await;
    assert!(
        matches!(
            result,
            Err(shamir_client::ClientError::ServerIdentityChanged(ref change))
                if change.rotation.is_none() && change.presented_pin.is_some()
        ),
        "a substituted identity must fail with ServerIdentityChanged"
    );
    handle.shutdown().await;
}

async fn start() -> (
    TempDir,
    shamir_server::server::ServerHandle,
    std::net::SocketAddr,
) {
    let temp = TempDir::new().expect("tempdir");
    let password = b"correct horse battery staple".to_vec();
    let handle = ServerLauncher {
        node_mode: Default::default(),
        config: config(&temp),
        bootstrap: BootstrapMode::Password {
            username: "admin".into(),
            password: Zeroizing::new(password),
        },
    }
    .launch()
    .await
    .expect("server launch");
    let addr = handle.first_tls_exporter_addr().expect("bound listener");
    (temp, handle, addr)
}

fn connect_options(addr: std::net::SocketAddr, pin: Option<[u8; 32]>) -> ConnectOptions {
    ConnectOptions {
        addr,
        server_name: "localhost".into(),
        username: "admin".into(),
        password: Zeroizing::new(b"correct horse battery staple".to_vec()),
        accept_new_host: pin.is_none(),
        trusted_pin: pin,
        connect_timeout: None,
        handshake_timeout: None,
        request_timeout: None,
    }
}

/// A changed server identity during a reconnect is covered by the client's own
/// reconnect tests: a live session cannot be given another pin from outside.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn public_reconnect_keeps_the_session_and_the_pin() {
    let (_temp, handle, addr) = start().await;
    let initial = Client::connect(connect_options(addr, None))
        .await
        .expect("initial connect");
    let resumed = initial
        .reconnect(ReconnectOptions {
            addr,
            server_name: "localhost".into(),
            connect_timeout: None,
            handshake_timeout: None,
            request_timeout: None,
        })
        .await
        .expect("reconnect");
    assert_eq!(resumed.session_id(), initial.session_id());
    assert_eq!(resumed.server_pub_key_pin(), initial.server_pub_key_pin());
    assert_eq!(
        u32::from(resumed.server_query_version()),
        CURRENT_QUERY_LANG_VERSION
    );
    resumed.ping().await.expect("ping reconnected client");
    resumed.close().await;
    initial.close().await;
    handle.shutdown().await;
}
