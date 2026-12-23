//! Shared helpers of the capability tests: a seeded server with a profile,
//! one batch shell run and temporary documents.

use std::path::Path;

use serde_json::Value;
use zeroize::Zeroizing;

use super::harness::secure_fixture::run_secret_process;
use super::harness::{boot, seed_catalogue, write_profile, ShellFixture, ShellRun};

/// A booted server holding the seeded catalogue, with a profile on `DB_NAME`.
pub(super) fn seeded(name: &str) -> ShellFixture {
    let fixture = boot(name);
    seed_catalogue(&fixture);
    write_profile(&fixture);
    fixture
}

/// One batch run; `extra` follows the password on standard input.
pub(super) fn run_with_input(
    fixture: &ShellFixture,
    extra: Option<&str>,
    command: &[&str],
) -> ShellRun {
    let mut input = Zeroizing::new(fixture.canary.as_str().to_owned());
    if let Some(extra) = extra {
        input.push('\n');
        input.push_str(extra);
    }
    run_secret_process(fixture, Some(input), None, &[], command)
}

pub(super) fn run(fixture: &ShellFixture, command: &[&str]) -> ShellRun {
    run_with_input(fixture, None, command)
}

/// The `data` of a successful run.
pub(super) fn ok_of(run: &ShellRun, command: &[&str]) -> Value {
    let record: Value = serde_json::from_slice(&run.stdout).expect("one JSON record");
    assert_eq!(run.exit_code, 0, "{command:?}: {}", record["code"]);
    record["data"].clone()
}

pub(super) fn ok(fixture: &ShellFixture, command: &[&str]) -> Value {
    ok_of(&run(fixture, command), command)
}

/// The command is refused unconfirmed and says what would be lost.
pub(super) fn asks_first(fixture: &ShellFixture, command: &[&str]) {
    let refused = run(fixture, command);
    assert_eq!(refused.exit_code, 6, "{command:?} must need --yes");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("this destroys"),
        "{command:?} must say what is lost"
    );
}

/// Write one temporary file and return its path.
pub(super) fn file(dir: &Path, name: &str, contents: impl AsRef<[u8]>) -> String {
    let path = dir.join(name);
    std::fs::write(&path, contents).expect("write test document");
    path.display().to_string()
}
