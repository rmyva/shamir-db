//! Catalogue, stored function and validator changes against a real server.

use serde_json::Value;

use super::harness::{
    write_profile, write_profile_on, INDEXED_TABLE, INDEX_NAME, PLAIN_TABLE, REPO_NAME,
};
use super::parity::{asks_first, file, ok, run, seeded};

/// A module whose call returns the given MessagePack bytes.
fn module_returning(msgpack: &[u8]) -> Vec<u8> {
    let data: String = msgpack.iter().map(|byte| format!("\\{byte:02x}")).collect();
    let length = msgpack.len();
    wat::parse_str(format!(
        r#"(module
  (memory (export "memory") 2)
  (global $bump (mut i32) (i32.const 1024))
  (data (i32.const 512) "{data}")
  (func (export "shamir_alloc") (param $len i32) (result i32)
    (local $ptr i32)
    (local.set $ptr (global.get $bump))
    (global.set $bump (i32.add (global.get $bump) (local.get $len)))
    (local.get $ptr))
  (func (export "shamir_call") (param $ptr i32) (param $len i32) (result i64)
    (i64.or (i64.shl (i64.const 512) (i64.const 32)) (i64.const {length}))))"#
    ))
    .expect("valid WAT")
}

fn lists(data: &Value, field: &str, name: &str) -> bool {
    data[field]
        .as_array()
        .expect("a list")
        .iter()
        .any(|item| item.as_str() == Some(name))
}

#[test]
fn shell_changes_the_catalogue() {
    let fixture = seeded("shell_changes_the_catalogue");
    let dir = tempfile::tempdir().expect("documents");

    ok(&fixture, &["db", "create", "spare", "--yes"]);
    ok(&fixture, &["db", "rename", "spare", "spare2", "--yes"]);
    assert!(lists(&ok(&fixture, &["db", "list"]), "databases", "spare2"));
    asks_first(&fixture, &["db", "drop", "spare2"]);
    ok(&fixture, &["db", "drop", "spare2", "--yes"]);
    assert!(!lists(
        &ok(&fixture, &["db", "list"]),
        "databases",
        "spare2"
    ));

    ok(
        &fixture,
        &["repo", "create", "extra", "--engine", "in_memory", "--yes"],
    );
    ok(&fixture, &["table", "create", "extra", "items", "--yes"]);
    let index = ["index", "create", "extra", "items", "by_name"];
    ok(
        &fixture,
        &[&index[..], &["--field", "name", "--yes"]].concat(),
    );
    ok(
        &fixture,
        &["table", "rename", "extra", "items", "things", "--yes"],
    );
    // A table with schema rules cannot be renamed, so the rules come after.
    let rules = file(
        dir.path(),
        "rules.json",
        r#"{
            "rules": [
                {"path": "name", "type": "string"}
            ]
        }"#,
    );
    ok(
        &fixture,
        &[
            "schema", "set", "extra", "things", "--file", &rules, "--yes",
        ],
    );
    let schema = ok(&fixture, &["table", "schema", "extra", "things"]);
    assert_eq!(schema["schema"][0]["path"][0], "name");
    asks_first(&fixture, &["index", "drop", "extra", "things", "by_name"]);
    ok(
        &fixture,
        &["index", "drop", "extra", "things", "by_name", "--yes"],
    );
    asks_first(&fixture, &["table", "drop", "extra", "things"]);
    ok(&fixture, &["table", "drop", "extra", "things", "--yes"]);
    assert!(!lists(
        &ok(&fixture, &["table", "list", "extra"]),
        "tables",
        "things"
    ));
    asks_first(&fixture, &["repo", "drop", "extra"]);
    ok(&fixture, &["repo", "drop", "extra", "--yes"]);
}

