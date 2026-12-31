//! What becomes of the session of a key, and of what it holds, when the account
//! changes.

use shamir_connect::common::crypto::StoredKey;
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::common::time::UnixNanos;
use shamir_connect::server::admin::{ActiveKeys, UserDirectory as _};
use shamir_connect::server::changepw::ChangePwApply;
use shamir_transport_jack::mcp_jack::client::ClientError;
use zeroize::Zeroizing;

use super::super::support::{audited, users_in, JackClient, JackServer};

const PING: &str = r#"{"op": "ping"}"#;

/// A transaction of `client` with one row that waits for its commit.
async fn begin_with_a_row(client: &JackClient) -> u64 {
    let begun = client
        .ask(r#"{"op": "tx_begin", "query_version": 5, "db": "app", "repo": "main"}"#)
        .await;
    let handle = begun["tx_handle"].as_u64().expect("a small handle");
    let staged = client
        .ask(&format!(
            r#"{{
                "op": "tx_execute",
                "query_version": 5,
                "db": "app",
                "tx_handle": {handle},
                "batch": {{
                    "id": 1,
                    "queries": {{"add": {{"insert_into": "users", "values": [{{"n": 1}}]}}}}
                }}
            }}"#
        ))
        .await;
    assert_eq!(staged["kind"], "tx_batch", "{staged}");
    handle
}

/// The transaction went with its session, and nothing of it is written.
async fn assert_over(server: &JackServer, client: &JackClient, handle: u64) {
    let commit =
        format!(r#"{{"op": "tx_commit", "query_version": 5, "db": "app", "tx_handle": {handle}}}"#);
    let refused = client.ask(&commit).await;
    assert_eq!(refused["code"], "tx_not_found", "{refused}");
    assert!(server.services.handler.tx_registry().is_empty());
    assert_eq!(users_in(&server.shamir).await, 0);
}

fn change_password(server: &JackServer, active_keys: ActiveKeys) {
    let new = ChangePwApply {
        salt: [6; 16],
        stored_key: StoredKey([7; 32]),
        server_key: Zeroizing::new([8; 32]),
        kdf_params: KdfParams::DEFAULT,
    };
    let user_dir = &server.services.user_dir;
    let changed = user_dir.update_credentials("alice", new, active_keys, UnixNanos::now().0);
    assert!(changed.expect("change the password"));
}

/// The key stays when the account keeps its keys, the session does not. Without
/// them the key is one of nobody.
#[tokio::test]
async fn a_changed_password_ends_the_session_of_the_key() {
    let server = JackServer::start().await;
    let alice = server.caller("alice", false).await;
    let handle = begin_with_a_row(&alice).await;

    change_password(&server, ActiveKeys::Keep);
    assert_over(&server, &alice, handle).await;
    let opened = audited(&server.audit, "auth_success");
    assert_eq!(opened.len(), 2);
    assert_ne!(opened[0].session_id_prefix, opened[1].session_id_prefix);

    change_password(&server, ActiveKeys::Revoke);
    match alice.try_ask(PING).await {
        Err(ClientError::Unauthenticated(_)) => {}
        other => panic!("the key was not refused: {other:?}"),
    }
    server.stop().await;
}

#[tokio::test]
async fn a_non_superuser_cannot_change_an_account_and_leaves_it_unchanged() {
    let server = JackServer::start().await;
    let _root = server.caller("root", true).await;
    let alice = server.caller("alice", false).await;
    server.user("bob", false);
    let before = server
        .services
        .user_dir
        .list_all()
        .expect("accounts")
        .into_iter()
        .find(|(_, state)| state.username == "bob")
        .expect("bob account")
        .1;

    let refused = alice
        .ask(
            r#"{
                "op": "set_superuser",
                "user": "bob",
                "on": true
            }"#,
        )
        .await;

    assert_eq!(refused["kind"], "error", "{refused}");
    assert_eq!(refused["code"], "permission_denied", "{refused}");
    assert_eq!(refused["outcome"], "not_applied", "{refused}");
    assert_eq!(refused["retryable"], false, "{refused}");

    let after = server
        .services
        .user_dir
        .list_all()
        .expect("accounts")
        .into_iter()
        .find(|(_, state)| state.username == "bob")
        .expect("bob account remains")
        .1;
    assert_eq!(after.username, before.username);
    assert_eq!(after.roles, before.roles);
    assert!(!after.superuser, "the ordinary account was promoted");
    assert_eq!(after.replicator, before.replicator);
    assert_eq!(after.database, before.database);
    assert_eq!(after.user_id, before.user_id);
    assert_eq!(after.credential_epoch, before.credential_epoch);
    assert_eq!(
        after.password_login_disabled,
        before.password_login_disabled
    );
    assert_eq!(
        after.credentials_quarantined,
        before.credentials_quarantined
    );
    assert_eq!(after.disabled, before.disabled);
    assert_eq!(
        after.tickets_invalid_before_ns,
        before.tickets_invalid_before_ns
    );
    server.stop().await;
}

/// A session has the rights it was opened with, so it ends when they change.
#[tokio::test]
async fn changed_rights_end_the_session_and_its_transaction() {
    let server = JackServer::start().await;
    let root = server.caller("root", true).await;
    let alice = server.caller("alice", true).await;
    let created = alice.batch(r#"{"new": {"create_db": "first"}}"#).await;
    assert_eq!(created["kind"], "batch", "{created}");
    let handle = begin_with_a_row(&alice).await;

    let demoted = root
        .ask(
            r#"{
                "op": "set_superuser",
                "user": "alice",
                "on": false,
                "hmac": "confirm"
            }"#,
        )
        .await;
    assert_eq!(demoted["kind"], "superuser_set", "{demoted}");
    assert_over(&server, &alice, handle).await;
    let refused = alice.batch(r#"{"new": {"create_db": "second"}}"#).await;
    assert_eq!(refused["code"], "permission_denied", "{refused}");
    server.stop().await;
}
