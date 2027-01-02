//! Whose request it is, and that a revocation counts from the next request on.

use crate::engine::server::jack::observe::subnet_name;

use std::net::{IpAddr, Ipv4Addr};
use std::sync::{Arc, OnceLock};

use metrics_exporter_prometheus::{PrometheusBuilder, PrometheusRecorder};
use serde_json::Value;
use shamir_connect::common::crypto::Ed25519Keypair;
use shamir_connect::common::time::{ns, UnixNanos};
use shamir_server_security::jack_key_id;
use shamir_transport_jack::mcp_jack::client::ClientError;
use shamir_transport_jack::{JackDispatchError, JackKeyStore as _};

use super::super::support::{audited, seed_of, Direct, JackServer, PEER};
use crate::engine::server::jack::identity::DirectoryKeys;
use crate::engine::server::jack::observe::show_zero_counters;

const PING: &str = r#"{"op": "ping"}"#;

/// The transport refused the key itself, so nothing ran.
fn assert_unknown(answer: Result<Value, ClientError>) {
    match answer {
        Err(ClientError::Unauthenticated(_)) => {}
        other => panic!("the key was not refused: {other:?}"),
    }
}

fn families_of(server: &JackServer, user_id: &[u8; 16]) -> usize {
    server.services.families.user_family_count(user_id)
}

#[tokio::test]
async fn a_key_of_nobody_is_unknown() {
    let server = JackServer::start().await;
    let nobody = server.client([1; 32]).await;
    assert_unknown(nobody.try_ask(PING).await);
    assert_eq!(server.services.families.family_count(), 0);
    assert!(audited(&server.audit, "auth_failed").is_empty());
    server.stop().await;
}

/// The key does not say which of the two accounts asks, so it is neither.
#[tokio::test]
async fn a_key_of_two_accounts_serves_none_of_them() {
    let server = JackServer::start().await;
    let shared = seed_of("shared");
    let alice = server.user("alice", false);
    let bob = server.user("bob", false);
    server.enroll("alice", shared);
    let bobs = server.enroll("bob", shared);
    let caller = server.client(shared).await;

    assert_unknown(caller.try_ask(PING).await);
    assert_eq!(server.services.families.family_count(), 0);

    revoke(&server, "bob", &bobs);
    assert_eq!(caller.ask(PING).await["kind"], "pong");
    assert_eq!(
        (families_of(&server, &alice), families_of(&server, &bob)),
        (1, 0)
    );
    assert_eq!(audited(&server.audit, "auth_success")[0].user, "alice");
    server.stop().await;
}

#[tokio::test]
async fn two_revoked_accounts_report_the_latest_user_and_retained_count() {
    static RECORDER: OnceLock<PrometheusRecorder> = OnceLock::new();
    let recorder = RECORDER.get_or_init(|| PrometheusBuilder::new().build_recorder());
    let handle = recorder.handle();
    let server = JackServer::start_with_local_recorder(recorder).await;
    server.run(async { show_zero_counters() }).await;
    let shared = seed_of("shared-revoked");

    server.user("alice", false);
    server.user("bob", false);
    let alice_kid = server.enroll("alice", shared);
    let bob_kid = server.enroll("bob", shared);
    let client = server.client(shared).await;
    let revoked_at = UnixNanos::now().0;
    for (name, kid, at) in [
        ("alice", alice_kid, revoked_at),
        ("bob", bob_kid, revoked_at + ns::SECOND),
    ] {
        let revoked = server
            .services
            .user_dir
            .revoke_auth_key(name, &kid, "test", at);
        assert!(revoked.expect("revoke").revoked);
    }

    assert_unknown(client.try_ask(PING).await);
    let failed = audited(&server.audit, "auth_failed");
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0].user, "bob");
    let details: Value =
        rmp_serde::from_slice(&failed[0].details_canonical_msgpack).expect("details");
    assert_eq!(details["reason"], "key_not_active");
    assert_eq!(details["revoked_accounts"], 2);
    assert_eq!(
        details["key_id"],
        jack_key_id(&Ed25519Keypair::from_seed(&shared).public_bytes())
    );

    let recalled_key_id = details["key_id"].as_str().expect("key id");
    let keys = DirectoryKeys::new(
        Arc::clone(&server.services.user_dir),
        Arc::clone(&server.services.audit),
    );
    let recalled = keys
        .lookup(recalled_key_id)
        .expect("inactive key stays recallable");
    assert_eq!(recalled.user_name, "bob");
    assert!(!keys.is_active(recalled_key_id));
    assert!(keys.holder(recalled_key_id).is_none());
    server.stop().await;

    let metrics = handle.render();
    assert_eq!(
        metrics
            .lines()
            .filter(|line| {
                line.starts_with("shamir_jack_connections_total{result=\"auth_unknown_key\"} ")
            })
            .collect::<Vec<_>>(),
        ["shamir_jack_connections_total{result=\"auth_unknown_key\"} 1"],
        "listener recorder did not capture exactly the revoked-key request:\n{metrics}"
    );
    assert!(
        metrics
            .lines()
            .any(|line| line == "shamir_jack_ambiguous_keys_total 0"),
        "the signed request touched ambiguous-key accounting:\n{metrics}"
    );
}

