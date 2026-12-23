//! A password change through the SDK against a live server, over TLS TCP and
//! local IPC: both key choices end every session and replace the password;
//! `keep_active` leaves an enrolled key usable, `revoke_all` kills it.

use std::net::SocketAddr;
use std::time::Duration;

use tempfile::TempDir;
use zeroize::Zeroizing;

use shamir_client::{
    ActiveKeysChoice, Client, ClientError, CloseCause, ConnectLocalOptions, ConnectOptions,
    CredentialKey, KeyConnectOptions, ReconnectOptions,
};
use shamir_server::config::{ListenerConfig, ListenerKind, ProfileKind};
use shamir_server::server::{BootstrapMode, ServerHandle, ServerLauncher};

use crate::common;

const PASSWORD: &str = "correct horse battery staple";
const NEW_PASSWORD: &str = "donkey stapler paperclip";
const TIMEOUT: Duration = Duration::from_secs(10);

/// The transport the password is changed over.
#[derive(Clone, Copy)]
enum Over {
    /// From a reconnected TLS client: the account and the new connection's
    /// channel binding must both carry over.
    ReconnectedTls,
    Ipc,
}

fn secret(password: &str) -> Zeroizing<Vec<u8>> {
    Zeroizing::new(password.as_bytes().to_vec())
}

async fn spawn(temp: &TempDir) -> ServerHandle {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let mut config = common::make_test_config(temp, "127.0.0.1:0");
    config.listeners.push(ListenerConfig {
        kind: ListenerKind::Unix,
        addr: common::ipc_test_addr(temp),
        profile: Some(ProfileKind::Plain),
        path: None,
        kdf_override: None,
        browser_origin_allowlist: vec![],
        authority: None,
    });
    ServerLauncher {
        config,
        bootstrap: BootstrapMode::Password {
            username: "admin".into(),
            password: secret(PASSWORD),
        },
        node_mode: Default::default(),
    }
    .launch()
    .await
    .expect("launcher boot")
}

fn password_options(addr: SocketAddr, password: &str) -> ConnectOptions {
    ConnectOptions {
        addr,
        server_name: "localhost".to_string(),
        username: "admin".to_string(),
        password: secret(password),
        accept_new_host: true,
        trusted_pin: None,
        connect_timeout: None,
        handshake_timeout: None,
        request_timeout: Some(TIMEOUT),
    }
}

fn local_options(path: &str, password: &str) -> ConnectLocalOptions {
    ConnectLocalOptions {
        addr: path.to_string(),
        username: "admin".to_string(),
        password: secret(password),
        accept_new_host: true,
        trusted_pin: None,
        connect_timeout: None,
        handshake_timeout: None,
        request_timeout: Some(TIMEOUT),
    }
}

fn key_options(
    addr: SocketAddr,
    trusted_pin: [u8; 32],
    kid: &str,
    credential: &CredentialKey,
) -> KeyConnectOptions {
    KeyConnectOptions {
        addr,
        server_name: "localhost".to_string(),
        username: "admin".to_string(),
        kid: kid.to_string(),
        credential: credential.clone(),
        trusted_pin,
        // The loopback default: the listener's bound address.
        canonical_authority: String::new(),
        origin: None,
        connect_timeout: None,
        handshake_timeout: None,
        request_timeout: Some(TIMEOUT),
    }
}

async fn login(
    over: Over,
    addr: SocketAddr,
    path: &str,
    password: &str,
) -> Result<Client, ClientError> {
    match over {
        Over::ReconnectedTls => Client::connect(password_options(addr, password)).await,
        Over::Ipc => Client::connect_local(local_options(path, password)).await,
    }
}

