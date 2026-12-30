//! The transport drops the future of a request at any point. The request then
//! ends by itself, and nothing it opened stays for a caller who never heard of
//! it.

use std::sync::Arc;
use std::time::Duration;

use futures_util::FutureExt as _;
use shamir_connect::common::crypto::Ed25519Keypair;
use shamir_server_security::jack_key_id;
use shamir_transport_jack::JackDispatcher as _;
use tokio::sync::{oneshot, Notify};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use super::super::support::{audited, seed_of, JackServer};
use crate::engine::server::jack::identity::{DirectoryKeys, KeySessions};
use crate::engine::server::jack::listener::JackServices;
use crate::engine::server::jack::request::{FlowLimits, RequestDispatcher, RequestFlow};

/// Only a failure waits this long.
const PATIENCE: Duration = Duration::from_secs(60);

/// A flow of its own over the services of a listener.
fn flow(services: JackServices) -> Arc<RequestFlow> {
    let keys = Arc::new(DirectoryKeys::new(Arc::clone(&services.user_dir)));
    let sessions = Arc::new(KeySessions::new(services.clone(), "test", u64::MAX));
    let limits = FlowLimits {
        reply_bytes: 64 * 1024,
        batch_operations: 100,
    };
    Arc::new(RequestFlow::new(services, keys, sessions, limits))
}

fn key_id(seed: [u8; 32]) -> String {
    jack_key_id(&Ed25519Keypair::from_seed(&seed).public_bytes())
}

/// Start `request` of alice, drop its caller while the handler is about to get
/// it, and wait until the request has ended.
async fn hang_up(services: JackServices, request: &'static str) {
    let running = TaskTracker::new();
    let tasks = services.tasks.clone();
    let before_handler = services.before_handler.clone();
    let dispatcher = RequestDispatcher::new(flow(services), running.clone(), tasks);
    let reached = Arc::new(Notify::new());
    let signal = Arc::clone(&reached);
    before_handler.set(move || {
        let signal = Arc::clone(&signal);
        async move {
            signal.notify_one();
            // Until the request is dropped.
            std::future::pending::<()>().await;
        }
        .boxed()
    });
    let id = key_id(seed_of("alice"));
    let mut answer = dispatcher.dispatch(&id, request.as_bytes());
    tokio::select! {
        _ = &mut answer => panic!("answered without the handler"),
        reached = tokio::time::timeout(PATIENCE, reached.notified()) => {
            reached.expect("the handler was not reached");
        }
    }
    drop(answer);
    running.close();
    tokio::time::timeout(PATIENCE, running.wait())
        .await
        .expect("the request outlived its caller");
}

#[tokio::test]
async fn a_write_whose_caller_hangs_up_is_told_in_the_audit_log() {
    let server = JackServer::start().await;
    server.caller("alice", false).await;
    let hung_up = hang_up(
        server.services.clone(),
        r#"{
            "op": "execute",
            "query_version": 5,
            "db": "app",
            "batch": {
                "id": 1,
                "queries": {"add": {"insert_into": "users", "values": [{"n": 1}]}}
            }
        }"#,
    );
    server.run(hung_up).await;
    let lost = audited(&server.audit, "jack_reply_lost");
    assert_eq!(lost.len(), 1);
    assert_eq!(
        (lost[0].user.as_str(), lost[0].result.as_str()),
        ("alice", "lost")
    );
    server.stop().await;
}

/// A read that nobody waits for changed nothing, so it is no audit record.
#[tokio::test]
async fn a_read_whose_caller_hangs_up_just_ends() {
    let server = JackServer::start().await;
    server.caller("alice", false).await;
    let hung_up = hang_up(
        server.services.clone(),
        r#"{
            "op": "execute",
            "query_version": 5,
            "db": "app",
            "batch": {"id": 1, "queries": {"all": {"from": "users"}}}
        }"#,
    );
    server.run(hung_up).await;
    assert!(audited(&server.audit, "jack_reply_lost").is_empty());
    server.stop().await;
}

/// The caller is gone when the answer is ready: what the request opened ends at
/// once, else the key could not begin another transaction for its idle time.
#[tokio::test]
async fn what_nobody_heard_of_is_given_back() {
    let server = JackServer::start().await;
    server.caller("alice", false).await;
    let flow = flow(server.services.clone());
    let begin = |to_caller| {
        let request = br#"{"op": "tx_begin", "query_version": 5, "db": "app", "repo": "main"}"#;
        Arc::clone(&flow).run(
            key_id(seed_of("alice")),
            request.to_vec(),
            CancellationToken::new(),
            to_caller,
        )
    };
    let transactions = server.services.handler.tx_registry();

    // Nobody takes the answer, twice: the second would be refused if the first
    // transaction were still open.
    for _ in 0..2 {
        let (to_caller, answer) = oneshot::channel();
        drop(answer);
        server.run(begin(to_caller)).await;
        assert!(
            transactions.is_empty(),
            "the lost transaction is still open"
        );
    }

    // An answer that is taken keeps its transaction.
    let (to_caller, answer) = oneshot::channel();
    server.run(begin(to_caller)).await;
    let reply = answer.await.expect("an answer").expect("a reply").json;
    let reply: serde_json::Value = serde_json::from_slice(&reply).expect("JSON");
    assert_eq!(reply["kind"], "tx_opened", "{reply}");
    assert_eq!(transactions.len(), 1);
    server.stop().await;
}
