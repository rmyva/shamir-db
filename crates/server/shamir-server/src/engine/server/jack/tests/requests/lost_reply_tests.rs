//! A request runs to its end without its caller. What it opened or moved in its
//! session ends when the reply does not arrive, as on a stream connection.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::FutureExt as _;
use serde_json::Value;
use shamir_connect::server::audit_chain::AuditEntry;
use shamir_transport_jack::JackDispatcher as _;
use tokio::sync::{Barrier, Notify};
use tokio_util::task::TaskTracker;

use super::super::support::{audited, users_in, Direct, JackServer, PEER};
use crate::engine::server::jack::request::RequestDispatcher;

/// Only a failure waits this long.
const PATIENCE: Duration = Duration::from_secs(60);

const BEGIN: &str = r#"{"op": "tx_begin", "query_version": 5, "db": "app", "repo": "main"}"#;

const INSERT: &str = r#"{
    "op": "execute",
    "query_version": 5,
    "db": "app",
    "batch": {
        "id": 1,
        "queries": {"add": {"insert_into": "users", "values": [{"n": 1}]}}
    }
}"#;

/// The one record of a lost write, and its details.
fn lost_write(direct: &Direct) -> (AuditEntry, Value) {
    let mut lost = audited(&direct.server.audit, "jack_reply_lost");
    assert_eq!(lost.len(), 1);
    let entry = lost.remove(0);
    assert_eq!(
        (entry.user.as_str(), entry.result.as_str()),
        ("alice", "lost")
    );
    let details = rmp_serde::from_slice(&entry.details_canonical_msgpack);
    (entry, details.expect("details"))
}

/// The handle of a transaction just begun.
async fn begin(direct: &Direct) -> u64 {
    let begun = direct.ask(BEGIN).await;
    assert_eq!(begun["kind"], "tx_opened", "{begun}");
    begun["tx_handle"].as_u64().expect("a small handle")
}

fn open_transactions(direct: &Direct) -> usize {
    direct.server.services.handler.tx_registry().len()
}

fn insert_in(handle: u64) -> String {
    format!(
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
    )
}

