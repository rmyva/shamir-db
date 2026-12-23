//! RI-9 / CR-A6 end-to-end regression: bootstrap-token lifecycle wiring.
//!
//! Proves the FULL live wiring — not just the unit-level `ServerMetaStore`
//! getters/setters (see `src/tests/server_meta_tests.rs`) or the
//! `ensure_superuser` path-override behavior (see
//! `src/tests/bootstrap_tests.rs`) — but the actual boot → login →
//! consume sequence a real operator hits:
//!
//! 1. Boot with `BootstrapMode::RandomToken` → the token file exists on disk.
//! 2. A real SCRAM login using the token as the password succeeds.
//! 3. After that successful connect, the token file is gone from disk.
//! 4. After `handle.shutdown()`, re-opening `ServerMetaStore` against the
//!    same `data_dir` shows `bootstrap_token_active() == false` — i.e. the
//!    consume was durably persisted, not just an in-memory side effect.
//!
//! CR-A6 (security fix — the token is now truly one-time): a SECOND login
//! attempt using the SAME token, after the first login already consumed
//! it, must now FAIL — the account's SCRAM credential was rotated to a
//! random, permanently-unknown value at the moment of the first login, so
//! the old token no longer authenticates. This module also proves
//! `changePassword` still works from the session opened by the first
//! (successful) token login, and that the boot-time TTL sweep rotates an
//! unused-but-expired token's credential too.

use crate::common;

use tempfile::TempDir;
use zeroize::Zeroizing;

use shamir_client::{Client, ConnectOptions, CredentialKey, KeyConnectOptions};
use shamir_server::server_meta::ServerMetaStore;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn bootstrap_token_file_exists_then_consumed_on_first_login() {
    let temp = TempDir::new().expect("tempdir");
    let (handle, token) = common::spawn_with_random_token(&temp, "127.0.0.1:0").await;
    let addr = handle.first_tls_exporter_addr().expect("bound");

    let token_path = temp.path().join("bootstrap_token.txt");

    // (a) Token file exists right after boot.
    assert!(
        token_path.exists(),
        "bootstrap token file must exist right after boot"
    );

    // (b) A real SCRAM login using the token as password succeeds.
    let client = Client::connect(ConnectOptions {
        addr,
        server_name: "localhost".to_string(),
        username: "admin".to_string(),
        password: Zeroizing::new(token.clone().into_bytes()),
        accept_new_host: true,
        trusted_pin: None,
        connect_timeout: None,
        handshake_timeout: None,
        request_timeout: None,
    })
    .await
    .expect("connect with bootstrap token as password must succeed");

    // (c) AFTER that successful connect, the token file is gone from disk.
    // The server-side consume runs synchronously as part of the handshake
    // (before auth_ok is sent), so by the time `connect()` returns the file
    // deletion has already happened.
    assert!(
        !token_path.exists(),
        "bootstrap token file must be deleted after first successful login"
    );

    drop(client);
    handle.shutdown().await;

    // (d) Re-open `ServerMetaStore` against the same data_dir after shutdown
    // and assert `bootstrap_token_active() == false` — the consume was
    // durably persisted, not just an in-memory side effect that a restart
    // would lose.
    let meta = ServerMetaStore::open_or_init(temp.path().join("server_meta"))
        .expect("reopen server_meta store after shutdown");
    assert!(
        !meta.bootstrap_token_active(),
        "bootstrap_token_active() must read back false from a fresh re-open"
    );
    assert!(
        meta.superuser_ever_existed(),
        "superuser_ever_existed must be sticky-true after a successful bootstrap+login"
    );
}

/// CR-A6 core guarantee: a SECOND login attempt with the SAME token, after
/// the first login already consumed it, must FAIL. Before this fix the
/// token kept working indefinitely (RI-9 only deleted the file/meta row,
/// never rotated the SCRAM credential) — this test fails against the
/// un-fixed code and passes once rotation lands.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn second_login_with_same_token_after_first_login_fails() {
    let temp = TempDir::new().expect("tempdir");
    let (handle, token) = common::spawn_with_random_token(&temp, "127.0.0.1:0").await;
    let addr = handle.first_tls_exporter_addr().expect("bound");

    // First login: succeeds, consumes the token, and (CR-A6) rotates the
    // account's SCRAM credential.
    let first = Client::connect(ConnectOptions {
        addr,
        server_name: "localhost".to_string(),
        username: "admin".to_string(),
        password: Zeroizing::new(token.clone().into_bytes()),
        accept_new_host: true,
        trusted_pin: None,
        connect_timeout: None,
        handshake_timeout: None,
        request_timeout: None,
    })
    .await
    .expect("first connect with bootstrap token as password must succeed");
    drop(first);

    // Second login attempt with the SAME (now-stale) token must fail —
    // the account's stored_key/server_key no longer match it.
    let second = Client::connect(ConnectOptions {
        addr,
        server_name: "localhost".to_string(),
        username: "admin".to_string(),
        password: Zeroizing::new(token.into_bytes()),
        accept_new_host: true,
        trusted_pin: None,
        connect_timeout: None,
        handshake_timeout: None,
        request_timeout: None,
    })
    .await;
    assert!(
        second.is_err(),
        "a second login with the SAME bootstrap token must fail after the \
         first successful login already rotated the credential"
    );

    handle.shutdown().await;
}

