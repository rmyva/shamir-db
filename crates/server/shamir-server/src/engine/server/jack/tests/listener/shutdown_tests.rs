//! The end of the listener: what runs is answered, what is open is ended.

use std::sync::Arc;
use std::time::Duration;

use super::super::support::{hold_next, users_in, JackServer};

/// Only a failure waits this long.
const PATIENCE: Duration = Duration::from_secs(60);

#[tokio::test]
async fn shutdown_answers_what_runs_and_ends_what_is_open() {
    let server = JackServer::start().await;
    let alice = server.caller("alice", false).await;
    let bob = server.caller("bob", false).await;
    let begun = alice
        .ask(r#"{"op": "tx_begin", "query_version": 5, "db": "app", "repo": "main"}"#)
        .await;
    assert_eq!(begun["kind"], "tx_opened", "{begun}");

    // The write of bob waits right before the handler gets it. This listener
    // waits a minute for it when it ends, not the 5 seconds of the transport.
    let held = hold_next(&server.services.seams.before_handler);
    let writer = bob.clone();
    let write = tokio::spawn(async move {
        writer
            .batch(r#"{"add": {"insert_into": "users", "values": [{"name": "Bob"}]}}"#)
            .await
    });
    held.reached().await;

    server.begin_shutdown();
    held.let_go();
    let reply = write.await.expect("the write");
    assert_eq!(reply["kind"], "batch", "{reply}");

    let shamir = Arc::clone(&server.shamir);
    let ended = server.stop().await;
    let services = &ended.services;
    assert!(services.handler.tx_registry().is_empty());
    assert_eq!(services.families.family_count(), 0);
    assert_eq!(services.sessions.len(), 0);
    tokio::time::timeout(PATIENCE, services.tasks.wait_idle())
        .await
        .expect("a request outlived the listener");
    // The write was not only answered but done.
    assert_eq!(users_in(&shamir).await, 1);
    assert!(bob.try_ask(r#"{"op": "ping"}"#).await.is_err());
}

/// A cursor of the session goes with it.
#[tokio::test]
async fn shutdown_closes_open_cursors() {
    let server = JackServer::start().await;
    let alice = server.caller("alice", false).await;
    alice
        .batch(
            r#"{
                "add": {
                    "insert_into": "users",
                    "values": [{"n": 1}, {"n": 2}, {"n": 3}]
                }
            }"#,
        )
        .await;
    let page = alice
        .ask(
            r#"{
                "op": "create_cursor",
                "query_version": 5,
                "db": "app",
                "query": {"from": "users"},
                "page_size": 1
            }"#,
        )
        .await;
    assert_eq!(page["kind"], "cursor_page", "{page}");
    assert!(!server.services.handler.cursor_registry().is_empty());
    let ended = server.stop().await;
    assert!(ended.services.handler.cursor_registry().is_empty());
}
