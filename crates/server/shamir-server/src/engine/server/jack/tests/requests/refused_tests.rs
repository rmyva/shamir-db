//! What is refused and how: each refusal says whether the request ran.

use std::sync::Arc;

use super::super::support::{assert_not_applied, audited, rows, JackServer};

/// The queries of a batch with one operation.
fn batch(operation: &str) -> String {
    format!(
        r#"{{
            "op": "execute",
            "query_version": 5,
            "db": "app",
            "batch": {{"id": 1, "queries": {{"one": {operation}}}}}
        }}"#
    )
}

#[tokio::test]
async fn what_needs_a_connection_is_refused_with_the_way_out() {
    let server = JackServer::start().await;
    let root = server.caller("root", true).await;
    let requests = [
        (
            batch(r#"{"subscribe": [{"table": "users", "events": "all"}]}"#),
            "changes_since",
        ),
        (batch(r#"{"unsubscribe": 9}"#), "changes_since"),
        (
            batch(
                r#"{
                    "start_export": true,
                    "database": "app",
                    "schema_only": true,
                    "include_artifacts": false
                }"#,
            ),
            "shell",
        ),
        (
            r#"{"op": "repl", "variant": "hello", "proto_ver": 1, "node_id": "n"}"#.to_owned(),
            "changes_since",
        ),
        (
            r#"{"op": "change_password_challenge", "client_nonce_cp": {"$bin": "AQID"}}"#
                .to_owned(),
            "user and password",
        ),
        (
            r#"{
                "op": "change_password_verify",
                "client_proof_old": {"$bin": "Ag"},
                "new_salt": {"$bin": "Aw"},
                "new_stored_key": {"$bin": "BA"},
                "new_server_key": {"$bin": "BQ"},
                "active_keys": "revoke_all"
            }"#
            .to_owned(),
            "user and password",
        ),
        (
            r#"{"op": "open_rest_session", "authority": "db.example.com:8443"}"#.to_owned(),
            "send the request here",
        ),
        (
            r#"{"op": "issue_rest_nonces", "count": 4}"#.to_owned(),
            "send the request here",
        ),
    ];
    for (request, way_out) in requests {
        let reply = root.ask(&request).await;
        assert_not_applied(&reply, "unsupported_operation");
        assert_eq!(reply["retryable"], false, "{reply}");
        let message = reply["message"].as_str().expect("a message");
        assert!(message.contains(way_out), "{message}");
    }
    server.stop().await;
}

#[tokio::test]
async fn a_text_that_is_no_request_is_refused_with_its_place() {
    let server = JackServer::start().await;
    let alice = server.caller("alice", false).await;
    let reply = alice.ask(&batch(r#"{"from": "users", "wher": 1}"#)).await;
    assert_not_applied(&reply, "invalid_request");
    let message = reply["message"].as_str().expect("a message");
    assert!(message.contains("$.batch.queries.one"), "{message}");

    // A long place is cut; the refusal still says that nothing ran.
    let alias = "a".repeat(4096);
    let long = format!(
        r#"{{
            "op": "execute",
            "query_version": 5,
            "db": "app",
            "batch": {{"id": 1, "queries": {{"{alias}": {{"no_such_operation": true}}}}}}
        }}"#
    );
    assert_not_applied(&alice.ask(&long).await, "invalid_request");
    server.stop().await;
}

/// The write happened, so the refusal must not invite a second one.
#[tokio::test]
async fn a_reply_over_the_limit_says_that_the_write_ran() {
    let server = JackServer::start_with(|config| {
        config.security.jack_listener.max_reply_bytes = 1024;
    })
    .await;
    let alice = server.caller("alice", false).await;

    let text = "x".repeat(4096);
    let insert = format!(r#"{{"insert_into": "users", "values": [{{"text": "{text}"}}]}}"#);
    let both = format!(
        r#"{{
            "op": "execute",
            "query_version": 5,
            "db": "app",
            "batch": {{
                "id": 1,
                "queries": {{
                    "add": {insert},
                    "back": {{"from": "users", "after": ["add"]}}
                }}
            }}
        }}"#
    );
    let reply = alice.ask(&both).await;
    assert_eq!(reply["kind"], "error", "{reply}");
    assert_eq!(reply["code"], "result_too_large", "{reply}");
    assert_eq!(reply["outcome"], "applied", "{reply}");
    assert_eq!(reply["retryable"], false, "{reply}");
    let request_id = reply["request_id"].as_u64().expect("a request id");

    let count = alice
        .batch(
            r#"{
                "count": {
                    "from": "users",
                    "select": {"items": [{"type": "count_all", "alias": "total"}]}
                }
            }"#,
        )
        .await;
    assert_eq!(rows(&count, "count")[0]["total"], 1, "{count}");
    // The same number is in the audit log, with the account and its key. It is
    // written after the reply, so the listener is ended first.
    let audit = Arc::clone(&server.audit);
    server.stop().await;
    let lost = audited(&audit, "jack_reply_lost");
    assert_eq!(lost.len(), 1);
    assert_eq!(
        (lost[0].user.as_str(), lost[0].result.as_str()),
        ("alice", "not_shown")
    );
    assert_eq!(lost[0].transport, "jack");
    let details: serde_json::Value =
        rmp_serde::from_slice(&lost[0].details_canonical_msgpack).expect("details");
    assert_eq!(details["request_id"], request_id);
    assert!(details["kid"].is_string());
}

/// An ordinary refusal of the server comes as the named form writes it.
#[tokio::test]
async fn a_refusal_of_the_server_is_an_ordinary_reply() {
    let server = JackServer::start().await;
    let alice = server.caller("alice", false).await;
    let reply = alice.ask(r#"{"op": "status"}"#).await;
    assert_eq!(reply["kind"], "error", "{reply}");
    assert_eq!(reply["code"], "permission_denied", "{reply}");
    assert!(reply["fault"]["code"].is_string(), "{reply}");
    let reply = alice.ask(r#"{"op": "ping"}"#).await;
    assert_eq!(reply["kind"], "pong", "{reply}");
    server.stop().await;
}
