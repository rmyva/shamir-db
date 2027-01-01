//! Operator tools, replication definitions and schema migrations through the
//! shell against a real server.

use shamir_types::types::record_id::RecordId;

use super::harness::{DB_NAME, INDEXED_TABLE, INDEX_NAME, REPO_NAME};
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
    // The same again is a success; other scopes are not taken in silence.
    ok(
        &fixture,
        &[&create[..], &[scope.as_str(), "--yes"]].concat(),
    );
    let wider = run(&fixture, &[&create[..], &[DB_NAME, "--yes"]].concat());
    let record: serde_json::Value = serde_json::from_slice(&wider.stdout).expect("one JSON record");
    assert_eq!(record["code"], "exists");
    let publications = ok(&fixture, &["replication", "publications"]);
    assert_eq!(publications["publications"][0]["name"], "feed");
    ok(&fixture, &["replication", "status"]);
    asks_first(&fixture, &["replication", "publication-drop", "feed"]);
    // A publication gives no access, so dropping it cuts no replica off.
    let asked = run(&fixture, &["replication", "publication-drop", "feed"]);
    let question = String::from_utf8_lossy(&asked.stderr);
    assert!(question.contains("keep receiving"), "{question}");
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
