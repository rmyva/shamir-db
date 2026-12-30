//! Transactions and cursors live in the session of the key, over requests that
//! are connections of their own.

use serde_json::json;
use shamir_query_named::{parse_with_draft, Outcome};

use super::super::support::{assert_not_applied, rows, users_in, JackClient, JackServer};
use crate::engine::server::jack::request::left_when_ended;

async fn begin(client: &JackClient) -> u64 {
    let reply = client
        .ask(r#"{"op": "tx_begin", "query_version": 5, "db": "app", "repo": "main"}"#)
        .await;
    assert_eq!(reply["kind"], "tx_opened", "{reply}");
    reply["tx_handle"].as_u64().expect("a small handle")
}

async fn insert_in(client: &JackClient, handle: u64, name: &str) {
    let reply = client
        .ask(&format!(
            r#"{{
                "op": "tx_execute",
                "query_version": 5,
                "db": "app",
                "tx_handle": {handle},
                "batch": {{
                    "id": 1,
                    "queries": {{
                        "add": {{"insert_into": "users", "values": [{{"name": "{name}"}}]}}
                    }}
                }}
            }}"#
        ))
        .await;
    assert_eq!(reply["kind"], "tx_batch", "{reply}");
}

async fn names(client: &JackClient) -> Vec<String> {
    let reply = client
        .batch(
            r#"{
                "all": {
                    "from": "users",
                    "order_by": {"items": [{"field": "name"}]}
                }
            }"#,
        )
        .await;
    let names = rows(&reply, "all").iter();
    names
        .map(|row| row["name"].as_str().expect("a name").to_owned())
        .collect()
}

#[tokio::test]
async fn a_transaction_runs_over_three_requests() {
    let server = JackServer::start().await;
    let alice = server.caller("alice", false).await;

    let handle = begin(&alice).await;
    insert_in(&alice, handle, "Ada").await;
    // Not yet written, so nobody sees it.
    assert!(names(&alice).await.is_empty());
    let reply = alice
        .ask(&format!(
            r#"{{"op": "tx_commit", "query_version": 5, "db": "app", "tx_handle": {handle}}}"#
        ))
        .await;
    assert_eq!(reply["transaction"]["status"], "committed", "{reply}");
    assert_eq!(names(&alice).await, ["Ada"]);

    let handle = begin(&alice).await;
    insert_in(&alice, handle, "Bob").await;
    let reply = alice
        .ask(&format!(
            r#"{{"op": "tx_rollback", "db": "app", "tx_handle": {handle}}}"#
        ))
        .await;
    assert_eq!(reply["kind"], "tx_rolled_back", "{reply}");
    assert_eq!(names(&alice).await, ["Ada"]);

    server.stop().await;
}

/// The handle of a transaction is no right: another key has another session.
#[tokio::test]
async fn a_transaction_belongs_to_the_key_that_began_it() {
    let server = JackServer::start().await;
    let alice = server.caller("alice", false).await;
    let bob = server.caller("bob", false).await;
    let handle = begin(&alice).await;
    let commit =
        format!(r#"{{"op": "tx_commit", "query_version": 5, "db": "app", "tx_handle": {handle}}}"#);

    let reply = bob.ask(&commit).await;
    assert_eq!(reply["kind"], "error", "{reply}");
    let reply = alice.ask(&commit).await;
    assert_eq!(reply["transaction"]["status"], "committed", "{reply}");

    server.stop().await;
}

const OPEN: &str = r#"{
    "op": "create_cursor",
    "query_version": 5,
    "db": "app",
    "query": {
        "from": "users",
        "select": {
            "items": [{"type": "field", "path": ["name"], "alias": "who"}]
        },
        "order_by": {"items": [{"field": "name"}]}
    },
    "page_size": 2
}"#;

/// `fetch_next` names no fields and no labels: they come from the request that
/// opened the cursor.
#[tokio::test]
async fn the_pages_of_a_cursor_are_named_by_the_request_that_opened_it() {
    let server = JackServer::start().await;
    let alice = server.caller("alice", false).await;
    let added = alice
        .batch(
            r#"{
                "add": {
                    "insert_into": "users",
                    "values": [
                        {"name": "a"}, {"name": "b"}, {"name": "c"}, {"name": "d"}, {"name": "e"}
                    ]
                }
            }"#,
        )
        .await;
    assert_eq!(added["kind"], "batch", "{added}");

    let mut page = alice.ask(OPEN).await;
    let cursor = page["cursor_id"].as_u64().expect("a cursor");
    let mut seen = Vec::new();
    let mut requests = 1;
    loop {
        assert_eq!(page["kind"], "cursor_page", "{page}");
        for row in page["page"]["records"].as_array().expect("records") {
            seen.push(row["who"].clone());
        }
        if page["has_more"] == json!(false) {
            break;
        }
        page = alice
            .ask(&format!(r#"{{"op": "fetch_next", "cursor_id": {cursor}}}"#))
            .await;
        requests += 1;
    }
    assert_eq!(seen, ["a", "b", "c", "d", "e"]);
    assert_eq!(requests, 3);
    // The plan went with the cursor.
    assert!(server.services.handler.cursor_registry().is_empty());

    server.stop().await;
}

#[tokio::test]
async fn a_cancelled_cursor_is_gone_with_its_plan() {
    let server = JackServer::start().await;
    let alice = server.caller("alice", false).await;
    alice
        .batch(
            r#"{
                "add": {
                    "insert_into": "users",
                    "values": [{"name": "a"}, {"name": "b"}, {"name": "c"}]
                }
            }"#,
        )
        .await;
    let page = alice.ask(OPEN).await;
    let cursor = page["cursor_id"].as_u64().expect("a cursor");
    assert!(!server.services.handler.cursor_registry().is_empty());

    let reply = alice
        .ask(&format!(
            r#"{{"op": "cancel_cursor", "cursor_id": {cursor}}}"#
        ))
        .await;
    assert_eq!(reply["kind"], "cursor_closed", "{reply}");
    assert!(server.services.handler.cursor_registry().is_empty());
    let reply = alice
        .ask(&format!(r#"{{"op": "fetch_next", "cursor_id": {cursor}}}"#))
        .await;
    assert_eq!(reply["kind"], "error", "{reply}");
    assert_eq!(reply["code"], "cursor_not_found", "{reply}");

    server.stop().await;
}

/// Rows of one user, the text of each as long as told.
async fn insert_texts(client: &JackClient, lengths: &[usize]) {
    for (n, length) in lengths.iter().enumerate() {
        let text = "x".repeat(*length);
        let added = client
            .batch(&format!(
                r#"{{
                    "add": {{
                        "insert_into": "users",
                        "values": [{{"n": {n}, "text": "{text}"}}],
                        "return_result": false
                    }}
                }}"#
            ))
            .await;
        assert_eq!(added["kind"], "batch", "{added}");
    }
}

