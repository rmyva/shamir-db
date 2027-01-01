//! Reading, writing and defining over mcp-jack: names in, names out.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use futures_util::FutureExt as _;
use serde_json::json;
use shamir_db::access::{principal64, Actor};
use shamir_query_named::server::{parse_with_draft, render, Ids, Names};
use shamir_query_named::Outcome;
use shamir_query_types::wire::preflight::encode_reply;
use shamir_query_types::wire::{DbResponse, WireFault, WireFaultCode};
use shamir_types::access::{ResourceMeta, ResourcePath};

use super::super::support::{assert_not_applied, replace_main, rows, JackClient, JackServer};
use crate::engine::server::jack::request::may_repeat;

const ADA: &str = r#"{
    "ada": {
        "insert_into": "users",
        "values": [{"name": "Ada", "age": 37}]
    }
}"#;

const ALL: &str = r#"{"all": {"from": "users"}}"#;

#[tokio::test]
async fn a_write_brings_its_field_names_and_a_read_shows_them() {
    let server = JackServer::start().await;
    let alice = server.caller("alice", false).await;

    let reply = alice.batch(ADA).await;
    assert_eq!(reply["kind"], "batch", "{reply}");
    let reply = alice.batch(ALL).await;
    let ada = &rows(&reply, "all")[0];
    assert_eq!((&ada["name"], &ada["age"]), (&json!("Ada"), &json!(37)));
    assert!(ada["_id"].is_string(), "{reply}");

    server.stop().await;
}

#[tokio::test]
async fn a_read_of_an_unknown_name_matches_nothing_and_registers_nothing() {
    let server = JackServer::start().await;
    let alice = server.caller("alice", false).await;
    alice.batch(ADA).await;

    let reply = alice
        .batch(
            r#"{
                "none": {
                    "from": "users",
                    "where": {"op": "eq", "field": ["never_written"], "value": 1}
                }
            }"#,
        )
        .await;
    assert!(rows(&reply, "none").is_empty(), "{reply}");
    assert_eq!(
        server.registered(&["name", "never_written"]).await,
        ["name"]
    );

    server.stop().await;
}

