//! `log`, `audit` and `metrics` through the shell against a real server.

use shamir_server_security::ops::{global_log_ring, LogLevel};

use super::parity::{ok, run, seeded};

const TARGET: &str = "shell-observe";

#[test]
fn shell_reads_the_log_the_audit_log_and_the_metrics() {
    let fixture = seeded("shell_reads_the_log_the_audit_log_and_the_metrics");
    // The server runs in this process, and nothing here writes a log.
    let ring = global_log_ring();
    ring.push(1, LogLevel::Info, TARGET, "one");
    ring.push(2, LogLevel::Warn, TARGET, "two");
    let newest = ok(&fixture, &["log", "--target", TARGET, "--level", "warn"]);
    assert_eq!(newest["records_returned"], "1");
    assert_eq!(newest["records"][0]["message"], "two");
    assert_eq!(newest["records"][0]["level"], "warn");
    assert_eq!(newest["truncated"], false);
    let after = newest["continuation"].as_str().expect("a continuation");

    ring.push(3, LogLevel::Info, TARGET, "three");
    let follow = [
        "log",
        "--target",
        TARGET,
        "--follow",
        "--seconds",
        "1",
        "--after",
        after,
    ];
    let later = ok(&fixture, &follow);
    assert_eq!(later["records_returned"], "1", "no line comes twice");
    assert_eq!(later["records"][0]["message"], "three");
    assert_eq!(later["lines_lost"], "0");
    assert_eq!(later["ended"], "seconds");
    assert_eq!(later["busy_replies"], "0");

    let metrics = ok(&fixture, &["metrics", "shamir_active_", "--limit", "3"]);
    assert_eq!(metrics["samples_returned"], "3");
    assert_eq!(metrics["total"], "4");
    assert_eq!(metrics["truncated"], true);
    assert_eq!(metrics["samples"][0]["kind"], "gauge");

    let audit = ok(&fixture, &["audit", "--limit", "2"]);
    assert!(audit["records"].is_array());
    assert_eq!(audit["damaged_lines"], "0");

    // The server has no log file; a limit of 0 is refused by the shell.
    assert_eq!(run(&fixture, &["log", "--file"]).exit_code, 5);
    assert_eq!(run(&fixture, &["audit", "--limit", "0"]).exit_code, 1);
}
