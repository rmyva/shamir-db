//! R5 PR2 acceptance against the real listener and production shell binary.

use serde_json::Value;
use shamir_query_types::admin::ResourceRef;
use zeroize::Zeroizing;

use crate::shell_tests::harness::{
    overwrite_profile, run_shell, seed_catalogue, seed_shell_user, ShellFixture, ShellRun, DB_NAME,
    INDEXED_TABLE, INDEX_NAME, INDEX_ODD_NAME, PLAIN_TABLE, REPO_NAME, SCHEMA_TABLE, SHELL_USER,
};
use crate::shell_tests::secure_fixture::{
    boot_secure, run_with_secret, set_acl_mode, write_secure_profile, SecureFixture,
};

use super::capture::{assert_clean, assert_member, error, result, scripted_child, DENIED};

fn ping_and_connect(run: &impl Fn(&[&str]) -> ShellRun) {
    let connected = result(&run(&["connect"]), "connect", None);
    assert!(connected["data"]["connected"].as_bool() == Some(true));
    result(&run(&["ping"]), "ping", Some("Ping"));
}

fn db_list(run: &impl Fn(&[&str]) -> ShellRun) {
    let value = result(&run(&["db", "list"]), "db list", Some("List"));
    assert_member(&value["data"]["databases"], DB_NAME);
}

fn shared_catalogue(run: &impl Fn(&[&str]) -> ShellRun) {
    let repos = result(&run(&["repo", "list"]), "repo list", Some("List"));
    assert_member(&repos["data"]["repos"], REPO_NAME);
    let tables = result(
        &run(&["table", "list", REPO_NAME]),
        "table list",
        Some("List"),
    );
    for table in [PLAIN_TABLE, INDEXED_TABLE, SCHEMA_TABLE] {
        assert_member(&tables["data"]["tables"], table);
    }
    let indexes = result(
        &run(&["index", "list", REPO_NAME, INDEXED_TABLE]),
        "index list",
        Some("List"),
    );
    let indexes = indexes["data"]["indexes"]
        .as_array()
        .expect("indexes array");
    let escaped_odd = INDEX_ODD_NAME
        .replace('\t', "\\u0009")
        .replace('\x1b', "\\u001B")
        .replace('\x07', "\\u0007");
    for name in [INDEX_NAME, escaped_odd.as_str()] {
        assert!(
            indexes.iter().any(|row| row["name"].as_str() == Some(name)),
            "missing projected index name"
        );
    }
    let functions = result(&run(&["function", "list"]), "function list", Some("List"));
    let functions = functions["data"]["functions"]
        .as_array()
        .expect("functions array");
    assert!(
        functions
            .iter()
            .any(|row| row["name"].as_str() == Some("argon2id")
                && row["kind"].as_str() == Some("wasm")),
        "missing the builtin function"
    );
    let described = result(
        &run(&["table", "describe", REPO_NAME, SCHEMA_TABLE]),
        "table describe",
        Some("DescribeTable"),
    );
    let schema = result(
        &run(&["table", "schema", REPO_NAME, SCHEMA_TABLE]),
        "table schema",
        Some("GetTableSchema"),
    );
    assert!(schema["data"]["get_table_schema"].as_str() == Some(SCHEMA_TABLE));
    for value in [&described, &schema] {
        let rules = value["data"]["schema"].as_array().expect("schema rules");
        assert!(
            rules.iter().any(|rule| {
                rule["path"]
                    .as_array()
                    .is_some_and(|path| path.len() == 1 && path[0].as_str() == Some("score"))
                    && rule["type"].as_str() == Some("int")
                    && rule["required"].as_bool() == Some(true)
            }),
            "missing seeded score rule"
        );
    }
}

fn repo_description(run: &impl Fn(&[&str]) -> ShellRun) {
    let value = result(
        &run(&["repo", "describe", REPO_NAME]),
        "repo describe",
        Some("DescribeRepo"),
    );
    let data = value["data"].as_object().expect("repo description object");
    assert!(data["describe_repo"].as_str() == Some(REPO_NAME));
    assert!(data["db"].as_str() == Some(DB_NAME));
    assert!(
        !data.contains_key("repo"),
        "the wire repo field denotes the database"
    );
    // `fjall_raw` is an unbuffered Fjall repository of an earlier release.
    assert!(
        matches!(data["engine"].as_str(), Some("fjall" | "fjall_raw")),
        "repo describe must report the persistent engine"
    );
    assert!(
        data["durability"].is_object(),
        "missing effective durability"
    );
    assert!(data.get("durability_override").is_some_and(Value::is_null));
    for field in ["path", "lineage_id", "history_epoch"] {
        assert!(!data.contains_key(field), "unexpected peer field: {field}");
    }
}

