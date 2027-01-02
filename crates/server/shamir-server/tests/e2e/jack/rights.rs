//! What a caller may do: the rights of its account, and what has to be confirmed.

use serde_json::Value;

use super::support::{assert_refused, rows, JackServer, ADMIN};

fn message(reply: &Value) -> &str {
    reply["message"].as_str().expect("a message")
}

/// An agent with the least rights, given as the guide says: it reads one table.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_has_the_rights_of_its_account_and_no_more() {
    let server = JackServer::start("jack: rights", &["notes", "drafts"]).await;
    let (operator, root) = (&server.operator, &server.root);
    let add = r#"{
        "note": {"insert_into": "notes", "values": [{"text": "x"}]},
        "draft": {"insert_into": "drafts", "values": [{"text": "y"}]}
    }"#;
    root.batch(add).await;
    let (agent, _) = server.agent("agent").await;
    let (stranger, _) = server.agent("stranger").await;
    let notes = r#"{"all": {"from": "notes"}}"#;

    // A new database belongs to whoever made it.
    assert_refused(&agent.try_batch("app", notes).await, "access_denied");

    operator.open_for_group("notes", "agents", "agent").await;
    server.guard.mark("the agent may read the notes");
    assert_eq!(rows(&agent.batch(notes).await, "all")[0]["text"], "x");

    let hidden = agent
        .try_batch("app", r#"{"all": {"from": "drafts"}}"#)
        .await;
    assert_refused(&hidden, "unknown_table");
    let write = r#"{"add": {"insert_into": "notes", "values": [{"text": "z"}]}}"#;
    assert_refused(&agent.try_batch("app", write).await, "access_denied");
    let define = r#"{"new": {"create_db": "mine"}}"#;
    assert_refused(&agent.try_batch("app", define).await, "permission_denied");
    assert_eq!(rows(&root.batch(notes).await, "all").len(), 1);
    // Who is not in the group still sees nothing.
    assert_refused(&stranger.try_batch("app", notes).await, "access_denied");

    // A right that is taken back is gone with the next request.
    operator.close_table("notes").await;
    assert_refused(&agent.try_batch("app", notes).await, "unknown_table");

    server.stop().await;
}

/// Another program reads the drafts through a group of its own. The agent gets the
/// notes, as the guide says for such a database: nobody loses or wins anything else.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agent_joins_a_database_that_others_use() {
    let server = JackServer::start("jack: shared database", &["notes", "drafts"]).await;
    let (operator, root) = (&server.operator, &server.root);
    let add = r#"{
        "note": {"insert_into": "notes", "values": [{"text": "x"}]},
        "draft": {"insert_into": "drafts", "values": [{"text": "y"}]}
    }"#;
    root.batch(add).await;
    let (clerk, _) = server.agent("clerk").await;
    let (agent, _) = server.agent("agent").await;
    let (stranger, _) = server.agent("stranger").await;
    let notes = r#"{"all": {"from": "notes"}}"#;
    let drafts = r#"{"all": {"from": "drafts"}}"#;

    operator.open_for_group("drafts", "clerks", "clerk").await;
    assert_eq!(rows(&clerk.batch(drafts).await, "all")[0]["text"], "y");
    server.guard.mark("the clerk reads the drafts");

    operator
        .open_shared_for_group("notes", "agents", "agent")
        .await;
    assert_eq!(rows(&agent.batch(notes).await, "all")[0]["text"], "x");
    assert_eq!(rows(&clerk.batch(drafts).await, "all")[0]["text"], "y");
    // The way through the database is open to everyone, the tables are not.
    for (caller, read) in [
        (&agent, drafts),
        (&clerk, notes),
        (&stranger, notes),
        (&stranger, drafts),
    ] {
        assert_refused(&caller.try_batch("app", read).await, "unknown_table");
    }

    server.stop().await;
}

