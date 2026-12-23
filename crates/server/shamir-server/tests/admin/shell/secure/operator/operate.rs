//! Operator tools, replication definitions and schema migrations through the
//! shell against a real server.

use serde_json::Value;
use shamir_types::types::record_id::RecordId;

use super::harness::{DB_NAME, INDEXED_TABLE, INDEX_NAME, PLAIN_TABLE, REPO_NAME};
use super::parity::{asks_first, file, ok, run, seeded};

#[test]
fn shell_operator_tools() {
    let fixture = seeded("shell_operator_tools");
    for view in ["transactions", "cursors"] {
        let listed = ok(&fixture, &["activity", view, "--all"]);
        assert_eq!(listed["kind"], view);
    }
    ok(&fixture, &["shapes", "list", REPO_NAME]);
    asks_first(&fixture, &["shapes", "reset", REPO_NAME]);
    ok(&fixture, &["shapes", "reset", REPO_NAME, "--yes"]);

    let drop = [
        "index",
        "drop",
        REPO_NAME,
        INDEXED_TABLE,
        INDEX_NAME,
        "--yes",
    ];
    let dropped = ok(&fixture, &drop);
    let op_id = dropped["op_id"].as_str().expect("a DDL operation id");
    let status = ok(
        &fixture,
        &["ddl", "status", REPO_NAME, INDEXED_TABLE, op_id],
    );
    assert_eq!(status["found"], true);

    let scope = format!("{DB_NAME}/{REPO_NAME}");
    let create = ["replication", "publication-create", "feed", "--scope"];
    ok(
        &fixture,
        &[&create[..], &[scope.as_str(), "--yes"]].concat(),
    );
    let publications = ok(&fixture, &["replication", "publications"]);
    assert_eq!(publications["publications"][0]["name"], "feed");
    ok(&fixture, &["replication", "status"]);
    asks_first(&fixture, &["replication", "publication-drop", "feed"]);
    ok(
        &fixture,
        &["replication", "publication-drop", "feed", "--yes"],
    );

    let streams = tempfile::tempdir().expect("profile");
    let profile = file(
        streams.path(),
        "profile.json",
        format!(
            r#"{{
                "streams": [
                    {{"db": "{DB_NAME}"}}
                ]
            }}"#
        ),
    );
    let create = ["replication", "profile-create", "wide", "--file"];
    ok(
        &fixture,
        &[&create[..], &[profile.as_str(), "--yes"]].concat(),
    );
    asks_first(&fixture, &["replication", "profile-drop", "wide"]);
    ok(&fixture, &["replication", "profile-drop", "wide", "--yes"]);

    // The server keeps engine migration off by default and says so itself:
    // the shell reports that refusal as `unsupported`.
    let start = ["engine-migration", "start", REPO_NAME, PLAIN_TABLE];
    let target = ["--to-repo", "moved", "--to-engine", "in_memory", "--yes"];
    let refused = run(&fixture, &[&start[..], &target[..]].concat());
    assert_eq!(refused.exit_code, 6);
    let record: Value = serde_json::from_slice(&refused.stdout).expect("one JSON record");
    assert_eq!(record["code"], "unsupported");
    assert_eq!(
        run(&fixture, &["engine-migration", "status", "absent"]).exit_code,
        5
    );

    // A transaction needs the session of interactive mode.
    assert_eq!(run(&fixture, &["tx", "commit", "--yes"]).exit_code, 1);
}

#[test]
fn shell_plans_and_applies_a_migration() {
    let fixture = seeded("shell_plans_and_applies_a_migration");
    let dir = tempfile::tempdir().expect("migration");
    let unknown = RecordId::default().to_string();
    let probe = ok(
        &fixture,
        &["schema-migration", "status", "--database-id", &unknown],
    );
    let identity = probe["database_identity"]
        .as_str()
        .expect("the serving identity")
        .to_owned();
    let migrations = file(
        dir.path(),
        "migrations.json",
        format!(
            r#"{{
                "migrations": [
                    {{
                        "id": "0001-notes",
                        "ordinal": 1,
                        "name": "notes",
                        "operations": [
                            {{
                                "create_table": {{
                                    "repo": "{REPO_NAME}",
                                    "table": "notes",
                                    "schema": [{{"path": "title", "type": "string"}}]
                                }}
                            }}
                        ]
                    }}
                ]
            }}"#
        ),
    );
    let target = ["--database-id", identity.as_str(), "--file", &migrations];
    let command = |step: &'static str| [&["schema-migration", step][..], &target[..]].concat();

    assert_eq!(ok(&fixture, &command("plan"))["ordinal"], "1");
    let mut apply = command("apply");
    apply.push("--yes");
    assert_eq!(ok(&fixture, &apply)["applied"], true);
    assert_eq!(ok(&fixture, &apply)["applied"], false);
    assert_eq!(ok(&fixture, &command("status"))["coverage"], "verified");
    let tables = ok(&fixture, &["table", "list", REPO_NAME]);
    assert!(tables.to_string().contains("notes"));
    let schema = ok(&fixture, &["table", "schema", REPO_NAME, "notes"]);
    assert!(
        schema.to_string().contains("title"),
        "the rules given to create_table are in force: {schema}"
    );
}
