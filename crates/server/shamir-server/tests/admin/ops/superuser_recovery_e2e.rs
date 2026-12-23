//! `recover-superuser` against a real server: refused while it runs; after it,
//! the new token logs in and sets a password, the old password and key do not,
//! and another account still logs in.

use std::net::SocketAddr;

use tempfile::TempDir;
use zeroize::Zeroizing;

use shamir_client::{Client, ConnectOptions, CredentialKey, KeyConnectOptions};
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::server::admin::UserDirectory;
use shamir_query_types::wire::ActiveKeysChoice;
use shamir_server::audit_appender::FjallAuditAppender;
use shamir_server::superuser_recovery::{self, RecoveryError, SuperuserRecoveryArgs};
use shamir_server::user_directory::{derive_scram_record, FjallUserDirectory};

use crate::common;

const OLD_PASSWORD: &str = "the password that gets lost";
const NEW_PASSWORD: &str = "chosen after the recovery";
const OTHER_PASSWORD: &str = "password of another account";

async fn connect(addr: SocketAddr, username: &str, password: &str) -> Option<Client> {
    Client::connect(ConnectOptions {
        addr,
        server_name: "localhost".to_string(),
        username: username.to_string(),
        password: Zeroizing::new(password.as_bytes().to_vec()),
        accept_new_host: true,
        trusted_pin: None,
        connect_timeout: None,
        handshake_timeout: None,
        request_timeout: None,
    })
    .await
    .ok()
}

fn key_options(addr: SocketAddr, kid: &str, pin: [u8; 32]) -> KeyConnectOptions {
    KeyConnectOptions {
        addr,
        server_name: "localhost".to_string(),
        username: "admin".to_string(),
        kid: kid.to_string(),
        credential: CredentialKey::from_seed([7; 32]),
        trusted_pin: pin,
        // The loopback default: the listener's bound address.
        canonical_authority: String::new(),
        origin: None,
        connect_timeout: None,
        handshake_timeout: None,
        request_timeout: None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn recovery_gives_the_superuser_a_new_way_in() {
    let temp = TempDir::new().expect("tempdir");
    let kdf = common::make_test_config(&temp, "127.0.0.1:0").kdf_defaults;
    let args = SuperuserRecoveryArgs {
        user: "admin".to_string(),
        actor: "test-operator".to_string(),
    };

    let handle = common::spawn_with_password(&temp, OLD_PASSWORD.as_bytes(), "127.0.0.1:0").await;
    let addr = handle.first_tls_exporter_addr().expect("bound");
    let admin = connect(addr, "admin", OLD_PASSWORD).await.expect("login");
    let credential = CredentialKey::from_seed([7; 32]);
    let challenge = admin
        .begin_auth_key_enrollment(None, &credential, "admin key")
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
    Client::connect_key(key_options(addr, &kid, pin))
        .await
        .expect("the key works before the recovery");

    let refused = superuser_recovery::run(temp.path(), &args, &kdf, || true);
    assert!(
        matches!(refused, Err(RecoveryError::Locked(_))),
        "a running server must refuse the command: {refused:?}"
    );
    drop(admin);
    handle.shutdown().await;

    {
        let directory = FjallUserDirectory::open(temp.path().join("users")).expect("users");
        let params = KdfParams {
            memory_kb: kdf.memory_kb,
            time: kdf.time,
            parallelism: kdf.parallelism,
            argon2_version: kdf.argon2_version,
        };
        let record = derive_scram_record(OTHER_PASSWORD.to_string(), params)
            .await
            .expect("derive");
        directory
            .insert("bob".to_string(), record)
            .expect("insert bob");
    }

    let report = superuser_recovery::run(temp.path(), &args, &kdf, || true).expect("recovery");
    assert_eq!(report.revoked_keys, 1);

    let handle = common::spawn_with_password(&temp, OLD_PASSWORD.as_bytes(), "127.0.0.1:0").await;
    let addr = handle.first_tls_exporter_addr().expect("bound");
    assert!(connect(addr, "admin", OLD_PASSWORD).await.is_none());
    assert!(Client::connect_key(key_options(addr, &kid, pin))
        .await
        .is_err());
    assert!(connect(addr, "bob", OTHER_PASSWORD).await.is_some());

    let token = report.token.as_str();
    let by_token = connect(addr, "admin", token).await.expect("token login");
    by_token
        .change_password(
            Zeroizing::new(token.as_bytes().to_vec()),
            Zeroizing::new(NEW_PASSWORD.as_bytes().to_vec()),
            ActiveKeysChoice::KeepActive,
        )
        .await
        .expect("the token session sets a password");
    assert!(connect(addr, "admin", NEW_PASSWORD).await.is_some());
    assert!(connect(addr, "admin", token).await.is_none());

    handle.shutdown().await;

    // Written between two server runs, and the second one still booted on it.
    let entries = FjallAuditAppender::read_log_for_verify(temp.path()).expect("server audit log");
    assert!(entries
        .iter()
        .any(|entry| entry.event == "recover_superuser" && entry.user == "admin"));
}
