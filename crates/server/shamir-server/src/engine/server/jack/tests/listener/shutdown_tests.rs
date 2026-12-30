//! The end of the listener: what runs is answered, what is open is ended.

use std::sync::Arc;
use std::time::Duration;

use futures_util::FutureExt as _;
use tokio::sync::Notify;

use super::super::support::JackServer;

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

    // The write of bob waits right before the handler gets it.
    let (reached, go_on) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let gate = (Arc::clone(&reached), Arc::clone(&go_on));
    server.services.before_handler.set(move || {
        let (reached, go_on) = gate.clone();
        async move {
            reached.notify_one();
            go_on.notified().await;
        }
        .boxed()
    });
    let writer = bob.clone();
    let write = tokio::spawn(async move {
        writer
            .batch(r#"{"add": {"insert_into": "users", "values": [{"name": "Bob"}]}}"#)
            .await
    });
    tokio::time::timeout(PATIENCE, reached.notified())
        .await
        .expect("the write did not reach the handler");

    server.begin_shutdown();
    go_on.notify_one();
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
    let table = shamir.get_db("app").and_then(|db| db.get_repo("main"));
    assert!(table.expect("repository").has_table("users"));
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