#[test]
fn shell_manages_functions_and_validators() {
    let fixture = seeded("shell_manages_functions_and_validators");
    let dir = tempfile::tempdir().expect("modules");
    let module = module_returning(b"\xa3one");
    let answer = file(dir.path(), "answer.wasm", &module);

    let checked = ok(&fixture, &["function", "check", "--file", &answer]);
    assert_eq!(checked["ok"], true);
    ok(
        &fixture,
        &["function", "create", "answer", "--file", &answer, "--yes"],
    );
    let described = ok(&fixture, &["function", "describe", "answer"]);
    assert_eq!(described["name"], "answer");
    let call = ["function", "call", "answer", "--repo", REPO_NAME, "--yes"];
    let called = ok(&fixture, &call);
    assert_eq!(called["value"], "one");
    let out = dir.path().join("exported.wasm").display().to_string();
    ok(&fixture, &["function", "export", "answer", "--out", &out]);
    assert_eq!(std::fs::read(&out).expect("exported module"), module);
    let altered = ok(
        &fixture,
        &[
            "function",
            "alter",
            "answer",
            "--optimize",
            "never",
            "--yes",
        ],
    );
    assert_eq!(altered["optimize"], "never");
    ok(
        &fixture,
        &["function", "rename", "answer", "reply", "--yes"],
    );
    asks_first(&fixture, &["function", "drop", "reply"]);
    ok(&fixture, &["function", "drop", "reply", "--yes"]);
    ok(&fixture, &["function", "folder-create", "lib", "--yes"]);
    ok(
        &fixture,
        &["function", "folder-rename", "lib", "tools", "--yes"],
    );
    let folders = ok(&fixture, &["function", "folders"]);
    assert!(folders.to_string().contains("tools"));

    let guard = file(dir.path(), "guard.wasm", module_returning(b"\xc0"));
    ok(
        &fixture,
        &["validator", "create", "guard", "--file", &guard, "--yes"],
    );
    let bind = ["validator", "bind", "guard", REPO_NAME, PLAIN_TABLE];
    ok(
        &fixture,
        &[&bind[..], &["--on", "insert", "--yes"]].concat(),
    );
    let bound = ok(&fixture, &["validator", "list", REPO_NAME, PLAIN_TABLE]);
    assert_eq!(bound["validators"].as_array().map(Vec::len), Some(1));
    let unbind = ["validator", "unbind", "guard", REPO_NAME, PLAIN_TABLE];
    ok(&fixture, &[&unbind[..], &["--yes"]].concat());
    let checked = ok(&fixture, &["validator", "check", "--file", &guard]);
    assert_eq!(checked["ok"], true);
    ok(
        &fixture,
        &["validator", "rename", "guard", "keeper", "--yes"],
    );
    asks_first(&fixture, &["validator", "drop", "keeper"]);
    ok(&fixture, &["validator", "drop", "keeper", "--yes"]);
    let all = ok(&fixture, &["validator", "list"]);
    assert!(!all.to_string().contains("keeper"));
}

#[test]
fn shell_changes_storage_settings() {
    let fixture = seeded("shell_changes_storage_settings");
    let dir = tempfile::tempdir().expect("documents");

    let config = file(
        dir.path(),
        "buffer.json",
        r#"{
            "max_bytes": 1048576,
            "max_entries": 1000,
            "flush_interval_ms": 500,
            "flush_batch_size": 256
        }"#,
    );
    // An in_memory repository has no buffer to configure.
    let plain = ["repo", "create", "memrepo", "--engine", "in_memory"];
    ok(&fixture, &[&plain[..], &["--yes"]].concat());
    ok(&fixture, &["table", "create", "memrepo", "items", "--yes"]);
    let refused = ["table", "buffer-set", "memrepo", "items", "--file"];
    let refused = [&refused[..], &[config.as_str(), "--yes"]].concat();
    assert_ne!(run(&fixture, &refused).exit_code, 0);

    // A repository made over the wire takes it.
    let made = ["table", "buffer-set", REPO_NAME, PLAIN_TABLE, "--file"];
    ok(&fixture, &[&made[..], &[config.as_str(), "--yes"]].concat());
    let buffer = ok(&fixture, &["table", "buffer", REPO_NAME, PLAIN_TABLE]);
    assert_eq!(buffer["config"]["max_entries"], "1000");

    // So does the server's own `default.main`.
    write_profile_on(&fixture, "default");
    ok(&fixture, &["table", "create", "main", "buffered", "--yes"]);
    let set = ["table", "buffer-set", "main", "buffered", "--file"];
    ok(&fixture, &[&set[..], &[config.as_str(), "--yes"]].concat());
    let patch = file(
        dir.path(),
        "patch.json",
        r#"{
            "max_entries": 2000
        }"#,
    );
    let alter = ["table", "buffer-alter", "main", "buffered", "--file"];
    ok(&fixture, &[&alter[..], &[patch.as_str(), "--yes"]].concat());
    let buffer = ok(&fixture, &["table", "buffer", "main", "buffered"]);
    assert_eq!(buffer["config"]["max_entries"], "2000");
    write_profile(&fixture);

    let keep = ["table", "retention", REPO_NAME, PLAIN_TABLE];
    let capped = [&keep[..], &["--max-count", "3"]].concat();
    asks_first(&fixture, &capped);
    ok(&fixture, &[&capped[..], &["--yes"]].concat());
    ok(&fixture, &[&keep[..], &["--unlimited", "--yes"]].concat());

    let purge = ["table", "purge", REPO_NAME, PLAIN_TABLE];
    let old = [&purge[..], &["--older-than-secs", "3600"]].concat();
    asks_first(&fixture, &old);
    ok(&fixture, &[&old[..], &["--yes"]].concat());

    let rename = ["index", "rename", REPO_NAME, INDEXED_TABLE, INDEX_NAME];
    ok(&fixture, &[&rename[..], &["by_rank", "--yes"]].concat());
    let indexes = ok(&fixture, &["index", "list", REPO_NAME, INDEXED_TABLE]);
    assert!(indexes.to_string().contains("by_rank"));

    let create = ["repo", "create", "sparerepo", "--engine", "in_memory"];
    ok(&fixture, &[&create[..], &["--yes"]].concat());
    ok(
        &fixture,
        &["repo", "rename", "sparerepo", "keptrepo", "--yes"],
    );
    let repos = ok(&fixture, &["repo", "list"]);
    assert!(repos.to_string().contains("keptrepo"));
    ok(&fixture, &["repo", "drop", "keptrepo", "--yes"]);
}
