//! Key login over the browser-profile WebSocket listener (binding mode 0x02).

use std::time::Duration;

use shamir_client::{Client, CredentialKey, KeyConnectOptions};

use crate::common::{boot, exercise, options, reconnect_options, Matrix, BROWSER_ORIGIN, USERNAME};

const SEED: [u8; 32] = [0x17; 32];

/// Enroll the key over TCP+TLS and return the login options that use it.
async fn enroll(matrix: &Matrix) -> KeyConnectOptions {
    let admin = Client::connect(options(matrix.tcp))
        .await
        .expect("password login");
    let credential = CredentialKey::from_seed(SEED);
    let challenge = admin
        .begin_auth_key_enrollment(None, &credential, "browser")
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
    let trusted_pin = admin.server_pub_key_pin();
    admin.close().await;

    {
        let mut new_options = KeyConnectOptions::new(
            matrix.ws_browser,
            "localhost".into(),
            USERNAME.into(),
            kid,
            credential,
            trusted_pin,
            String::new(),
        );
        new_options.origin = Some(BROWSER_ORIGIN.into());
        new_options.connect_timeout = Some(Duration::from_secs(10));
        new_options.handshake_timeout = Some(Duration::from_secs(60));
        new_options.request_timeout = Some(Duration::from_secs(30));
        new_options
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn key_login_over_browser_ws_serves_requests_and_reconnects() {
    let matrix = boot().await;
    let login = enroll(&matrix).await;

    let client = Client::connect_key_ws_browser(login.clone(), matrix.browser_trust())
        .await
        .expect("key login over browser ws");
    exercise(&client, "browser_key").await;

    let resumed = client
        .reconnect_ws_browser(reconnect_options(matrix.ws_browser), matrix.browser_trust())
        .await
        .expect("reconnect the key session");
    client.close().await;
    resumed.ping().await.expect("ping after reconnect");
    resumed.close().await;

    let mut foreign = login;
    foreign.origin = Some("https://evil.example".into());
    let refused = Client::connect_key_ws_browser(foreign, matrix.browser_trust()).await;
    assert!(refused.is_err(), "an origin outside the allowlist");

    matrix.shutdown().await;
}
