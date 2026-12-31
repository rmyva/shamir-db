//! Whose request it is, and that a revocation counts from the next request on.

use serde_json::Value;
use shamir_connect::common::time::{ns, UnixNanos};
use shamir_transport_jack::mcp_jack::client::ClientError;
use shamir_transport_jack::JackDispatchError;

use super::super::support::{audited, seed_of, Direct, JackServer, PEER};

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
    assert_eq!(second.ask(PING).await["kind"], "pong");
    assert_eq!(audited(&server.audit, "auth_success").len(), 2);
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
/// that is revoked between the two runs nothing.
#[tokio::test]
async fn a_key_revoked_behind_the_transport_runs_nothing() {
    let direct = Direct::start().await;
    let holder = direct.keys.holder(&direct.key_id);
    let kid = holder.expect("the key of alice").kid;
    revoke(&direct.server, "alice", &kid);
    for _ in 0..2 {
        let refused = direct.try_call(PING).await;
        assert_eq!(refused.err(), Some(JackDispatchError::Forbidden));
    }
    let failed = audited(&direct.server.audit, "auth_failed");
    assert_eq!(failed.len(), 1, "one record a minute");
    let details: Value =
        rmp_serde::from_slice(&failed[0].details_canonical_msgpack).expect("details");
    assert_eq!(details["reason"], "key_not_active");
    assert_eq!(details["key_id"], direct.key_id);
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