#[tokio::test]
async fn a_revoked_key_ends_its_session_and_no_other() {
    let server = JackServer::start().await;
    let alice = server.user("alice", false);
    let first_kid = server.enroll("alice", [1; 32]);
    server.enroll("alice", [2; 32]);
    let (first, second) = (server.client([1; 32]).await, server.client([2; 32]).await);
    assert_eq!(first.ask(PING).await["kind"], "pong");
    assert_eq!(second.ask(PING).await["kind"], "pong");
    assert_eq!(families_of(&server, &alice), 2);

    revoke(&server, "alice", &first_kid);
    assert_eq!(families_of(&server, &alice), 1);
    assert_unknown(first.try_ask(PING).await);
    assert_unknown(first.try_ask(PING).await);
    assert_eq!(second.ask(PING).await["kind"], "pong");
    assert_eq!(audited(&server.audit, "auth_success").len(), 2);
    let failed = audited(&server.audit, "auth_failed");
    assert_eq!(
        failed.len(),
        1,
        "a valid revoked key is audited at most once per minute"
    );
    assert_eq!(failed[0].user, "alice");
    assert_eq!(failed[0].ip_subnet, subnet_name(PEER));
    let details: Value =
        rmp_serde::from_slice(&failed[0].details_canonical_msgpack).expect("details");
    assert_eq!(
        details["key_id"],
        jack_key_id(&Ed25519Keypair::from_seed(&[1; 32]).public_bytes())
    );
    assert_eq!(details["reason"], "key_not_active");
    server.stop().await;
}