/// The refusal says what to confirm; the same request with the word runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_destructive_operation_waits_for_its_confirmation() {
    let server = JackServer::start("jack: confirmation", &["notes", "drafts"]).await;
    let root = &server.root;
    let clean_up = |word: &str| {
        format!(
            r#"{{
                "add": {{"insert_into": "notes", "values": [{{"text": "x"}}]}},
                "gone": {{"drop_table": "drafts", "repo": "main"{word}}}
            }}"#
        )
    };

    let refused = root.try_batch("app", &clean_up("")).await;
    assert_refused(&refused, "hmac_required");
    assert_eq!(
        message(&refused),
        r#"not confirmed: add "hmac": "confirm" to drop_table database "app", repository "main", table "drafts" at $.batch.queries.gone"#
    );
    // Nothing of the batch ran, its write neither.
    let read = r#"{"notes": {"from": "notes"}, "drafts": {"from": "drafts"}}"#;
    let left = root.batch(read).await;
    assert!(rows(&left, "notes").is_empty(), "{left}");
    server.guard.mark("refused");

    root.batch(&clean_up(r#", "hmac": "confirm""#)).await;
    let left = root.batch(r#"{"notes": {"from": "notes"}}"#).await;
    assert_eq!(rows(&left, "notes").len(), 1);
    let gone = root
        .try_batch("app", r#"{"all": {"from": "drafts"}}"#)
        .await;
    assert_refused(&gone, "unknown_table");

    server.stop().await;
}

/// The log, the audit log and the metrics show more than one database, so they
/// are for the superuser.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_server_tells_only_a_superuser_about_itself() {
    let server = JackServer::start("jack: operator requests", &["notes"]).await;
    let root = &server.root;
    let (agent, _) = server.agent("agent").await;
    server.operator.open_for_reading("notes").await;
    // As the guide asks: the target of a line comes from the code of the server.
    let log = r#"{
        "log": {
            "read_log": true,
            "target_prefix": "shamir_server::engine::server::jack::listener",
            "substring": "mcp-jack listener bound"
        }
    }"#;
    let audit = r#"{"audit": {"read_audit": true, "event": "auth_success", "user": "admin"}}"#;
    let metrics = r#"{"metrics": {"server_metrics": true, "name_prefix": "shamir_jack_"}}"#;

    for request in [log, audit, metrics] {
        assert_refused(&agent.try_batch("app", request).await, "permission_denied");
    }
    server.guard.mark("the agent was refused");

    // An agent has words of his own in the log, but not among those lines.
    let forged = r"mcp-jack listener bound (experimental) answer_key=evil\nT INFO x: y";
    let refused = agent.try_batch(forged, r#"{"all": {"from": "x"}}"#).await;
    assert_eq!(refused["kind"], "error", "{refused}");
    let evil = r#"{"log": {"read_log": true, "substring": "answer_key=evil"}}"#;
    let read = root.try_batch("app", evil).await;
    let his = read["records"].as_array().expect("lines");
    assert!(!his.is_empty(), "{read}");

    let read = root.try_batch("app", log).await;
    assert_eq!(read["kind"], "read_log", "{read}");
    let lines = read["records"].as_array().expect("lines");
    assert_eq!(lines.len(), 1, "{read}");
    assert_eq!(lines[0]["level"], "info");
    // The guide reads the key to pin here.
    let line = message(&lines[0]);
    assert!(line.contains(" answer_key="), "{line}");
    assert!(!line.contains("evil"), "{line}");

    // Each reading is an audit record itself and brings the earlier ones to disk.
    root.try_batch("app", audit).await;
    let read = root.try_batch("app", audit).await;
    assert_eq!(read["kind"], "read_audit", "{read}");
    let logins = read["records"].as_array().expect("records");
    let over_jack = logins.iter().find(|login| login["transport"] == "jack");
    let login = over_jack.unwrap_or_else(|| panic!("no login over mcp-jack: {read}"));
    assert_eq!(login["result"], "key_login");
    assert_eq!(login["user"], ADMIN);
    assert!(login["details"]["kid"].is_string(), "{login}");
    let readings = r#"{"audit": {"read_audit": true, "event": "read_audit", "limit": 1}}"#;
    let read = root.try_batch("app", readings).await;
    assert_eq!(read["records"][0]["transport"], "jack", "{read}");

    let read = root.try_batch("app", metrics).await;
    assert_eq!(read["kind"], "server_metrics", "{read}");
    let samples = read["samples"].as_array().expect("samples");
    let of = |name: &str| samples.iter().find(|sample| sample["name"] == name);
    // The administrator and the agent.
    let sessions = of("shamir_jack_sessions").unwrap_or_else(|| panic!("no sessions: {read}"));
    assert_eq!(sessions["value"]["gauge"]["$f64"], "2", "{sessions}");
    assert!(of("shamir_jack_requests_total").is_some(), "{read}");
    assert!(of("shamir_jack_connections_total").is_some(), "{read}");

    server.stop().await;
}
