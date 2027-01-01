//! Replies that do not reach their caller: what was done, and where that is told.

use shamir_transport_jack::mcp_jack::client::ClientError;

use super::support::{details, rows, until, JackServer, Parked};

/// The agent waits no longer, its write goes on. Whether it was done is in the
/// audit log and in the data, nowhere else.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_write_goes_on_without_its_caller_and_is_told_in_the_audit_log() {
    let server = JackServer::start("jack: given up", &["notes"]).await;
    let (operator, root) = (&server.operator, &server.root);
    let (agent, kid) = server.agent("agent").await;
    let Parked { holder, waiting } = Parked::start(&server, &agent).await;

    agent.hang_up();
    let answer = waiting.await.expect("the call");
    assert!(matches!(answer, Err(ClientError::Client(_))), "{answer:?}");
    assert!(operator.audited("jack_reply_lost").await.is_empty());
    server.guard.mark("the agent is gone");
    root.roll_back(holder).await;

    let record = until("the record of the lost reply", || async {
        operator.audited("jack_reply_lost").await.pop()
    })
    .await;
    assert_eq!(
        (
            record.user.as_str(),
            record.transport.as_str(),
            record.result.as_str()
        ),
        ("agent", "jack", "lost")
    );
    let told = details(&record);
    assert_eq!(told["kid"], kid, "{told}");
    assert_eq!(told["operation"], "execute", "{told}");
    assert_eq!(told["outcome"], "applied", "{told}");
    assert_eq!(Parked::text(root).await, "waited");
    assert_eq!(operator.requests_ended("lost").await, 1);

    server.stop().await;
}

/// The write is done and its reply does not fit. The caller is told both, with
/// the number the audit log has for the request.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reply_over_the_limit_says_what_was_done() {
    let settings = ["max_reply_bytes: 2048"];
    let server = JackServer::start_with("jack: reply too large", &["notes"], &settings).await;
    let (operator, root) = (&server.operator, &server.root);
    let text = "x".repeat(4096);
    let reply = root
        .try_batch(
            "app",
            &format!(
                r#"{{
                    "add": {{"insert_into": "notes", "values": [{{"id": 1, "text": "{text}"}}]}},
                    "back": {{"from": "notes", "after": ["add"]}}
                }}"#
            ),
        )
        .await;
    assert_eq!(reply["kind"], "error", "{reply}");
    assert_eq!(reply["code"], "result_too_large", "{reply}");
    assert_eq!(reply["outcome"], "applied", "{reply}");
    assert_eq!(reply["retryable"], false, "{reply}");
    let request_id = reply["request_id"].as_u64().expect("a number");

    // Less at once can be read.
    let read = root
        .batch(
            r#"{
                "ids": {
                    "from": "notes",
                    "select": {"items": [{"type": "field", "path": ["id"]}]}
                }
            }"#,
        )
        .await;
    assert_eq!(rows(&read, "ids").len(), 1, "{read}");
    assert_eq!(rows(&read, "ids")[0]["id"], 1, "{read}");

    let record = until("the record of the reply that was not shown", || async {
        operator.audited("jack_reply_lost").await.pop()
    })
    .await;
    assert_eq!(record.result, "not_shown");
    let told = details(&record);
    assert_eq!(told["request_id"], request_id, "{told}");
    assert_eq!(told["outcome"], "applied", "{told}");
    assert_eq!(operator.requests_ended("not_shown").await, 1);

    server.stop().await;
}