fn commit(handle: u64) -> String {
    format!(r#"{{"op": "tx_commit", "query_version": 5, "db": "app", "tx_handle": {handle}}}"#)
}

/// The second `tx_begin` would be refused if the first transaction were open.
#[tokio::test]
async fn a_transaction_nobody_heard_of_does_not_block_the_key() {
    let direct = Direct::start().await;
    for _ in 0..2 {
        direct.lose(BEGIN).await;
        assert_eq!(open_transactions(&direct), 0);
    }
    begin(&direct).await;
    assert_eq!(open_transactions(&direct), 1);
    direct.server.stop().await;
}

/// The caller does not know whether its insert is in the transaction. It is told
/// that the transaction is over, so it cannot commit the row twice.
#[tokio::test]
async fn a_lost_step_of_a_transaction_rolls_it_back() {
    let direct = Direct::start().await;
    let handle = begin(&direct).await;
    direct.lose(&insert_in(handle)).await;
    assert_eq!(open_transactions(&direct), 0);
    let (_, details) = lost_write(&direct);
    assert_eq!(details["operation"], "tx_execute");
    assert_eq!(details["ended"], "transaction");
    assert_eq!(details["outcome"], "not_applied");

    let again = direct.ask(&insert_in(handle)).await;
    assert_eq!(again["code"], "tx_not_found", "{again}");
    let refused = direct.ask(&commit(handle)).await;
    assert_eq!(refused["code"], "tx_not_found", "{refused}");
    assert_eq!(users_in(&direct.server.shamir).await, 0);
    direct.server.stop().await;
}

/// The loss is told late: the caller has begun another transaction meanwhile.
#[tokio::test]
async fn a_late_loss_does_not_touch_a_newer_transaction() {
    let direct = Direct::start().await;
    let handle = begin(&direct).await;
    let slow = direct.call(&insert_in(handle)).await;
    let rollback = format!(r#"{{"op": "tx_rollback", "db": "app", "tx_handle": {handle}}}"#);
    let ended = direct.ask(&rollback).await;
    assert_eq!(ended["kind"], "tx_rolled_back", "{ended}");
    begin(&direct).await;

    drop(slow);
    assert_eq!(open_transactions(&direct), 1);
    direct.server.stop().await;
}

/// A committed row stays, and only the audit log says so.
#[tokio::test]
async fn a_lost_commit_is_told_in_the_audit_log() {
    let direct = Direct::start().await;
    let handle = begin(&direct).await;
    let staged = direct.ask(&insert_in(handle)).await;
    assert_eq!(staged["kind"], "tx_batch", "{staged}");
    direct.lose(&commit(handle)).await;
    let (_, details) = lost_write(&direct);
    assert_eq!(details["operation"], "tx_commit");
    assert_eq!(details.get("ended"), None, "{details}");
    assert_eq!(details["outcome"], "applied");
    assert_eq!(users_in(&direct.server.shamir).await, 1);
    direct.server.stop().await;
}

#[tokio::test]
async fn a_lost_write_runs_to_its_end_and_is_told_in_the_audit_log() {
    let direct = Direct::start().await;
    direct.lose(INSERT).await;
    let (entry, details) = lost_write(&direct);
    assert_eq!(
        (entry.transport.as_str(), entry.ip_subnet.as_str()),
        ("jack", "V4([127, 0, 0])")
    );
    assert_eq!(details["operation"], "execute");
    assert_eq!(details["outcome"], "applied");
    assert_eq!(users_in(&direct.server.shamir).await, 1);

    // A read changed nothing, so it is no audit record.
    direct
        .lose(
            r#"{
                "op": "execute",
                "query_version": 5,
                "db": "app",
                "batch": {"id": 1, "queries": {"all": {"from": "users"}}}
            }"#,
        )
        .await;
    lost_write(&direct);
    direct.server.stop().await;
}

/// The bookmark has moved past the lost page, so the cursor would skip it.
#[tokio::test]
async fn a_lost_page_closes_its_cursor() {
    const OPEN: &str = r#"{
        "op": "create_cursor",
        "query_version": 5,
        "db": "app",
        "query": {"from": "users"},
        "page_size": 1
    }"#;
    let direct = Direct::start().await;
    for _ in 0..4 {
        direct.ask(INSERT).await;
    }
    let cursors = direct.server.services.handler.cursor_registry();

    direct.lose(OPEN).await;
    assert!(cursors.is_empty(), "nobody knows the id of the cursor");

    let page = direct.ask(OPEN).await;
    let cursor = page["cursor_id"].as_u64().expect("a cursor");
    let next = format!(r#"{{"op": "fetch_next", "cursor_id": {cursor}}}"#);
    let page = direct.ask(&next).await;
    assert_eq!(page["kind"], "cursor_page", "{page}");
    direct.lose(&next).await;
    assert!(cursors.is_empty());
    let refused = direct.ask(&next).await;
    assert_eq!(refused["code"], "cursor_not_found", "{refused}");
    direct.server.stop().await;
}

/// The transport stops waiting once the request stands at `reached`; returns
/// when the request has ended.
async fn cut(direct: &Direct, request: String, reached: Arc<Barrier>) {
    let running = TaskTracker::new();
    let tasks = direct.server.services.tasks.clone();
    let dispatcher = RequestDispatcher::new(Arc::clone(&direct.flow), running.clone(), tasks);
    let key_id = direct.key_id.clone();
    direct
        .server
        .run(async move {
            let mut answer = dispatcher.dispatch(&key_id, PEER, request.as_bytes());
            tokio::select! {
                _ = &mut answer => panic!("answered before it was cut"),
                reached = tokio::time::timeout(PATIENCE, reached.wait()) => {
                    reached.expect("the request was not reached");
                }
            }
            drop(answer);
            running.close();
            tokio::time::timeout(PATIENCE, running.wait())
                .await
                .expect("the request outlived the transport");
        })
        .await;
}

/// At the deadline and at shutdown the transport drops a running request. This
/// one stands in the middle of its commit, which then happens not at all.
#[tokio::test]
async fn a_commit_that_is_cut_leaves_nothing() {
    let direct = Direct::start().await;
    let handle = begin(&direct).await;
    direct.ask(&insert_in(handle)).await;
    let (reached, go_on) = (Arc::new(Barrier::new(2)), Arc::new(Barrier::new(2)));
    let handler = &direct.server.services.handler;
    handler.pause_commit(handle, Arc::clone(&reached), go_on);

    cut(&direct, commit(handle), reached).await;
    let (_, details) = lost_write(&direct);
    assert_eq!(details["operation"], "tx_commit");
    // Nobody was told how it ended.
    assert_eq!(details["outcome"], "unknown");
    assert_eq!(open_transactions(&direct), 0);
    assert_eq!(users_in(&direct.server.shamir).await, 0);
    // The key can go on at once.
    begin(&direct).await;
    direct.server.stop().await;
}

/// Cut before the handler has it: nothing ran, but the caller cannot know.
#[tokio::test]
async fn a_write_that_is_cut_early_is_told_too() {
    let direct = Direct::start().await;
    let reached = Arc::new(Barrier::new(2));
    let at_handler = Arc::clone(&reached);
    direct.server.services.before_handler.set(move || {
        let at_handler = Arc::clone(&at_handler);
        async move {
            at_handler.wait().await;
            // Until the request is dropped.
            std::future::pending::<()>().await;
        }
        .boxed()
    });
    cut(&direct, INSERT.to_owned(), reached).await;
    lost_write(&direct);
    assert_eq!(users_in(&direct.server.shamir).await, 0);
    direct.server.stop().await;
}

/// The same through the transport: the client closes its connection, the
/// request goes on, and the listener learns that nobody reads the reply.
#[tokio::test]
async fn a_client_that_gives_up_loses_its_transaction() {
    let server = JackServer::start().await;
    let alice = server.caller("alice", false).await;
    let begun = alice.ask(BEGIN).await;
    let handle = begun["tx_handle"].as_u64().expect("a small handle");

    // The next request waits before the handler, later ones do not.
    let (reached, go_on) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let gate = (Arc::clone(&reached), Arc::clone(&go_on));
    let is_open = Arc::new(AtomicBool::new(false));
    server.services.before_handler.set(move || {
        let (reached, go_on) = gate.clone();
        let passes = is_open.swap(true, Ordering::SeqCst);
        async move {
            if !passes {
                reached.notify_one();
                go_on.notified().await;
            }
        }
        .boxed()
    });
    alice.give_up(&insert_in(handle)).await;
    tokio::time::timeout(PATIENCE, reached.notified())
        .await
        .expect("the request did not reach the handler");
    // A whole exchange later the listener has seen the close as well.
    assert_eq!(alice.ask(r#"{"op": "ping"}"#).await["kind"], "pong");
    go_on.notify_one();

    let (audit, shamir) = (Arc::clone(&server.audit), Arc::clone(&server.shamir));
    server.stop().await;
    let lost = audited(&audit, "jack_reply_lost");
    assert_eq!(lost.len(), 1);
    let details: Value =
        rmp_serde::from_slice(&lost[0].details_canonical_msgpack).expect("details");
    assert_eq!(details["ended"], "transaction");
    assert_eq!(users_in(&shamir).await, 0);
}
