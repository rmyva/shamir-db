//! Who asks and who answers: the login key names the account, and the key of the
//! answers names the server.

use shamir_connect::common::crypto::Ed25519Keypair;
use shamir_transport_jack::mcp_jack::client::ClientError;
use shamir_transport_jack::mcp_jack::error::codes::UNKNOWN_SERVER_KEY;

use super::support::{details, rows, seed_of, until, Caller, JackServer, ADMIN};

const PING: &str = r#"{"op": "ping"}"#;

const ALL: &str = r#"{"all": {"from": "notes"}}"#;

const ADD: &str = r#"{"add": {"insert_into": "notes", "values": [{"text": "x"}]}}"#;

const INSERT: &str = r#"{
    "op": "execute",
    "query_version": 5,
    "db": "app",
    "batch": {
        "id": 1,
        "queries": {"add": {"insert_into": "notes", "values": [{"text": "x"}]}}
    }
}"#;

async fn notes(caller: &Caller) -> usize {
    rows(&caller.batch(ALL).await, "all").len()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_keys_of_one_user_work_side_by_side() {
    let server = JackServer::start("jack: two keys", &["notes"]).await;
    server.operator.open_for_writing("notes").await;
    let (first, first_kid) = server.agent("agent").await;
    let second_seed = seed_of("the second key");
    let second_kid = server.operator.enroll("agent", second_seed).await;
    let second = server.caller(second_seed);

    // A key has one transaction at a time, a user one for each key.
    let of_first = first.begin("snapshot").await;
    let of_second = second.begin("snapshot").await;
    first.step(of_first, ADD).await;
    second.step(of_second, ADD).await;
    server.guard.mark("both have a transaction");
    let refused = second.commit(of_first).await;
    assert_eq!(refused["code"], "access_denied", "{refused}");
    for (caller, handle) in [(&first, of_first), (&second, of_second)] {
        let reply = caller.commit(handle).await;
        assert_eq!(reply["transaction"]["status"], "committed", "{reply}");
    }
    assert_eq!(notes(&first).await, 2);

    // Each key has a session of its own, and the audit log tells them apart.
    let logins = until("the logins of both keys in the audit log", || async {
        let mut logins = server.operator.audited("auth_success").await;
        logins.retain(|login| login.user == "agent");
        (logins.len() == 2).then_some(logins)
    })
    .await;
    assert_ne!(logins[0].session_id_prefix, logins[1].session_id_prefix);
    let mut kids = Vec::new();
    for login in &logins {
        assert_eq!(
            (login.transport.as_str(), login.result.as_str()),
            ("jack", "key_login")
        );
        kids.push(details(login)["kid"].as_str().expect("a kid").to_owned());
    }
    kids.sort();
    let mut expected = [first_kid, second_kid];
    expected.sort();
    assert_eq!(kids, expected);

    server.stop().await;
}

/// The key is taken away while it has a transaction and a cursor open.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_revoked_key_loses_what_it_has_open_and_no_other_key_does() {
    let server = JackServer::start("jack: revoked key", &["notes"]).await;
    let operator = &server.operator;
    operator.open_for_writing("notes").await;
    server.root.batch(ADD).await;
    server.root.batch(ADD).await;
    let (agent, kid) = server.agent("agent").await;
    let other_seed = seed_of("the other key");
    operator.enroll("agent", other_seed).await;
    let other = server.caller(other_seed);

    let handle = agent.begin("snapshot").await;
    agent.step(handle, ADD).await;
    let page = agent
        .ask(
            r#"{
                "op": "create_cursor",
                "query_version": 5,
                "db": "app",
                "query": {"from": "notes"},
                "page_size": 1
            }"#,
        )
        .await;
    assert_eq!(page["has_more"], true, "{page}");
    let of_other = other.begin("snapshot").await;
    other.step(of_other, ADD).await;
    assert_eq!(operator.held_by("agent").await, 3);
    server.guard.mark("the key has a transaction and a cursor");

    operator.revoke("agent", &kid).await;
    match agent.try_ask(PING).await {
        Err(ClientError::Unauthenticated(_)) => {}
        other => panic!("the revoked key was not refused: {other:?}"),
    }
    until("the end of what the revoked key had open", || async {
        (operator.held_by("agent").await == 1).then_some(())
    })
    .await;
    let reply = other.commit(of_other).await;
    assert_eq!(reply["transaction"]["status"], "committed", "{reply}");
    // The two of the administrator and the one of the other key.
    assert_eq!(notes(&other).await, 3);

    server.stop().await;
}

/// The caller finds out by the first answer, before his request is sent.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_server_with_another_key_gets_no_request() {
    let server = JackServer::start("jack: wrong server key", &["notes"]).await;
    let (agent, _) = server.agent("agent").await;
    assert_eq!(agent.ask(PING).await["kind"], "pong");

    let another_server = Ed25519Keypair::from_seed(&seed_of("another server"));
    let misled = server.caller_who_pins(seed_of(ADMIN), another_server.public_bytes());
    match misled.try_ask(INSERT).await {
        Err(ClientError::Protocol(error)) => assert_eq!(error.code, UNKNOWN_SERVER_KEY),
        other => panic!("the answers of another key were believed: {other:?}"),
    }
    assert_eq!(notes(&server.root).await, 0);

    server.stop().await;
}
