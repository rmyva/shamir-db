//! The end of the server program and its next start over the same files.

use shamir_transport_jack::mcp_jack::client::ClientError;

use super::support::{details, seed_of, JackServer, Parked};

/// A transaction is open and a write waits for it when the server is stopped. On
/// Unix this is an orderly stop, on Windows the end of a crash: what is left on
/// the disk has to be right after both.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_with_requests_at_work_keeps_what_was_committed_and_nothing_else() {
    let server = JackServer::start("jack: stop", &["notes"]).await;
    let (agent, _) = server.agent("agent").await;
    let Parked { waiting, .. } = Parked::start(&server, &agent).await;

    let stopped = server.stop().await;
    let answer = waiting.await.expect("the call");
    match answer {
        // The connection was cut: he does not know, and nobody pretends to.
        Err(ClientError::Client(_)) => {}
        // Or the write was cancelled in time to say so.
        Ok(reply) if reply["kind"] == "error" => {}
        other => panic!("told as done: {other:?}"),
    }

    let server = stopped.start().await;
    let root = &server.root;
    // The transaction went with the server. The caller was told nothing of the
    // write, so both of its ends are right.
    let text = Parked::text(root).await;
    assert!(["before", "waited"].contains(&text.as_str()), "{text}");
    if cfg!(unix) {
        let mut lost = server.operator.audited("jack_reply_lost").await;
        let record = lost.pop().expect("a record of the write that was cut");
        assert_eq!(record.user, "agent");
        assert_eq!(details(&record)["outcome"], "unknown");
    }
    server.guard.mark("the data is right");

    // The login keys are still enrolled, and nothing of the session is left.
    let agent = server.caller(seed_of("agent"));
    let handle = agent.begin("snapshot").await;
    agent
        .step(
            handle,
            r#"{"add": {"insert_into": "notes", "values": [{"id": 2, "text": "after"}]}}"#,
        )
        .await;
    let reply = agent.commit(handle).await;
    assert_eq!(reply["transaction"]["status"], "committed", "{reply}");

    server.stop().await;
}