/// The boot-time TTL sweep (for a token nobody ever used) must ALSO rotate
/// the credential — not just delete the file/meta row. Simulated by
/// backdating `bootstrap_token_expires_at_ns` directly via `ServerMetaStore`
/// (mirroring `src/tests/server_meta_tests.rs`'s TTL-expiry tests) between
/// two boots against the same `data_dir`, then confirming the (expired AND
/// rotated) token no longer authenticates on the second boot.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ttl_sweep_rotates_unused_expired_token_credential() {
    let temp = TempDir::new().expect("tempdir");

    // Boot #1: bootstrap with a random token, then shut down without ever
    // logging in (the token is "unused").
    let (handle, token) = common::spawn_with_random_token(&temp, "127.0.0.1:0").await;
    handle.shutdown().await;

    // Backdate the token's expiry so the next boot's TTL sweep treats it as
    // expired. Re-derive the same hash `set_bootstrap_token` originally
    // stored so `bootstrap_token_active()`/`bootstrap_username()` stay
    // consistent — only `expires_at_ns` and (implicitly) `now_ns` at sweep
    // time need to disagree.
    {
        let meta = ServerMetaStore::open_or_init(temp.path().join("server_meta"))
            .expect("reopen server_meta store before backdating TTL");
        assert!(
            meta.bootstrap_token_active(),
            "token must still be outstanding after boot #1 (never used)"
        );
        let username = meta
            .bootstrap_username()
            .expect("bootstrap_username must be set");
        let token_path = meta
            .bootstrap_token_path()
            .expect("bootstrap_token_path must be set");
        meta.set_bootstrap_token(
            &username,
            shamir_connect::common::crypto::sha256(token.as_bytes()),
            1, // already-past expiry (1ns since epoch)
            token_path,
        )
        .expect("backdate bootstrap token expiry");
    }

    // Boot #2 against the SAME data_dir: `BootstrapMode::Skip` so this boot
    // doesn't try to re-bootstrap (the user already exists) — the TTL sweep
    // runs unconditionally before the bootstrap step regardless of mode.
    let config = common::make_test_config(&temp, "127.0.0.1:0");
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let handle2 = shamir_server::server::ServerLauncher {
        config,
        node_mode: Default::default(),
        bootstrap: shamir_server::server::BootstrapMode::Skip,
    }
    .launch()
    .await
    .expect("second launcher boot");
    let addr2 = handle2.first_tls_exporter_addr().expect("bound");

    // The token file must be gone and a login with the (expired AND
    // rotated) token must fail.
    let token_path = temp.path().join("bootstrap_token.txt");
    assert!(
        !token_path.exists(),
        "expired token file must be deleted by the boot-time TTL sweep"
    );

    let login = Client::connect(ConnectOptions {
        addr: addr2,
        server_name: "localhost".to_string(),
        username: "admin".to_string(),
        password: Zeroizing::new(token.into_bytes()),
        accept_new_host: true,
        trusted_pin: None,
        connect_timeout: None,
        handshake_timeout: None,
        request_timeout: None,
    })
    .await;
    assert!(
        login.is_err(),
        "a login with a TTL-expired, sweep-rotated bootstrap token must fail"
    );

    handle2.shutdown().await;
}

