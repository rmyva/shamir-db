//! Every refusal label written in server-side code has a decided wire code: a
//! new one fails here until `fault_code` names it. Reads the sources: literals
//! and `const`s handed to the refusal constructors, and those returned by the
//! label methods.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use crate::db_handler::decided_fault_code;

/// Layers whose refusals reach the wire.
const GROUPS: [&str; 6] = ["engine", "server", "wasm", "storage", "query", "index"];

/// Calls and fields whose first argument is a label.
const CONSTRUCTORS: [&str; 6] = [
    "coded(",
    "err_code(",
    "db_error_response(",
    "query_coded(",
    "code: Some(",
    "code = Some(",
];

/// Methods whose body returns labels.
const LABEL_FNS: [&str; 6] = [
    "fn code(",
    "fn error_code(",
    "fn receipt_error_code(",
    "fn refusal_code(",
    "fn migration_admission_code(",
    "fn schema_migration_lifecycle_code(",
];

fn is_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn is_label(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if !path.ends_with("tests") {
                sources(&path, out);
            }
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

/// The source without its line comments.
fn read_source(path: &Path) -> String {
    let text = fs::read_to_string(path).expect("source file");
    text.lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The leading string literal or constant of `text`, as a label.
fn label_at(text: &str, consts: &BTreeMap<String, String>) -> Option<String> {
    let text = text.trim_start();
    if let Some(rest) = text.strip_prefix('"') {
        let value = rest.split('"').next()?;
        return is_label(value).then(|| value.to_owned());
    }
    let path_end = text
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == ':'))
        .unwrap_or(text.len());
    let name = text[..path_end].rsplit("::").next()?;
    consts.get(name).cloned()
}

/// The text after the first top-level comma of a call's arguments.
fn second_argument(args: &str) -> Option<&str> {
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escaped = false;
    for (at, c) in args.char_indices() {
        if in_string {
            in_string = escaped || c != '"';
            escaped = !escaped && c == '\\';
            continue;
        }
        match c {
            '"' => in_string = true,
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => return Some(&args[at + 1..]),
            _ => {}
        }
    }
    None
}

/// The braced body that follows `from`.
fn body_after(text: &str, from: usize) -> &str {
    let Some(open) = text[from..].find('{').map(|at| from + at) else {
        return "";
    };
    let mut depth = 0i32;
    for (at, c) in text[open..].char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return &text[open..open + at];
                }
            }
            _ => {}
        }
    }
    &text[open..]
}

fn labels_of(text: &str, consts: &BTreeMap<String, String>, out: &mut BTreeSet<String>) {
    for constructor in CONSTRUCTORS {
        for (at, _) in text.match_indices(constructor) {
            // A call name must start here: `coded(` is not `query_coded(`.
            let inside_word =
                !constructor.ends_with("Some(") && at > 0 && is_word(text.as_bytes()[at - 1]);
            if inside_word {
                continue;
            }
            let args = &text[at + constructor.len()..];
            let args = if constructor == "query_coded(" {
                second_argument(args)
            } else {
                Some(args)
            };
            out.extend(args.and_then(|args| label_at(args, consts)));
        }
    }
    for function in LABEL_FNS {
        for (at, _) in text.match_indices(function) {
            let body = body_after(text, at);
            // Arms and early returns: what follows `=>`, `Some(` or `return`.
            for marker in ["=>", "Some(", "return "] {
                for (at, _) in body.match_indices(marker) {
                    let value = body[at + marker.len()..].trim_start_matches([' ', '\n', '{']);
                    out.extend(label_at(value, consts));
                }
            }
        }
    }
}

#[test]
fn every_refusal_label_has_a_decided_wire_code() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    for group in GROUPS {
        let Ok(members) = fs::read_dir(crates.join(group)) else {
            continue;
        };
        for member in members.flatten() {
            sources(&member.path().join("src"), &mut files);
        }
    }
    let texts: Vec<String> = files.iter().map(|path| read_source(path)).collect();

    let mut consts = BTreeMap::new();
    for text in &texts {
        for (at, _) in text.match_indices("const ") {
            let rest = &text[at + "const ".len()..];
            let Some((name, rest)) = rest.split_once(':') else {
                continue;
            };
            let rest = rest.trim_start();
            let Some(value) = rest
                .strip_prefix("&str")
                .or_else(|| rest.strip_prefix("&'static str"))
                .and_then(|rest| rest.trim_start().strip_prefix('='))
                .and_then(|rest| rest.trim_start().strip_prefix('"'))
                .and_then(|rest| rest.split('"').next())
            else {
                continue;
            };
            if is_label(value) {
                consts.insert(name.trim().to_owned(), value.to_owned());
            }
        }
    }

    let mut labels = BTreeSet::new();
    for text in &texts {
        labels_of(text, &consts, &mut labels);
    }

    // The scan must keep finding labels of every shape it reads.
    for known in [
        "rename_index_failed",
        "tx_wrong_db",
        "seed_wrong_scope",
        "backup_io_error",
        "schema_migration_in_doubt",
        "repo_requires_reopen",
        "cancelled",
    ] {
        assert!(labels.contains(known), "the scan lost {known:?}");
    }
    assert!(labels.len() >= 120, "only {} labels found", labels.len());

    let undecided: Vec<&String> = labels
        .iter()
        .filter(|label| decided_fault_code(label).is_none())
        .collect();
    assert!(
        undecided.is_empty(),
        "labels with no decided wire code: {undecided:?}"
    );
}