/// A listener whose replies are at most 1,792 bytes long.
async fn terse_server() -> JackServer {
    JackServer::start_with(|config| {
        config.security.jack_listener.max_reply_bytes = 2048;
    })
    .await
}

const TEXTS: &str = r#"{
    "op": "create_cursor",
    "query_version": 5,
    "db": "app",
    "query": {
        "from": "users",
        "select": {
            "items": [{"type": "field", "path": ["text"], "alias": "text"}]
        },
        "order_by": {"items": [{"field": "n"}]}
    },
    "page_size": 1
}"#;

/// The bookmark is past the page that cannot be shown. The next one would hide
/// that rows are missing.
#[tokio::test]
async fn a_page_over_the_reply_limit_closes_its_cursor() {
    let server = terse_server().await;
    let alice = server.caller("alice", false).await;
    insert_texts(&alice, &[1, 4096, 1]).await;
    let cursors = server.services.handler.cursor_registry();

    let page = alice.ask(TEXTS).await;
    assert_eq!(page["kind"], "cursor_page", "{page}");
    let cursor = page["cursor_id"].as_u64().expect("a cursor");
    let next = format!(r#"{{"op": "fetch_next", "cursor_id": {cursor}}}"#);
    let refused = alice.ask(&next).await;
    assert_not_applied(&refused, "result_too_large");
    assert_eq!(refused["retryable"], false, "{refused}");
    let message = refused["message"].as_str().expect("a message");
    assert!(message.contains("the cursor was closed"), "{message}");
    assert!(message.contains("`page_size`"), "{message}");

    assert!(cursors.is_empty());
    let refused = alice.ask(&next).await;
    assert_eq!(refused["code"], "cursor_not_found", "{refused}");
    server.stop().await;
}

/// Nobody was told the id of the cursor, so it must not stay open.
#[tokio::test]
async fn a_first_page_over_the_reply_limit_leaves_no_cursor() {
    let server = terse_server().await;
    let alice = server.caller("alice", false).await;
    insert_texts(&alice, &[4096, 1]).await;
    assert_not_applied(&alice.ask(TEXTS).await, "result_too_large");
    assert!(server.services.handler.cursor_registry().is_empty());
    server.stop().await;
}

/// The writes of the step only wait for the commit, so "applied" would be wrong
/// and "not applied" is made true.
#[tokio::test]
async fn a_step_over_the_reply_limit_rolls_its_transaction_back() {
    let server = terse_server().await;
    let alice = server.caller("alice", false).await;
    insert_texts(&alice, &[4096]).await;
    let handle = begin(&alice).await;
    let refused = alice
        .ask(&format!(
            r#"{{
                "op": "tx_execute",
                "query_version": 5,
                "db": "app",
                "tx_handle": {handle},
                "batch": {{
                    "id": 1,
                    "queries": {{
                        "add": {{"insert_into": "users", "values": [{{"n": 1}}]}},
                        "all": {{"from": "users"}}
                    }}
                }}
            }}"#
        ))
        .await;
    assert_not_applied(&refused, "result_too_large");
    let message = refused["message"].as_str().expect("a message");
    assert!(message.contains("rolled back"), "{message}");

    assert!(server.services.handler.tx_registry().is_empty());
    let commit =
        format!(r#"{{"op": "tx_commit", "query_version": 5, "db": "app", "tx_handle": {handle}}}"#);
    let refused = alice.ask(&commit).await;
    assert_eq!(refused["code"], "tx_not_found", "{refused}");
    assert_eq!(users_in(&server.shamir).await, 1);
    server.stop().await;
}

/// Records wait for the commit, so nothing of them is left. What an
/// administrator defines in the same step stays.
#[test]
fn a_step_that_defines_something_is_not_undone_by_the_rollback() {
    let left = |queries: &str| {
        let text = format!(
            r#"{{
                "op": "tx_execute",
                "query_version": 5,
                "db": "app",
                "tx_handle": 1,
                "batch": {{"id": 1, "queries": {queries}}}
            }}"#
        );
        let (_, request) = parse_with_draft(text.as_bytes()).unwrap_or_else(|e| panic!("{e}"));
        left_when_ended(&request)
    };
    let records = r#"{
        "add": {"insert_into": "users", "values": [{"n": 1}]},
        "all": {"from": "users"}
    }"#;
    assert_eq!(left(records), Outcome::NotApplied);
    let nested = r#"{
        "inner": {
            "batch": {
                "id": 1,
                "queries": {"new": {"create_table": "orders", "repo": "main"}}
            }
        }
    }"#;
    assert_eq!(left(nested), Outcome::Unknown);
}