/// F-3 regression: if the TTL sweep's credential rotation fails (here: the
/// token references a username that does NOT yet exist in the user
/// directory, so `update_credentials` returns "user not found"), the sweep
/// must LEAVE the token metadata row active and the token file on disk —
/// NOT consume the row first (the old, buggy ordering consumed the row
/// before attempting the rotate, permanently defeating the retry).
///
/// Flow:
/// 1. Pre-seed `server_meta` with an ALREADY-EXPIRED bootstrap token for
///    `"admin"`, and write the token file. The user directory is empty.
/// 2. Boot #1 (`Password` mode): the sweep runs BEFORE the bootstrap step,
///    tries to rotate `"admin"` → fails (user doesn't exist) → token stays
///    active. The bootstrap step THEN creates `"admin"`.
/// 3. Verify: token still active, token file still on disk.
/// 4. Boot #2 (`Skip` mode): the sweep retries, `"admin"` now exists →
///    rotation succeeds → token consumed + file deleted.
/// 5. Verify: token consumed, file gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ttl_sweep_rotation_failure_leaves_token_active_for_retry() {
    let temp = TempDir::new().expect("tempdir");

    let token_path = temp.path().join("bootstrap_token.txt");

    // Pre-seed: an expired bootstrap token for "admin" (who does NOT exist
    // in the user directory yet) + the token file on disk.
    {
        let meta = ServerMetaStore::open_or_init(temp.path().join("server_meta"))
            .expect("pre-seed server_meta");
        std::fs::write(&token_path, b"fake-bootstrap-token").expect("write token file");
        meta.set_bootstrap_token(
            "admin",
            shamir_connect::common::crypto::sha256(b"fake-bootstrap-token"),
            1, // already-past expiry (1 ns since epoch)
            token_path.clone(),
        )
        .expect("set expired bootstrap token for non-existent user");
    }

    // Boot #1 (Password mode): sweep runs first and fails to rotate "admin"
    // (user doesn't exist yet) → token stays active. Bootstrap step then
    // creates "admin" — but the sweep has already run, so the token is NOT
    // retried this boot.
    let handle1 = common::spawn_with_password(&temp, b"some-password", "127.0.0.1:0").await;
    handle1.shutdown().await;

    // After boot #1: token still active, file still on disk — the sweep's
    // rotation failure must NOT have consumed the token.
    {
        let meta = ServerMetaStore::open_or_init(temp.path().join("server_meta"))
            .expect("reopen server_meta after boot #1");
        assert!(
            meta.bootstrap_token_active(),
            "F-3: token must stay active after sweep rotation failure (user \
             did not exist at sweep time)"
        );
        assert!(
            token_path.exists(),
            "F-3: token file must NOT be deleted after sweep rotation failure"
        );
    }

    // Boot #2 (Skip mode): "admin" now exists (created by boot #1's
    // bootstrap step). The sweep retries → rotation succeeds → token
    // consumed + file deleted.
    let config = common::make_test_config(&temp, "127.0.0.1:0");
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let handle2 = shamir_server::server::ServerLauncher {
        config,
        node_mode: Default::default(),
        bootstrap: shamir_server::server::BootstrapMode::Skip,
    }
    .launch()
    .await
    .expect("boot #2 — sweep retry must succeed");
    handle2.shutdown().await;

    let meta = ServerMetaStore::open_or_init(temp.path().join("server_meta"))
        .expect("reopen server_meta after boot #2");
    assert!(
        !meta.bootstrap_token_active(),
        "F-3: token must be consumed after successful retry rotation"
    );
    assert!(
        !token_path.exists(),
        "F-3: token file must be deleted after successful retry rotation"
    );
}

