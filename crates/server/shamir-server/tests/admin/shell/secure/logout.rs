//! Shell `logout` and `kick` against a real server: both are refused without
//! `--yes` and end other live sessions of the account.

use serde_json::Value;
use shamir_client::Client;
use shamir_connect::server::session::MAX_SESSIONS_PER_USER;
use zeroize::Zeroizing;

use super::harness::secure_fixture::run_secret_process;
use super::harness::{
    boot, connect_tls_owned, overwrite_profile, profile_text, ShellFixture, ShellRun, ADMIN,
    DB_NAME,
};

/// A live session of the admin held over the SDK.
fn held_session(fixture: &ShellFixture) -> Client {
    let (addr, pin) = (fixture.tls_addr, fixture.pin);
    let password = Zeroizing::new(fixture.canary.as_bytes().to_vec());
    fixture.rt.run(async move {
        connect_tls_owned(addr, pin, password)
            .await
            .expect("held session")
    })
}

fn is_over(fixture: &ShellFixture, client: Client) -> bool {
    fixture.rt.run(async move { client.ping().await.is_err() })
}

fn shell(fixture: &ShellFixture, command: &[&str]) -> ShellRun {
    let password = Zeroizing::new(fixture.canary.as_str().to_owned());
    run_secret_process(fixture, Some(password), None, &[], command)
}

/// `sessions_ended` of a successful run.
fn ended(run: &ShellRun) -> u64 {
    assert_eq!(run.exit_code, 0);
    let record: Value = serde_json::from_slice(&run.stdout).expect("one JSON record");
    record["data"]["sessions_ended"]
        .as_str()
        .and_then(|count| count.parse().ok())
        .expect("a decimal count")
}

/// A booted server with a TLS-TCP profile for the admin.
fn profiled(name: &str) -> ShellFixture {
    let fixture = boot(name);
    let tcp = format!("127.0.0.1:{}", fixture.tls_addr.port());
    let profile = super::ktav_edit::set_string(
        &profile_text("tls-tcp", &tcp, Some("localhost"), Some(DB_NAME)),
        "pin",
        &fixture.pin_hex(),
    );
    overwrite_profile(&fixture, &profile);
    fixture
}

#[test]
fn shell_one_shot_commands_give_their_session_back() {
    let fixture = profiled("shell_one_shot_commands_give_their_session_back");
    for run in 0..=MAX_SESSIONS_PER_USER {
        assert_eq!(shell(&fixture, &["ping"]).exit_code, 0, "run {run}");
    }
}

#[test]
fn shell_logout_others_and_kick() {
    let fixture = profiled("shell_logout_others_and_kick");

    for unconfirmed in [&["logout", "--others"][..], &["kick", ADMIN][..]] {
        assert_eq!(shell(&fixture, unconfirmed).exit_code, 6);
    }

    let held = held_session(&fixture);
    fixture.guard.mark("shell: logout --others");
    // Disconnected families of earlier logins are counted too.
    assert!(ended(&shell(&fixture, &["logout", "--others", "--yes"])) >= 2);
    assert!(is_over(&fixture, held));

    let held = held_session(&fixture);
    fixture.guard.mark("shell: kick");
    // The held session and the shell's own.
    assert_eq!(ended(&shell(&fixture, &["kick", ADMIN, "--yes"])), 2);
    assert!(is_over(&fixture, held));
}
