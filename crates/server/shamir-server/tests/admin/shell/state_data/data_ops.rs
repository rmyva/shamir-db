//! `data query|insert|update|delete|upsert|apply|watch`, `changes` and `wait`
//! against a real server.

use std::time::Duration;

use serde_json::Value;

use super::harness::{DB_NAME, PLAIN_TABLE, REPO_NAME};
use super::interactive::{assert_human_field, InteractiveChild};
use super::parity::{asks_first, file, ok, ok_of, run, run_with_input, seeded};

fn names(data: &Value) -> Vec<String> {
    data["rows"]
        .as_array()
        .expect("rows")
        .iter()
        .map(|row| row["name"].as_str().unwrap_or_default().to_owned())
        .collect()
}

fn document(body: &str) -> String {
    format!("{{\"repo\": \"{REPO_NAME}\", \"table\": \"{PLAIN_TABLE}\"{body}}}")
}

#[test]
fn shell_writes_and_queries_rows() {
    let fixture = seeded("shell_writes_and_queries_rows");
    let dir = tempfile::tempdir().expect("documents");
    let insert = file(
        dir.path(),
        "insert.json",
        document(r#", "rows": [{"name": "ann", "age": 41}, {"name": "bob", "age": 12}]"#),
    );
    let inserted = ok(
        &fixture,
        &["data", "insert", DB_NAME, "--file", &insert, "--yes"],
    );
    assert_eq!(inserted["affected"], "2");

    let adults = document(r#", "where": {"gt": ["age", 18]}, "order": ["name"]"#);
    let adults_file = file(dir.path(), "adults.json", &adults);
    let found = ok(
        &fixture,
        &["data", "query", DB_NAME, "--file", &adults_file],
    );
    assert_eq!(names(&found), ["ann"]);
    assert_eq!(found["rows"][0]["age"], "41");

    // The point read learns the dictionary scope itself.
    let key = found["rows"][0]["_id"].as_str().expect("a record id");
    let read = ["data", "get", DB_NAME, REPO_NAME, PLAIN_TABLE, key];
    assert_eq!(ok(&fixture, &read)["name"], "ann");

    // The same document from standard input, after the password line.
    let command = ["data", "query", DB_NAME];
    let piped = run_with_input(&fixture, Some(&adults), &command);
    assert_eq!(names(&ok_of(&piped, &command)), ["ann"]);

    let all = file(dir.path(), "all.json", document(r#", "order": ["name"]"#));
    let paged = ok(
        &fixture,
        &["data", "query", DB_NAME, "--file", &all, "--page-size", "1"],
    );
    assert_eq!(names(&paged), ["ann", "bob"]);
    assert_eq!(paged["rows_truncated"], false);

    // Red before (#2839): the limit was dropped and both rows came.
    let limited = document(r#", "order": ["name"], "limit": 1"#);
    let limited = file(dir.path(), "limited.json", limited);
    let query = ["data", "query", DB_NAME, "--file", limited.as_str()];
    assert_eq!(names(&ok(&fixture, &query)), ["ann"]);
    let refused = run(&fixture, &[&query[..], &["--page-size", "1"]].concat());
    let record: Value = serde_json::from_slice(&refused.stdout).expect("one JSON record");
    assert_eq!(
        (&record["code"], refused.exit_code),
        (&Value::from("usage"), 1)
    );

    let update = file(
        dir.path(),
        "update.json",
        document(r#", "where": {"eq": ["name", "bob"]}, "set": {"age": 19}"#),
    );
    asks_first(&fixture, &["data", "update", DB_NAME, "--file", &update]);
    let updated = ok(
        &fixture,
        &["data", "update", DB_NAME, "--file", &update, "--yes"],
    );
    assert_eq!(updated["affected"], "1");

    let delete = file(
        dir.path(),
        "delete.json",
        document(r#", "where": {"eq": ["name", "ann"]}"#),
    );
    asks_first(&fixture, &["data", "delete", DB_NAME, "--file", &delete]);
    let deleted = ok(
        &fixture,
        &["data", "delete", DB_NAME, "--file", &delete, "--yes"],
    );
    assert_eq!(deleted["affected"], "1");

    let batch = file(
        dir.path(),
        "apply.json",
        format!(
            r#"{{
                "transaction": true,
                "ops": [
                    {{"insert": {}}},
                    {{"query": {}}}
                ]
            }}"#,
            document(r#", "rows": [{"name": "cara", "age": 30}]"#),
            document(r#", "order": ["name"]"#),
        ),
    );
    let applied = ok(
        &fixture,
        &["data", "apply", DB_NAME, "--file", &batch, "--yes"],
    );
    assert_eq!(applied["committed"], true);
    assert_eq!(names(&applied["results"][1]), ["bob", "cara"]);
}

#[test]
fn shell_upserts_watches_and_reads_the_journal() {
    let fixture = seeded("shell_upserts_watches_and_reads_the_journal");
    let dir = tempfile::tempdir().expect("documents");
    for age in [5, 6] {
        let upsert = file(
            dir.path(),
            "upsert.json",
            document(&format!(
                r#", "key": {{"name": "dana"}}, "value": {{"name": "dana", "age": {age}}}"#
            )),
        );
        asks_first(&fixture, &["data", "upsert", DB_NAME, "--file", &upsert]);
        let written = ok(
            &fixture,
            &["data", "upsert", DB_NAME, "--file", &upsert, "--yes"],
        );
        assert_eq!(written["affected"], "1");
    }
    let by_name = file(
        dir.path(),
        "by_name.json",
        document(r#", "where": {"eq": ["name", "dana"]}"#),
    );
    let found = ok(&fixture, &["data", "query", DB_NAME, "--file", &by_name]);
    assert_eq!(names(&found), ["dana"]);
    assert_eq!(found["rows"][0]["age"], "6");

    let watch = ["data", "watch", DB_NAME, REPO_NAME, PLAIN_TABLE];
    let bounds = ["--initial", "--events", "1", "--seconds", "20"];
    let watched = ok(&fixture, &[&watch[..], &bounds[..]].concat());
    assert_eq!(watched["changes"][0]["op"], "put");

    ok(&fixture, &["changes", REPO_NAME, "0"]);
    let waited = ok(&fixture, &["wait", REPO_NAME, "0"]);
    assert_eq!(waited["visibility"], "visible");
}

#[test]
fn shell_runs_an_interactive_transaction() {
    let fixture = seeded("shell_runs_an_interactive_transaction");
    let dir = tempfile::tempdir().expect("documents");
    let insert = file(
        dir.path(),
        "insert.json",
        document(r#", "rows": [{"name": "tess"}]"#),
    );
    let by_name = file(
        dir.path(),
        "by_name.json",
        document(r#", "where": {"eq": ["name", "tess"]}"#),
    );

    let command = InteractiveChild::child_command(&fixture);
    let secret = fixture.canary.clone();
    let home = fixture.profile_home.path().to_path_buf();
    fixture
        .rt
        .run_timeout(Duration::from_secs(720), async move {
            let mut shell = InteractiveChild::spawn(command, secret, home).await;
            shell.command_until("connect", "connect", "connected").await;
            let begin = format!("tx begin {DB_NAME} {REPO_NAME}");
            let write = format!("data insert {DB_NAME} --file {insert} --yes");
            for (end, heading, field) in [
                ("tx rollback --yes", "tx rollback", "rolled_back"),
                ("tx commit --yes", "tx commit", "committed"),
            ] {
                shell.command_until(&begin, "tx begin", "tx_handle").await;
                shell.command_until(&write, "data insert", "affected").await;
                let ended = shell.command_until(end, heading, field).await;
                assert_human_field(&ended, field, "true");
            }
            shell.finish().await;
        });

    // One row: the rolled-back insert left nothing.
    let found = ok(&fixture, &["data", "query", DB_NAME, "--file", &by_name]);
    assert_eq!(names(&found), ["tess"]);
}

#[test]
fn shell_rules_take_maps_in_one_of() {
    let fixture = seeded("shell_rules_take_maps_in_one_of");
    let dir = tempfile::tempdir().expect("documents");
    let rules = file(
        dir.path(),
        "rules.json",
        r#"{
            "rules": [
                {"path": "meta", "type": "map", "one_of": [{"kind": "a"}]}
            ]
        }"#,
    );
    let set = ["schema", "set", REPO_NAME, PLAIN_TABLE, "--file", &rules];
    ok(&fixture, &[&set[..], &["--yes"]].concat());

    let listed = file(
        dir.path(),
        "listed.json",
        document(r#", "rows": [{"name": "eve", "meta": {"kind": "a"}}]"#),
    );
    ok(
        &fixture,
        &["data", "insert", DB_NAME, "--file", &listed, "--yes"],
    );
    let other = file(
        dir.path(),
        "other.json",
        document(r#", "rows": [{"name": "eve", "meta": {"kind": "b"}}]"#),
    );
    let refused = run(
        &fixture,
        &["data", "insert", DB_NAME, "--file", &other, "--yes"],
    );
    assert_ne!(refused.exit_code, 0);
}
