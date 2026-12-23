//! R5 PR2 transport policy and pre-dial refusal acceptance.

use serde_json::Value;

use super::harness::{overwrite_profile, profile_text, run_shell, ShellFixture, ShellRun, DB_NAME};
use super::secure_fixture::boot_secure;

const PLAINTEXT: &str = "refusing plaintext admin connection; use TLS TCP, WSS, or local IPC";
const DEFERRED: &str = "browser profile is deferred";
const RESUME: &str = "session resume is never used by the admin shell; log in fresh";
const MISSING_PIN: &str =
    "SCRAM server identity pin is required; configure a verified pin in the profile";
const PIN_MISMATCH: &str = "server identity pin does not match the verified pin in the profile";

fn record(run: &ShellRun, command: &str) -> Value {
    let line = run
        .stdout
        .strip_suffix(b"\n")
        .expect("LF-terminated output");
    assert!(!line.contains(&b'\n'), "expected exactly one record");
    let value: Value =
        serde_json::from_slice(line).unwrap_or_else(|_| panic!("invalid JSON output"));
    assert_eq!(value["version"].as_u64(), Some(1), "wrong version");
    assert!(
        value["command"].as_str() == Some(command),
        "wrong command ID"
    );
    assert!(
        value.get("node").is_some_and(Value::is_null),
        "unexpected node"
    );
    assert!(run.stderr.is_empty(), "unexpected batch diagnostics");
    value
}

fn assert_refusal(
    run: &ShellRun,
    command: &str,
    op: Option<&str>,
    exit: i32,
    code: &str,
    message: &str,
) {
    assert_eq!(run.exit_code, exit, "wrong exit for {command} ({code})");
    let value = record(run, command);
    assert!(value["kind"].as_str() == Some("error"), "expected error");
    assert!(
        value["code"].as_str() == Some(code),
        "wrong code for {command}"
    );
    assert!(
        value["message"].as_str() == Some(message),
        "wrong message for {code}"
    );
    assert!(
        value.get("data").is_some_and(Value::is_null),
        "unexpected data"
    );
    assert!(
        value.get("op").is_some_and(|value| match op {
            Some(op) => value.as_str() == Some(op),
            None => value.is_null(),
        }),
        "wrong op for {command} ({code})"
    );
}

fn policy_probe(
    fixture: &ShellFixture,
    args: &[&str],
    command: &str,
    op: Option<&str>,
    expected: (&str, &str),
) {
    let run = run_shell(fixture, args);
    assert!(
        !run.contains_canary(fixture.canary.as_str()),
        "shell secret leaked"
    );
    assert_refusal(&run, command, op, 6, expected.0, expected.1);
}

#[test]
fn shell_secure_transport_refusals() {
    let secure = boot_secure("shell_secure_transport_refusals");
    let fixture = &secure.shell;
    let profile = |transport: &str, address: &str| {
        let sni = (transport != "ipc").then_some("localhost");
        profile_text(transport, address, sni, Some(DB_NAME))
    };
    let write = |transport: &str, address: &str| {
        let text =
            super::ktav_edit::set_string(&profile(transport, address), "pin", &fixture.pin_hex());
        overwrite_profile(fixture, &text);
    };
    let loopback = fixture.tls_addr.to_string();
    for transport in ["plain", "http", "ws"] {
        write(transport, &loopback);
        policy_probe(
            fixture,
            &["ping"],
            "ping",
            Some("Ping"),
            ("plaintext_refused", PLAINTEXT),
        );
    }
    for transport in ["browser-wss", "browser-token", "http-login", "tls-resume"] {
        write(transport, &loopback);
        let expected = if transport == "tls-resume" {
            ("resume_refused", RESUME)
        } else {
            ("deferred", DEFERRED)
        };
        policy_probe(fixture, &["ping"], "ping", Some("Ping"), expected);
        policy_probe(fixture, &["connect"], "connect", None, expected);
    }

    write("tls-tcp", &loopback);
    {
        let auth = "browser";
        let expected = ("deferred", DEFERRED);
        policy_probe(
            fixture,
            &["--auth", auth, "--", "ping"],
            "ping",
            None,
            expected,
        );
        policy_probe(
            fixture,
            &["--auth", auth, "--", "connect"],
            "connect",
            None,
            expected,
        );
        policy_probe(
            fixture,
            &["connect", "--auth", auth],
            "connect",
            None,
            expected,
        );
    }
    // `--auth http-login` is no longer a grammar value (HTTP login was
    // removed): every spelling is the pre-parse typed usage refusal -
    // stderr-only fixed line, exit 1, no stdout record, no argv echo.
    for args in [
        &["--auth", "http-login", "--", "ping"] as &[&str],
        &["--auth", "http-login", "--", "connect"] as &[&str],
        &["connect", "--auth", "http-login"] as &[&str],
    ] {
        let run = run_shell(fixture, args);
        assert!(
            !run.contains_canary(fixture.canary.as_str()),
            "shell secret leaked"
        );
        assert!(
            run.stdout.is_empty(),
            "no stdout record for a pre-parse refusal"
        );
        assert_eq!(run.exit_code, 1, "wrong exit for the unknown --auth value");
        let stderr = String::from_utf8_lossy(&run.stderr);
        assert!(
            stderr.contains("error: usage invalid command usage"),
            "wrong usage refusal text"
        );
        assert!(!stderr.contains("http-login"), "argv echoed in the refusal");
    }
    let expected = ("resume_refused", RESUME);
    policy_probe(fixture, &["--resume", "--", "ping"], "ping", None, expected);
    policy_probe(
        fixture,
        &["connect", "--auth", "resume"],
        "connect",
        None,
        expected,
    );

    // Both native WSS spellings must reach the pin policy, not the old
    // PR1 unsupported-transport branch. A mismatched pin uses the live WSS peer.
    let wss = secure.wss_addr.to_string();
    overwrite_profile(
        fixture,
        &super::ktav_edit::remove_setting(&profile("native-wss", &wss), "pin"),
    );
    // No pin: still refused, and stderr shows the pin the server presents.
    let run = run_shell(fixture, &["ping"]);
    assert!(
        !run.contains_canary(fixture.canary.as_str()),
        "shell secret leaked"
    );
    assert_eq!(run.exit_code, 6, "a missing pin is refused");
    assert!(
        String::from_utf8_lossy(&run.stderr)
            .contains(&format!("server presented pin: {}", fixture.pin_hex())),
        "the presented pin is shown"
    );
    let refused = ShellRun {
        exit_code: run.exit_code,
        stdout: run.stdout,
        stderr: Vec::new(),
    };
    assert_refusal(
        &refused,
        "ping",
        Some("Ping"),
        6,
        "missing_pin",
        MISSING_PIN,
    );
    let wrong_pin = if fixture.pin == [0; 32] { "ab" } else { "00" }.repeat(32);
    let text = super::ktav_edit::set_string(&profile("wss", &wss), "pin", &wrong_pin);
    overwrite_profile(fixture, &text);
    policy_probe(
        fixture,
        &["ping"],
        "ping",
        Some("Ping"),
        ("pin_mismatch", PIN_MISMATCH),
    );
}
