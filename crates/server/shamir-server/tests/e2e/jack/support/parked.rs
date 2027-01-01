//! A write that is under way for as long as a test wants.

use serde_json::Value;
use shamir_transport_jack::mcp_jack::client::ClientError;
use tokio::task::JoinHandle;

use super::program::until;
use super::{rows, Caller, JackServer};

/// The one row of `notes`.
const ROW: &str = r#"{
    "row": {"from": "notes", "where": {"op": "eq", "field": "id", "value": 1}}
}"#;

fn rewrite(text: &str) -> String {
    format!(
        r#"{{
            "write": {{
                "update": "notes",
                "where": {{"op": "eq", "field": "id", "value": 1}},
                "set": {{"text": "{text}"}}
            }}
        }}"#
    )
}

/// The write of an agent stands at a row that a transaction of the administrator
/// has locked. It ends only when that transaction does.
pub(in crate::jack) struct Parked {
    /// The transaction of the administrator.
    pub(in crate::jack) holder: u64,
    /// The call of the agent.
    pub(in crate::jack) waiting: JoinHandle<Result<Value, ClientError>>,
}

impl Parked {
    /// The row has the text `before`. The administrator writes `staged` and does
    /// not commit, the agent writes `waited`.
    pub(in crate::jack) async fn start(server: &JackServer, agent: &Caller) -> Self {
        let (operator, root) = (&server.operator, &server.root);
        operator.open_for_writing("notes").await;
        root.batch(r#"{"add": {"insert_into": "notes", "values": [{"id": 1, "text": "before"}]}}"#)
            .await;
        let holder = root.begin("pessimistic").await;
        root.step(holder, &rewrite("staged")).await;
        server.guard.mark("the row is locked");

        // Only pessimistic transactions wait for each other. As long as the server
        // allows (`max_execution_time_secs` of `Site`), not the 30 seconds of a
        // batch that says nothing.
        let write = format!(
            r#"{{
                "op": "execute",
                "query_version": 5,
                "db": "app",
                "batch": {{
                    "id": 1,
                    "transactional": true,
                    "isolation": "pessimistic",
                    "limits": {{"max_execution_time_secs": 120}},
                    "queries": {}
                }}
            }}"#,
            rewrite("waited")
        );
        let caller = agent.clone();
        let waiting = tokio::spawn(async move { caller.try_ask(&write).await });
        until(
            "the write of the agent to stand at the locked row",
            || async {
                assert!(!waiting.is_finished(), "the write did not wait");
                // Used, the transaction does not idle out.
                root.step(holder, ROW).await;
                operator.sees_waiting("agent").await.then_some(())
            },
        )
        .await;
        server.guard.mark("the write of the agent waits");
        Self { holder, waiting }
    }

    /// The text of the row now.
    pub(in crate::jack) async fn text(caller: &Caller) -> String {
        let read = caller.batch(ROW).await;
        let rows = rows(&read, "row");
        assert_eq!(rows.len(), 1, "{read}");
        rows[0]["text"].as_str().expect("a text").to_owned()
    }
}