/// A kick ends the session and what it holds, not the right to come back.
#[tokio::test]
async fn a_kicked_caller_loses_its_transaction_and_begins_anew() {
    let server = JackServer::start().await;
    let root = server.caller("root", true).await;
    let alice = server.caller("alice", false).await;
    let begun = alice
        .ask(r#"{"op": "tx_begin", "query_version": 5, "db": "app", "repo": "main"}"#)
        .await;
    let handle = begun["tx_handle"].as_u64().expect("a small handle");
    assert_eq!(server.services.handler.tx_registry().len(), 1);

    let kicked = root
        .ask(
            r#"{
                "op": "kick_sessions",
                "user": "alice",
                "session": null,
                "hmac": "confirm"
            }"#,
        )
        .await;
    assert_eq!(kicked["kind"], "sessions_ended", "{kicked}");
    assert_eq!(kicked["count"], 1, "{kicked}");
    assert!(server.services.handler.tx_registry().is_empty());

    let commit =
        format!(r#"{{"op": "tx_commit", "query_version": 5, "db": "app", "tx_handle": {handle}}}"#);
    let refused = alice.ask(&commit).await;
    assert_eq!(refused["kind"], "error", "{refused}");
    assert_eq!(alice.ask(PING).await["kind"], "pong");
    server.stop().await;
}

/// The reply to the logout still arrives; the next request is a new session.
#[tokio::test]
async fn a_logout_is_answered_and_the_next_request_is_a_new_session() {
    let server = JackServer::start().await;
    let alice = server.caller("alice", false).await;
    let ended = alice
        .ask(r#"{"op": "logout", "other_sessions": false}"#)
        .await;
    assert_eq!(ended["kind"], "sessions_ended", "{ended}");
    assert_eq!(ended["count"], 1, "{ended}");
    assert_eq!(server.services.families.family_count(), 0);

    assert_eq!(alice.ask(PING).await["kind"], "pong");
    let opened = audited(&server.audit, "auth_success");
    assert_eq!(opened.len(), 2);
    assert_ne!(opened[0].session_id_prefix, opened[1].session_id_prefix);
    server.stop().await;
}

#[tokio::test]
async fn a_dropped_user_is_unknown_from_the_next_request_on() {
    let server = JackServer::start().await;
    let root = server.caller("root", true).await;
    let alice = server.caller("alice", false).await;
    assert_eq!(alice.ask(PING).await["kind"], "pong");

    let dropped = root
        .batch(r#"{"gone": {"drop_user": "alice", "hmac": "confirm"}}"#)
        .await;
    assert_eq!(dropped["kind"], "batch", "{dropped}");
    // Only root is left.
    assert_eq!(server.services.families.family_count(), 1);
    assert_unknown(alice.try_ask(PING).await);
    server.stop().await;
}

/// The response to a stolen server: no account may log in, nobody stays.
#[tokio::test]
async fn a_disabled_user_is_unknown_from_the_next_request_on() {
    let server = JackServer::start().await;
    let alice = server.caller("alice", false).await;
    assert_eq!(alice.ask(PING).await["kind"], "pong");

    let user_dir = &server.services.user_dir;
    let disabled = user_dir.quarantine_all_credentials("test", UnixNanos::now().0);
    assert_eq!(disabled.expect("disable"), 1);
    assert_eq!(server.services.families.family_count(), 0);
    assert_unknown(alice.try_ask(PING).await);
    server.stop().await;
}

/// The transport knows the keys from memory, the request asks the store. A key
/// revoked between signature verification and dispatch is refused and audited.
#[tokio::test]
async fn a_key_revoked_behind_the_transport_runs_nothing() {
    let direct = Direct::start().await;
    let holder = direct.keys.holder(&direct.key_id);
    let kid = holder.expect("the key of alice").kid;
    revoke(&direct.server, "alice", &kid);
    assert!(!direct.keys.is_active(&direct.key_id));
    let recalled = direct
        .keys
        .lookup(&direct.key_id)
        .expect("revoked key stays recallable");
    assert_eq!(recalled.user_name, "alice");
    assert!(direct.keys.lookup("unknown-key-id").is_none());
    for _ in 0..2 {
        let inactive = direct.try_call(PING).await;
        assert_eq!(inactive.err(), Some(JackDispatchError::Forbidden));
    }

    // The flow and transport callback share the same per-key minute throttle.
    let failed = audited(&direct.server.audit, "auth_failed");
    assert_eq!(failed.len(), 1, "the flow audits a valid revoked key");
    assert_eq!(failed[0].user, "alice");
    assert_eq!(failed[0].ip_subnet, subnet_name(PEER));
    let details: Value =
        rmp_serde::from_slice(&failed[0].details_canonical_msgpack).expect("details");
    assert_eq!(details["reason"], "key_not_active");
    assert_eq!(details["key_id"], direct.key_id);

    direct.keys.inactive_key_verified(
        &direct.key_id,
        "alice",
        IpAddr::V4(Ipv4Addr::new(198, 51, 100, 7)),
    );
    direct
        .keys
        .inactive_key_verified("unknown-key-id", "nobody", PEER);
    assert_eq!(
        audited(&direct.server.audit, "auth_failed").len(),
        1,
        "flow and callback share one record per key per minute; unknown ids are not audited"
    );
    direct.server.stop().await;
}

/// Key administration needs a login of the last five minutes. A caller without a
/// connection is told how to get one.
#[tokio::test]
async fn an_old_session_is_told_how_to_administer_keys() {
    let direct = Direct::start().await;
    let holder = direct
        .keys
        .holder(&direct.key_id)
        .expect("the key of alice");
    let long_ago = UnixNanos::now().0 - 6 * ns::MINUTE;
    let opened = direct
        .sessions
        .admit_at(&direct.key_id, &holder, PEER, long_ago);
    drop(opened.expect("a place"));

    let list = r#"{"op": "list_auth_keys"}"#;
    let refused = direct.ask(list).await;
    assert_eq!(refused["code"], "permission_denied", "{refused}");
    assert_eq!(refused["outcome"], "not_applied", "{refused}");
    let message = refused["message"].as_str().expect("a message");
    assert!(message.contains("`logout`"), "{message}");

    let ended = direct
        .ask(r#"{"op": "logout", "other_sessions": false}"#)
        .await;
    assert_eq!(ended["kind"], "sessions_ended", "{ended}");
    let listed = direct.ask(list).await;
    assert_eq!(listed["kind"], "auth_keys_listed", "{listed}");
    direct.server.stop().await;
}

fn revoke(server: &JackServer, name: &str, kid: &str) {
    let revoked = server
        .services
        .user_dir
        .revoke_auth_key(name, kid, "test", UnixNanos::now().0);
    assert!(revoked.expect("revoke").revoked);
}