#[tokio::test]
async fn more_new_names_than_one_registration_takes_are_registered_in_parts() {
    let server = JackServer::start().await;
    let alice = server.caller("alice", false).await;
    let fields: Vec<String> = (0..300).map(|n| format!(r#""field_{n}": {n}"#)).collect();
    let insert = format!(
        r#"{{"wide": {{"insert_into": "users", "values": [{{{}}}]}}}}"#,
        fields.join(", ")
    );

    let reply = alice.batch(&insert).await;
    assert_eq!(reply["kind"], "batch", "{reply}");
    let reply = alice.batch(ALL).await;
    let row = &rows(&reply, "all")[0];
    assert_eq!(
        (&row["field_0"], &row["field_299"]),
        (&json!(0), &json!(299))
    );

    server.stop().await;
}

#[tokio::test]
async fn a_superuser_creates_a_table_and_uses_it() {
    let server = JackServer::start().await;
    let root = server.caller("root", true).await;

    let reply = root
        .batch(r#"{"new": {"create_table": "orders", "repo": "main"}}"#)
        .await;
    assert_eq!(reply["kind"], "batch", "{reply}");
    let reply = root
        .batch(r#"{"one": {"insert_into": "orders", "values": [{"total": 9}]}}"#)
        .await;
    assert_eq!(reply["kind"], "batch", "{reply}");
    let reply = root.batch(r#"{"all": {"from": "orders"}}"#).await;
    assert_eq!(rows(&reply, "all")[0]["total"], 9);

    server.stop().await;
}

/// Two accounts, one table: what one may do is no right of the other.
#[tokio::test]
async fn each_caller_has_the_rights_of_its_own_account() {
    let server = JackServer::start().await;
    let alice = server.caller("alice", false).await;
    let bob = server.caller("bob", false).await;
    alice.batch(ADA).await;
    // Alice owns the table alone, and nobody else may touch it.
    let private = ResourceMeta {
        owner: Actor::User(principal64(user_id(&server, "alice"))),
        group: None,
        mode: 0o700,
    };
    let users = ResourcePath::table("app", "main", "users");
    server.set_mode(&users, &private).await;

    assert_eq!(rows(&alice.batch(ALL).await, "all").len(), 1);
    let refused = bob.batch(ALL).await;
    assert_eq!(refused["kind"], "error", "{refused}");

    // A write that is refused leaves none of its new names behind.
    let refused = bob
        .batch(r#"{"no": {"insert_into": "users", "values": [{"bobs_field": 1}]}}"#)
        .await;
    assert_eq!(refused["kind"], "error", "{refused}");
    assert_eq!(refused["code"], "access_denied", "{refused}");
    assert_eq!(refused["outcome"], "not_applied", "{refused}");
    assert!(server.registered(&["bobs_field"]).await.is_empty());

    server.stop().await;
}

/// A refusal known before the names are needed costs no name.
#[tokio::test]
async fn an_operation_only_a_superuser_may_run_registers_no_name() {
    let server = JackServer::start().await;
    let alice = server.caller("alice", false).await;
    let reply = alice
        .batch(
            r#"{
                "one": {"insert_into": "users", "values": [{"wasted_name": 1}]},
                "two": {"create_db": "mine"}
            }"#,
        )
        .await;
    assert_eq!(reply["kind"], "error", "{reply}");
    assert_eq!(reply["code"], "permission_denied", "{reply}");
    assert!(server.registered(&["wasted_name"]).await.is_empty());
    server.stop().await;
}

/// Transactions end by themselves after half a minute, so this is common.
#[tokio::test]
async fn a_step_of_a_transaction_that_is_over_registers_no_name() {
    let server = JackServer::start().await;
    let alice = server.caller("alice", false).await;
    let step = r#"{"add": {"insert_into": "users", "values": [{"wasted_name": 1}]}}"#;
    let reply = alice.ask(&step_of(4711, step)).await;
    assert_eq!(reply["code"], "tx_not_found", "{reply}");
    assert!(server.registered(&["wasted_name"]).await.is_empty());
    server.stop().await;
}

/// The refusal ends the transaction, as the server does it for every transport.
#[tokio::test]
async fn a_step_for_another_repository_registers_no_name() {
    let server = JackServer::start().await;
    let alice = server.caller("alice", false).await;
    let handle = begin(&alice).await;
    let step = r#"{"add": {"insert_into": ["second", "users"], "values": [{"wasted_name": 1}]}}"#;
    let reply = alice.ask(&step_of(handle, step)).await;
    assert_eq!(reply["code"], "tx_wrong_repo", "{reply}");
    assert_eq!(reply["outcome"], "not_applied", "{reply}");
    assert!(server
        .registered_in("second", &["wasted_name"])
        .await
        .is_empty());
    assert!(server.services.handler.tx_registry().is_empty());
    server.stop().await;
}

/// The first step staged a row and was refused then, so the transaction can only
/// be rolled back.
#[tokio::test]
async fn a_step_after_a_refused_one_registers_no_name() {
    let server = JackServer::start().await;
    let root = server.caller("root", true).await;
    let alice = server.caller("alice", false).await;
    let reply = root
        .batch(
            r#"{
                "index": {
                    "create_index": "one_n",
                    "table": "notes",
                    "fields": [["n"]],
                    "unique": true,
                    "repo": "main"
                }
            }"#,
        )
        .await;
    assert_eq!(reply["kind"], "batch", "{reply}");
    let handle = begin(&alice).await;
    let twice = r#"{
        "add": {"insert_into": "users", "values": [{"n": 1}]},
        "twice": {"insert_into": "notes", "values": [{"n": 1}, {"n": 1}], "after": ["add"]}
    }"#;
    let reply = alice.ask(&step_of(handle, twice)).await;
    assert_eq!(reply["code"], "unique_violation", "{reply}");

    let next = r#"{"add": {"insert_into": "users", "values": [{"wasted_name": 1}]}}"#;
    let reply = alice.ask(&step_of(handle, next)).await;
    assert_eq!(reply["code"], "tx_rollback_only", "{reply}");
    assert_eq!(reply["outcome"], "not_applied", "{reply}");
    assert!(server.registered(&["wasted_name"]).await.is_empty());
    // It is the caller's to end.
    assert_eq!(server.services.handler.tx_registry().len(), 1);
    server.stop().await;
}

/// The rules of the form come before the names too.
#[tokio::test]
async fn a_batch_of_a_wrong_form_registers_no_name() {
    let server = JackServer::start().await;
    let root = server.caller("root", true).await;
    let reply = root
        .batch(
            r#"{
                "add": {"insert_into": "users", "values": [{"wasted_name": 1}]},
                "stop": {"cancel_tx": 4711}
            }"#,
        )
        .await;
    assert_eq!(reply["code"], "invalid_request", "{reply}");
    assert!(server.registered(&["wasted_name"]).await.is_empty());
    server.stop().await;
}

#[tokio::test]
async fn a_repository_that_is_not_there_is_named_in_the_refusal() {
    let server = JackServer::start().await;
    let alice = server.caller("alice", false).await;
    let reply = alice
        .batch(r#"{"one": {"insert_into": ["gone", "t"], "values": [{"n": 1}]}}"#)
        .await;
    assert_not_applied(&reply, "unknown_repo");
    assert!(
        reply["message"].as_str().unwrap().contains("gone"),
        "{reply}"
    );
    server.stop().await;
}

/// The repository is replaced between the look-up of the names and the
/// handler. Nothing ran, so the request is encoded again and runs once.
#[tokio::test]
async fn a_dictionary_that_moved_is_read_again_once() {
    let server = JackServer::start().await;
    let root = server.caller("root", true).await;
    root.batch(ADA).await;

    let given = Arc::new(AtomicUsize::new(0));
    let (shamir, count) = (Arc::clone(&server.shamir), Arc::clone(&given));
    server.services.seams.before_handler.set(move || {
        let shamir = Arc::clone(&shamir);
        let first = count.fetch_add(1, Ordering::SeqCst) == 0;
        async move {
            if first {
                replace_main(&shamir).await;
            }
        }
        .boxed()
    });

    let reply = root.batch(ADA).await;
    assert_eq!(reply["kind"], "batch", "{reply}");
    assert_eq!(given.load(Ordering::SeqCst), 2);
    // The new repository holds the row once.
    let reply = root.batch(ALL).await;
    assert_eq!(rows(&reply, "all").len(), 1, "{reply}");
    assert_eq!(rows(&reply, "all")[0]["name"], "Ada");

    server.stop().await;
}

/// A repository that is replaced each time ends in a refusal. The same request
/// can succeed later: the listener reads the dictionary for each one anew.
#[tokio::test]
async fn a_dictionary_that_keeps_moving_is_not_tried_a_third_time() {
    let server = JackServer::start().await;
    let root = server.caller("root", true).await;
    root.batch(ADA).await;

    let given = Arc::new(AtomicUsize::new(0));
    let (shamir, count) = (Arc::clone(&server.shamir), Arc::clone(&given));
    server.services.seams.before_handler.set(move || {
        count.fetch_add(1, Ordering::SeqCst);
        let shamir = Arc::clone(&shamir);
        async move { replace_main(&shamir).await }.boxed()
    });

    let reply = root.batch(ALL).await;
    assert_not_applied(&reply, "dictionary_mismatch");
    assert_eq!(reply["retryable"], true, "{reply}");
    assert_eq!(given.load(Ordering::SeqCst), 2);

    server.stop().await;
}

/// A function can have written before its own request found a dictionary that
/// moved, and its code is the same. So the server runs a batch with a call at
/// most once. Here the fence of the batch refused it, and the refusal says so.
#[tokio::test]
async fn a_batch_with_a_call_is_never_sent_twice() {
    let server = JackServer::start().await;
    let root = server.caller("root", true).await;
    root.batch(ADA).await;

    let given = Arc::new(AtomicUsize::new(0));
    let (shamir, count) = (Arc::clone(&server.shamir), Arc::clone(&given));
    server.services.seams.before_handler.set(move || {
        count.fetch_add(1, Ordering::SeqCst);
        let shamir = Arc::clone(&shamir);
        async move { replace_main(&shamir).await }.boxed()
    });
    let reply = root
        .batch(
            r#"{
                "add": {"insert_into": "users", "values": [{"name": "Ada"}]},
                "report": {"call": "report", "params": [], "after": ["add"]}
            }"#,
        )
        .await;
    assert_eq!(reply["code"], "dictionary_mismatch", "{reply}");
    assert_eq!(reply["fault"]["repo"], "main", "{reply}");
    assert_eq!(reply["outcome"], "not_applied", "{reply}");
    assert_eq!(given.load(Ordering::SeqCst), 1);
    server.stop().await;
}

/// Only what cannot have run anything yet may be sent again.
#[test]
fn only_plain_reads_and_writes_are_sent_again() {
    let batch = |op: &str, handle: &str, queries: &str| {
        format!(
            r#"{{
                "op": "{op}",
                "query_version": 5,
                "db": "app"{handle},
                "batch": {{"id": 1, "queries": {queries}}}
            }}"#
        )
    };
    // The rule of the replies is told beside: what is sent again they call "not
    // applied" for this code, and whatever has a call they do not.
    let fault = Box::new(WireFault::code(WireFaultCode::DictionaryMismatch));
    let refusal = encode_reply(&DbResponse::Error { fault }).expect("encode");
    let repeats = |text: String| {
        let (named, request) = parse_with_draft(text.as_bytes()).unwrap_or_else(|e| panic!("{e}"));
        let plan = named.reply_plan(&Names::new());
        let outcome = render(&plan, &refusal, &Ids::new(), 1024).outcome;
        let repeats = may_repeat(&request);
        let has_call = text.contains(r#""call""#);
        assert!(!repeats || outcome == Outcome::NotApplied, "{text}");
        assert!(!has_call || outcome == Outcome::Unknown, "{text}");
        repeats
    };
    let plain = r#"{
        "add": {"insert_into": "users", "values": [{"n": 1}]},
        "all": {"from": "users"}
    }"#;
    assert!(repeats(batch("execute", "", plain)));
    // The repository of a transaction is gone with its dictionary.
    assert!(!repeats(batch("tx_execute", r#", "tx_handle": 1"#, plain)));

    let call = r#"{"call": "report", "params": []}"#;
    let nested = format!(r#"{{"batch": {{"id": 1, "queries": {{"one": {call}}}}}}}"#);
    let harmless = r#"{"batch": {"id": 1, "queries": {"all": {"from": "users"}}}}"#;
    let define = r#"{"create_table": "orders", "repo": "main"}"#;
    for other in [call, &nested, harmless, define] {
        let queries = format!(r#"{{"all": {{"from": "users"}}, "other": {other}}}"#);
        assert!(!repeats(batch("execute", "", &queries)), "{other}");
    }
}

async fn begin(client: &JackClient) -> u64 {
    let begun = client
        .ask(r#"{"op": "tx_begin", "query_version": 5, "db": "app", "repo": "main"}"#)
        .await;
    begun["tx_handle"].as_u64().expect("a small handle")
}

fn step_of(handle: u64, queries: &str) -> String {
    format!(
        r#"{{
            "op": "tx_execute",
            "query_version": 5,
            "db": "app",
            "tx_handle": {handle},
            "batch": {{"id": 1, "queries": {queries}}}
        }}"#
    )
}

fn user_id(server: &JackServer, name: &str) -> [u8; 16] {
    let users = server.services.user_dir.list_all().expect("list accounts");
    users
        .into_iter()
        .find(|(_, state)| state.username == name)
        .expect("account")
        .1
        .user_id
}