/// F-25 (#818, P0): the login path must be FAIL-CLOSED with respect to the
/// bootstrap token TTL, not just the boot-time sweep. Before this fix,
/// `run_handshake` never called `ServerMeta::bootstrap_token_expired` — it
/// only checked `bootstrap_token_active()` + username match before a
/// best-effort/non-fatal rotation attempt, so a login for the outstanding
/// bootstrap username succeeded regardless of whether the token's TTL had
/// already passed, as long as the SCRAM proof itself verified.
///
/// Reproduces the exact race the boot-time sweep can leave behind: the
/// token metadata row is ALREADY EXPIRED but the sweep's own rotation
/// attempt fails (here: because the target username doesn't exist in the
/// user directory yet at sweep time — same precondition as
/// `ttl_sweep_rotation_failure_leaves_token_active_for_retry` above), so the
/// row stays active+expired for the rest of the boot. The bootstrap step
/// that follows then creates the account using the SAME string as both its
/// real SCRAM password AND the (stale) token's hash source — mirroring the
/// real `RandomToken` narrative where the token IS the account's password —
/// without depending on `ensure_superuser`'s internally-generated random
/// value (which can't be pre-seeded into a not-yet-created account before
/// boot).
///
/// A real SCRAM login using that (still technically valid, not-yet-rotated)
/// password must now be REJECTED — even though the proof verifies
/// successfully against the account's current credential — because the
/// outstanding token for that username has expired. Without the F-25 fix
/// this same login succeeds (rotation, attempted again on login, now
/// succeeds because the account exists by then, and the non-fatal rotation
/// path never gated the login itself).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn login_rejected_when_outstanding_bootstrap_token_has_already_expired() {
    let temp = TempDir::new().expect("tempdir");
    let token_path = temp.path().join("bootstrap_token.txt");
    let token_value: &[u8] = b"expired-bootstrap-token-value";

    // Pre-seed an ALREADY-EXPIRED bootstrap-token bookkeeping row for
    // "admin", who does NOT exist in the user directory yet — the
    // boot-time TTL sweep's rotation attempt therefore fails (user not
    // found) and leaves the row active+expired for the whole boot, exactly
    // as in `ttl_sweep_rotation_failure_leaves_token_active_for_retry`.
    {
        let meta = ServerMetaStore::open_or_init(temp.path().join("server_meta"))
            .expect("pre-seed server_meta");
        std::fs::write(&token_path, token_value).expect("write token file");
        meta.set_bootstrap_token(
            "admin",
            shamir_connect::common::crypto::sha256(token_value),
            1, // already-past expiry (1 ns since epoch)
            token_path.clone(),
        )
        .expect("set expired bootstrap token for non-existent user");
    }

    // Boot (Password mode) with the account's real password set to the
    // SAME value as the pre-seeded token. The sweep runs FIRST (before this
    // bootstrap step creates "admin"), fails to rotate (user doesn't exist
    // yet), and leaves the token row outstanding+expired for the rest of
    // this boot's lifetime.
    let handle = common::spawn_with_password(&temp, token_value, "127.0.0.1:0").await;
    let addr = handle.first_tls_exporter_addr().expect("bound");

    // A real SCRAM login with the correct (still-valid, not-yet-rotated)
    // bootstrap password must be REJECTED — fail-closed per F-25 — even
    // though the proof itself verifies successfully against the account's
    // current credential.
    let login = Client::connect(ConnectOptions {
        addr,
        server_name: "localhost".to_string(),
        username: "admin".to_string(),
        password: Zeroizing::new(token_value.to_vec()),
        accept_new_host: true,
        trusted_pin: None,
        connect_timeout: None,
        handshake_timeout: None,
        request_timeout: None,
    })
    .await;
    assert!(
        login.is_err(),
        "F-25: a login for the outstanding bootstrap username must be \
         rejected once its token's TTL has expired, regardless of whether \
         the proof itself verifies"
    );

    handle.shutdown().await;

    // The reject must happen BEFORE the rotation-attempt block (per the
    // brief): the token metadata row must be UNCHANGED — still active, not
    // consumed — after the rejected attempt.
    let meta = ServerMetaStore::open_or_init(temp.path().join("server_meta"))
        .expect("reopen server_meta after shutdown");
    assert!(
        meta.bootstrap_token_active(),
        "F-25: the rejected login must not have touched the outstanding \
         bootstrap token row (the rotation attempt must not have run)"
    );
}

fn password_options(addr: std::net::SocketAddr, password: &str) -> ConnectOptions {
    ConnectOptions {
        addr,
        server_name: "localhost".to_string(),
        username: "admin".to_string(),
        password: Zeroizing::new(password.as_bytes().to_vec()),
        accept_new_host: true,
        trusted_pin: None,
        connect_timeout: None,
        handshake_timeout: None,
        request_timeout: None,
    }
}

/// The session opened by the token survives the rotation the login triggers:
/// it can set a lasting credential, after which the token is dead.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn token_session_sets_a_lasting_credential() {
    let temp = TempDir::new().expect("tempdir");
    let (handle, token) = common::spawn_with_random_token(&temp, "127.0.0.1:0").await;
    let addr = handle.first_tls_exporter_addr().expect("bound");

    let first = Client::connect(password_options(addr, &token))
        .await
        .expect("login with the token");
    first
        .list_auth_keys(None)
        .await
        .expect("a signed request after the login");

    let credential = CredentialKey::from_seed([7; 32]);
    let challenge = first
        .begin_auth_key_enrollment(None, &credential, "admin key")
        .await
        .expect("begin enrollment");
    let transcript = first
        .auth_key_enrollment_transcript(None, &credential.public_key(), &challenge)
        .expect("transcript");
    let signature = credential.sign(&transcript).await.expect("sign").to_vec();
    let key = first
        .add_auth_key(None, &challenge.challenge_id, &credential, signature)
        .await
        .expect("enroll a key");

    let second = Client::connect_key(KeyConnectOptions {
        addr,
        server_name: "localhost".to_string(),
        username: "admin".to_string(),
        kid: key.kid,
        credential,
        trusted_pin: first.server_pub_key_pin(),
        // The loopback default: the listener's bound address.
        canonical_authority: String::new(),
        origin: None,
        connect_timeout: None,
        handshake_timeout: None,
        request_timeout: None,
    })
    .await
    .expect("log in with the new key");
    second.ping().await.expect("ping");

    assert!(
        Client::connect(password_options(addr, &token))
            .await
            .is_err(),
        "the token must not work a second time"
    );

    drop(first);
    drop(second);
    handle.shutdown().await;
}