async fn change_password_with_an_enrolled_key(over: Over, active_keys: ActiveKeysChoice) {
    let temp = TempDir::new().expect("tempdir");
    let handle = spawn(&temp).await;
    let addr = handle.first_tls_exporter_addr().expect("bound");
    let path = handle.first_ipc_path().expect("IPC bound").to_owned();

    let owner = Client::connect(password_options(addr, PASSWORD))
        .await
        .expect("password login");
    let credential = CredentialKey::from_seed([7; 32]);
    let challenge = owner
        .begin_auth_key_enrollment(None, &credential, "laptop")
        .await
        .expect("begin enrollment");
    let transcript = owner
        .auth_key_enrollment_transcript(None, &credential.public_key(), &challenge)
        .expect("transcript");
    let signature = credential.sign(&transcript).await.expect("sign").to_vec();
    let kid = owner
        .add_auth_key(None, &challenge.challenge_id, &credential, signature)
        .await
        .expect("enroll")
        .kid;
    let pin = owner.server_pub_key_pin();
    let by_key = Client::connect_key(key_options(addr, pin, &kid, &credential))
        .await
        .expect("key login");
    by_key.ping().await.expect("ping before the change");

    let first = login(over, addr, &path, PASSWORD)
        .await
        .expect("login that changes the password");
    let (changer, _retired) = match over {
        Over::ReconnectedTls => {
            let resumed = first
                .reconnect(ReconnectOptions {
                    addr,
                    server_name: "localhost".to_string(),
                    connect_timeout: None,
                    handshake_timeout: None,
                    request_timeout: Some(TIMEOUT),
                })
                .await
                .expect("reconnect");
            (resumed, Some(first))
        }
        Over::Ipc => (first, None),
    };

    let wrong = changer
        .change_password(
            secret("not the current password"),
            secret(NEW_PASSWORD),
            active_keys,
        )
        .await;
    assert!(
        matches!(&wrong, Err(ClientError::Db { code, .. }) if code == "access_denied"),
        "a wrong old password is refused, got {wrong:?}"
    );
    changer.ping().await.expect("the session is still usable");

    changer
        .change_password(secret(PASSWORD), secret(NEW_PASSWORD), active_keys)
        .await
        .expect("change password");

    let after_change = changer.ping().await;
    assert!(
        matches!(
            after_change,
            Err(ClientError::ConnectionClosed(
                CloseCause::PasswordChanged,
                _
            ))
        ),
        "the client reports the ended session, got {after_change:?}"
    );
    assert!(owner.ping().await.is_err(), "the password session ended");
    assert!(by_key.ping().await.is_err(), "the key session ended");
    assert!(
        login(over, addr, &path, PASSWORD).await.is_err(),
        "the old password is dead"
    );
    let after = login(over, addr, &path, NEW_PASSWORD)
        .await
        .expect("the new password works");
    after.ping().await.expect("its session sends a request");
    let keys = after.list_auth_keys(None).await.expect("list keys");
    let key = keys.iter().find(|key| key.kid == kid).expect("listed");
    let again = Client::connect_key(key_options(addr, pin, &kid, &credential)).await;
    match active_keys {
        ActiveKeysChoice::KeepActive => {
            assert_eq!(key.revoked_at_ns, None);
            let again = again.expect("the kept key still logs in");
            again.ping().await.expect("its session sends a request");
        }
        ActiveKeysChoice::RevokeAll => {
            assert!(key.revoked_at_ns.is_some(), "listed as revoked");
            assert!(again.is_err(), "the revoked key is refused");
        }
    }

    handle.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn change_password_keeping_the_keys_leaves_the_key_usable() {
    change_password_with_an_enrolled_key(Over::ReconnectedTls, ActiveKeysChoice::KeepActive).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn change_password_revoking_the_keys_kills_the_key() {
    change_password_with_an_enrolled_key(Over::ReconnectedTls, ActiveKeysChoice::RevokeAll).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn change_password_over_ipc_keeping_the_keys_leaves_the_key_usable() {
    change_password_with_an_enrolled_key(Over::Ipc, ActiveKeysChoice::KeepActive).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn change_password_over_ipc_revoking_the_keys_kills_the_key() {
    change_password_with_an_enrolled_key(Over::Ipc, ActiveKeysChoice::RevokeAll).await;
}