const MISSING_REPO: &str = "missing_repo_reflection_marker";

#[test]
fn shell_secure_native_wss_scram_catalogue() {
    let fixture = boot_secure("shell_secure_native_wss_scram_catalogue");
    let shell = &fixture.shell;
    seed_catalogue(shell);
    let password = seed_shell_user(shell);
    let profile = write_secure_profile(shell, "wss", fixture.wss_addr, DB_NAME);
    let admin_run = |args: &[&str]| {
        let run = run_shell(shell, args);
        assert_clean(&run, shell.canary.as_str());
        run
    };
    ping_and_connect(&admin_run);
    db_list(&admin_run);
    shared_catalogue(&admin_run);
    repo_description(&admin_run);

    let profile_text = std::fs::read_to_string(&profile).expect("read pinned profile");
    let limited = crate::shell_tests::ktav_edit::set_string(&profile_text, "username", SHELL_USER);
    assert!(limited != profile_text, "change the profile principal");
    overwrite_profile(shell, &limited);
    let user_run = |args: &[&str]| {
        let run = run_with_secret(shell, password.clone(), args);
        assert_clean(&run, password.as_str());
        assert!(!run.contains_canary(shell.canary.as_str()));
        run
    };
    ping_and_connect(&user_run);
    // Give the user the routing-database floor. DescribeRepo must still
    // reject the same command that succeeded under admin SCRAM above.
    grant_database_access(&fixture);
    let repos = result(&user_run(&["repo", "list"]), "repo list", Some("List"));
    assert_member(&repos["data"]["repos"], REPO_NAME);
    error(
        &user_run(&["repo", "describe", REPO_NAME]),
        "repo describe",
        4,
        "permission_denied",
        DENIED,
    );
}

#[test]
fn shell_secure_native_wss_scram_reflection_and_pin_refusal() {
    let fixture = boot_secure("shell_secure_native_wss_scram_reflection_and_pin_refusal");
    let shell = &fixture.shell;
    seed_catalogue(shell);
    let profile = write_secure_profile(shell, "wss", fixture.wss_addr, DB_NAME);
    let admin_run = |args: &[&str]| {
        let run = run_shell(shell, args);
        assert_clean(&run, shell.canary.as_str());
        run
    };

    // The real DescribeRepo handler includes the missing name in its error;
    // the shell maps the server's `unknown_db` to its own fixed text.
    let missing = admin_run(&["repo", "describe", MISSING_REPO]);
    error(
        &missing,
        "repo describe",
        5,
        "server_error",
        "the operation failed on the server",
    );
    assert!(
        !missing.contains_canary(MISSING_REPO),
        "opaque peer error reflected"
    );
    assert_human_reflection(&fixture.shell, &fixture.shell.canary);

    let profile_text = std::fs::read_to_string(&profile).expect("read pinned profile");
    let bad_pin = crate::shell_tests::ktav_edit::set_string(&profile_text, "pin", &"00".repeat(32));
    assert!(bad_pin != profile_text, "change the enrolled pin");
    overwrite_profile(shell, &bad_pin);
    error(
        &admin_run(&["connect"]),
        "connect",
        6,
        "pin_mismatch",
        "server identity pin does not match the verified pin in the profile",
    );
}

fn grant_database_access(fixture: &SecureFixture) {
    set_acl_mode(
        &fixture.shell,
        ResourceRef::Database {
            database: DB_NAME.into(),
        },
        0o755,
    );
}

fn assert_human_reflection(shell: &ShellFixture, password: &Zeroizing<String>) {
    let script =
        format!("index list {REPO_NAME} {INDEXED_TABLE}\nrepo describe {MISSING_REPO}\nquit\n");
    let run = scripted_child(shell, password, &script);
    assert_eq!(run.exit_code, 0, "scripted REPL reaches quit");
    assert!(
        !run.contains_canary(MISSING_REPO),
        "opaque peer error in human output"
    );
    let human = String::from_utf8_lossy(&run.stderr);
    assert!(
        human.contains("odd\\u005C\\u005Cu0009"),
        "escaped index name must reach human output"
    );
    assert!(
        human.contains("server_error") && human.contains("the operation failed on the server"),
        "expected the local repo failure"
    );
}
