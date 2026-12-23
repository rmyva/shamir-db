//! Key login against a launched server over native WebSocket, plain TCP and
//! local IPC: one key, enrolled over TLS-TCP, and a request on each session.

use crate::common;

use std::net::SocketAddr;

use shamir_client::{Client, ConnectOptions, CredentialKey, KeyConnectOptions, KeyLocalOptions};
use shamir_server::config::{ListenerConfig, ListenerKind, ProfileKind};
use shamir_server::server::{BootstrapMode, ServerLauncher};
use tempfile::TempDir;
use zeroize::Zeroizing;

const PASSWORD: &str = "correct horse battery staple";
const SEED: [u8; 32] = [9; 32];

fn listener(
    kind: ListenerKind,
    addr: String,
    profile: ProfileKind,
    path: Option<&str>,
) -> ListenerConfig {
    ListenerConfig {
        kind,
        addr,
        profile: Some(profile),
        path: path.map(str::to_owned),
        kdf_override: None,
        browser_origin_allowlist: vec![],
        authority: None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn key_login_over_ws_plain_tcp_and_ipc_serves_requests() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let temp = TempDir::new().expect("tempdir");
    let ipc = common::ipc_test_addr(&temp);
    let mut config = common::make_test_config(&temp, "127.0.0.1:0");
    config.listeners.extend([
        listener(
            ListenerKind::Ws,
            "127.0.0.1:0".into(),
            ProfileKind::TlsExporter,
            Some("/shamir/v1"),
        ),
        listener(
            ListenerKind::Tcp,
            "127.0.0.1:0".into(),
            ProfileKind::Plain,
            None,
        ),
        listener(ListenerKind::Unix, ipc.clone(), ProfileKind::Plain, None),
    ]);
    let handle = ServerLauncher {
        config,
        bootstrap: BootstrapMode::Password {
            username: "admin".into(),
            password: Zeroizing::new(PASSWORD.as_bytes().to_vec()),
        },
        node_mode: Default::default(),
    }
    .launch()
    .await
    .expect("launcher boot");
    let (tls, ws, plain) = match handle.bound_addrs.as_slice() {
        [Some(tls), Some(ws), Some(plain), None] => (*tls, *ws, *plain),
        other => panic!("unexpected listeners: {other:?}"),
    };

    let admin = Client::connect(ConnectOptions {
        addr: tls,
        server_name: "localhost".to_string(),
        username: "admin".to_string(),
        password: Zeroizing::new(PASSWORD.as_bytes().to_vec()),
        accept_new_host: true,
        trusted_pin: None,
        connect_timeout: None,
        handshake_timeout: None,
        request_timeout: None,
    })
    .await
    .expect("admin connect");
    let credential = CredentialKey::from_seed(SEED);
    let challenge = admin
        .begin_auth_key_enrollment(None, &credential, "transports")
        .await
        .expect("begin enrollment");
    let transcript = admin
        .auth_key_enrollment_transcript(None, &credential.public_key(), &challenge)
        .expect("transcript");
    let signature = credential.sign(&transcript).await.expect("sign").to_vec();
    let kid = admin
        .add_auth_key(None, &challenge.challenge_id, &credential, signature)
        .await
        .expect("enroll a key")
        .kid;
    let pin = admin.server_pub_key_pin();
    admin.close().await;

    let options = |addr: SocketAddr, canonical_authority: String| KeyConnectOptions {
        addr,
        server_name: "localhost".to_string(),
        username: "admin".to_string(),
        kid: kid.clone(),
        credential: CredentialKey::from_seed(SEED),
        trusted_pin: pin,
        canonical_authority,
        origin: None,
        connect_timeout: None,
        handshake_timeout: None,
        request_timeout: None,
    };

    let over_ws = Client::connect_key_ws(options(ws, String::new()))
        .await
        .expect("key login over WebSocket");
    over_ws.ping().await.expect("ping over WebSocket");
    over_ws.close().await;

    // Signed for `localhost` against a listener on 127.0.0.1.
    let localhost = format!("localhost:{}", plain.port());
    let over_plain = Client::connect_key_plain(options(plain, localhost))
        .await
        .expect("key login over plain TCP");
    over_plain.ping().await.expect("ping over plain TCP");
    over_plain.close().await;

    let over_ipc = Client::connect_key_local(KeyLocalOptions {
        addr: ipc,
        username: "admin".to_string(),
        kid: kid.clone(),
        credential: CredentialKey::from_seed(SEED),
        trusted_pin: pin,
        canonical_authority: String::new(),
        origin: None,
        connect_timeout: None,
        handshake_timeout: None,
        request_timeout: None,
    })
    .await
    .expect("key login over IPC");
    over_ipc.ping().await.expect("ping over IPC");
    over_ipc.close().await;

    handle.shutdown().await;
}
