//! Defining, writing and reading by names. Every request is a connection of its
//! own; what it opens stays with the key.

use serde_json::{json, Value};

use super::support::{rows, Caller, JackServer};

/// Nobody has made a database, a repository or a table before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_administrator_defines_a_database_and_uses_it_by_names() {
    let server = JackServer::switch_on("jack: names", &[]).await;
    let root = &server.root;
    for (db, queries) in [
        ("default", r#"{"db": {"create_db": "app"}}"#),
        ("app", r#"{"repo": {"create_repo": "main"}}"#),
        (
            "app",
            r#"{
                "orders": {"create_table": "orders", "repo": "main"},
                "copies": {"create_table": "copies", "repo": "main"}
            }"#,
        ),
    ] {
        let reply = root.try_batch(db, queries).await;
        assert_eq!(reply["kind"], "batch", "{reply}");
    }
    server.guard.mark("defined");

    // Field names nobody has written yet, and an integer JSON readers would round.
    root.batch(
        r#"{
            "add": {
                "insert_into": "orders",
                "values": [
                    {"id": 1, "customer": {"name": "Ada"}, "total": {"$i64": "9007199254740993"}},
                    {"id": 2, "customer": {"name": "Bob"}, "total": 5},
                    {"id": 3, "customer": {"name": "Ada"}, "total": 0.5}
                ]
            }
        }"#,
    )
    .await;
    let read = root
        .batch(
            r#"{
                "ada": {
                    "from": "orders",
                    "where": {"op": "eq", "field": ["customer", "name"], "value": "Ada"},
                    "select": {
                        "items": [
                            {"type": "field", "path": ["id"]},
                            {"type": "field", "path": ["total"], "alias": "sum"}
                        ]
                    },
                    "order_by": {"items": [{"field": "id"}]}
                }
            }"#,
        )
        .await;
    // A row has its record id beside the columns that were asked for.
    let mut ada = rows(&read, "ada").clone();
    for row in &mut ada {
        let id = row.as_object_mut().and_then(|row| row.remove("_id"));
        assert!(id.is_some_and(|id| id.is_string()), "{read}");
    }
    assert_eq!(
        ada,
        [
            json!({"id": 1, "sum": {"$i64": "9007199254740993"}}),
            json!({"id": 3, "sum": 0.5}),
        ]
    );
    server.guard.mark("written and read");

    // One batch: a read, another that needs its result, a write that copies it.
    let done = root
        .batch(
            r#"{
                "first": {
                    "from": "orders",
                    "where": {"op": "eq", "field": "id", "value": 1}
                },
                "same_customer": {
                    "from": "orders",
                    "where": {
                        "op": "eq",
                        "field": ["customer", "name"],
                        "value": {"$query": "first", "path": "[0].customer.name"}
                    }
                },
                "copy": {
                    "insert_into": "copies",
                    "values": [{"total": {"$query": "first", "path": "[0].total"}}]
                }
            }"#,
        )
        .await;
    assert_eq!(rows(&done, "same_customer").len(), 2, "{done}");
    let copies = root.batch(r#"{"all": {"from": "copies"}}"#).await;
    let copies = rows(&copies, "all");
    assert_eq!(copies.len(), 1);
    assert_eq!(copies[0]["total"], json!({"$i64": "9007199254740993"}));

    server.stop().await;
}

async fn texts(caller: &Caller) -> Vec<Value> {
    let read = caller
        .batch(
            r#"{
                "all": {
                    "from": "notes",
                    "order_by": {"items": [{"field": "text"}]}
                }
            }"#,
        )
        .await;
    let rows = rows(&read, "all").iter();
    rows.map(|row| row["text"].clone()).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_transaction_runs_over_several_requests_and_can_be_rolled_back() {
    let server = JackServer::start("jack: transaction", &["notes"]).await;
    let root = &server.root;
    let add = |text: &str| {
        format!(r#"{{"add": {{"insert_into": "notes", "values": [{{"text": "{text}"}}]}}}}"#)
    };

    let handle = root.begin("snapshot").await;
    root.step(handle, &add("a")).await;
    root.step(handle, &add("b")).await;
    assert!(texts(root).await.is_empty(), "seen before the commit");
    let reply = root.commit(handle).await;
    assert_eq!(reply["transaction"]["status"], "committed", "{reply}");
    assert_eq!(texts(root).await, ["a", "b"]);
    server.guard.mark("committed");

    let handle = root.begin("snapshot").await;
    root.step(handle, &add("c")).await;
    root.roll_back(handle).await;
    // It could be the second try of a commit whose reply was lost.
    let reply = root.commit(handle).await;
    assert_eq!(reply["code"], "tx_not_found", "{reply}");
    assert_eq!(reply["outcome"], "unknown", "{reply}");
    assert_eq!(texts(root).await, ["a", "b"]);

    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cursor_gives_its_pages_to_one_request_after_another() {
    let server = JackServer::start("jack: cursor", &["notes"]).await;
    let root = &server.root;
    root.batch(
        r#"{
            "add": {
                "insert_into": "notes",
                "values": [
                    {"text": "a"}, {"text": "b"}, {"text": "c"}, {"text": "d"}, {"text": "e"}
                ]
            }
        }"#,
    )
    .await;
    let mut page = root
        .ask(
            r#"{
                "op": "create_cursor",
                "query_version": 5,
                "db": "app",
                "query": {
                    "from": "notes",
                    "select": {"items": [{"type": "field", "path": ["text"], "alias": "word"}]},
                    "order_by": {"items": [{"field": "text"}]}
                },
                "page_size": 2
            }"#,
        )
        .await;
    let cursor = page["cursor_id"].as_u64().expect("a cursor");
    // Not a part of what the cursor saw when it was opened.
    root.batch(r#"{"late": {"insert_into": "notes", "values": [{"text": "f"}]}}"#)
        .await;

    let mut words = Vec::new();
    let mut pages = 1;
    loop {
        assert_eq!(page["kind"], "cursor_page", "{page}");
        let records = page["page"]["records"].as_array().expect("records");
        words.extend(records.iter().map(|row| row["word"].clone()));
        if page["has_more"] == json!(false) {
            break;
        }
        page = root
            .ask(&format!(r#"{{"op": "fetch_next", "cursor_id": {cursor}}}"#))
            .await;
        pages += 1;
    }
    assert_eq!(words, ["a", "b", "c", "d", "e"]);
    assert_eq!(pages, 3);

    server.stop().await;
}
