//! Shell password change against a real server: batch over TLS-TCP with the
//! passwords on stdin, the REPL over local IPC with the hidden prompt. Both key
//! choices; the old password dies, the new one logs in and sends a request.
//! Also: a profile without a pin shows the pin the server presents.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::Cursor;
use std::sync::Mutex;

use serde_json::Value;
use shamir_client::CredentialKey;
use zeroize::Zeroizing;

use crate::shell::output::ShellError;
use crate::shell::parser::run::run_scripted;
use crate::shell::terminal::secret::HiddenLineSession;
use crate::shell::terminal::secret::Terminal;

use super::harness::secure_fixture::{private_key_file, run_secret_process};
use super::harness::{
    boot, connect_tls_owned, overwrite_profile, profile_text, unique_canary, ShellFixture,
    ShellRun, DB_NAME, PROFILE_NAME,
};

/// The private-key seed as the shell takes it: 64 hex digits.
const KEY_HEX: &str = "7272727272727272727272727272727272727272727272727272727272727272";

/// A terminal answering each hidden prompt with the next prepared line.
struct PromptLines {
    lines: Mutex<VecDeque<Zeroizing<Vec<u8>>>>,
}

impl Terminal for PromptLines {
    fn begin_hidden_read(&self) -> Result<Box<dyn HiddenLineSession + '_>, ShellError> {
        let line = self.lines.lock().expect("terminal lock").pop_front();
        Ok(Box::new(PromptLine(line)))
    }
}

struct PromptLine(Option<Zeroizing<Vec<u8>>>);

impl HiddenLineSession for PromptLine {
    fn read_line(&mut self) -> Result<Zeroizing<Vec<u8>>, ShellError> {
        self.0.take().ok_or(ShellError::InvalidSecret)
    }

    fn restore(self: Box<Self>) -> Result<(), ShellError> {
        Ok(())
    }
}

/// Enroll the fixed key for the admin over the SDK and return its id.
fn enroll_key(fixture: &ShellFixture) -> String {
    let (addr, pin) = (fixture.tls_addr, fixture.pin);
    let password = Zeroizing::new(fixture.canary.as_bytes().to_vec());
    fixture.rt.run(async move {
        let client = connect_tls_owned(addr, pin, password)
            .await
            .expect("fixture verified connect");
        let credential = CredentialKey::from_hex(KEY_HEX).expect("key seed");
        let challenge = client
            .begin_auth_key_enrollment(None, &credential, "shell password")
            .await
            .expect("begin enrollment");
        let transcript = client
            .auth_key_enrollment_transcript(None, &credential.public_key(), &challenge)
            .expect("transcript");
        let signature = credential.sign(&transcript).await.expect("sign").to_vec();
        let kid = client
            .add_auth_key(None, &challenge.challenge_id, &credential, signature)
            .await
            .expect("enroll")
            .kid;
        client.close().await;
        kid
    })
}

/// Batch `password change` with the three secrets as stdin lines.
fn change(fixture: &ShellFixture, current: &str, new: &str, choice: &str) -> ShellRun {
    let stdin = Zeroizing::new(format!("{current}\n{current}\n{new}"));
    let run = run_secret_process(
        fixture,
        Some(stdin),
        None,
        &[],
        &["password", "change", "--active-keys", choice, "--yes"],
    );
    assert!(
        !run.contains_canary(current) && !run.contains_canary(new),
        "a password was echoed"
    );
    run
}

fn ping(fixture: &ShellFixture, password: &str) -> i32 {
    let password = Zeroizing::new(password.to_owned());
    run_secret_process(fixture, Some(password), None, &[], &["ping"]).exit_code
}

fn key_ping(fixture: &ShellFixture, key_file: &str) -> i32 {
    run_secret_process(
        fixture,
        None,
        None,
        &[],
        &["--auth", "key", "--key-file", key_file, "--", "ping"],
    )
    .exit_code
}

#[test]
fn shell_password_change_both_key_choices() {
    let fixture = boot("shell_password_change_both_key_choices");
    let tcp = format!("127.0.0.1:{}", fixture.tls_addr.port());
    let pinned = super::ktav_edit::set_string(
        &profile_text("tls-tcp", &tcp, Some("localhost"), Some(DB_NAME)),
        "pin",
        &fixture.pin_hex(),
    );
    let kid = enroll_key(&fixture);
    // A leading newline: the edited profile may end without one.
    let profile = format!("{pinned}\nkid: {kid}\n");
    overwrite_profile(&fixture, &profile);
    let key_file = private_key_file(&fixture, KEY_HEX);

    let first = fixture.canary.as_str();
    let second = unique_canary();
    let third = unique_canary();

    for (current, new, choice) in [
        (first, second.as_str(), "keep_active"),
        (second.as_str(), third.as_str(), "revoke_all"),
    ] {
        fixture.guard.mark("shell: password change");
        let run = change(&fixture, current, new, choice);
        assert_eq!(run.exit_code, 0, "password change with {choice}");
        let record: Value = serde_json::from_slice(&run.stdout).expect("one JSON record");
        assert_eq!(record["data"]["active_keys"].as_str(), Some(choice));
        assert_eq!(record["data"]["sessions_ended"].as_bool(), Some(true));

        assert_eq!(ping(&fixture, current), 3, "the old password is dead");
        assert_eq!(ping(&fixture, new), 0, "the new password sends a request");
        let by_key = key_ping(&fixture, &key_file);
        if choice == "keep_active" {
            assert_eq!(by_key, 0, "the kept key still logs in");
        } else {
            assert_ne!(by_key, 0, "the revoked key is refused");
        }
    }
}

#[test]
fn shell_password_change_at_the_prompt_over_ipc() {
    let fixture = boot("shell_password_change_at_the_prompt_over_ipc");
    let profile = super::ktav_edit::set_string(
        &profile_text("ipc", &fixture.ipc_addr, None, Some(DB_NAME)),
        "pin",
        &fixture.pin_hex(),
    );
    let path = overwrite_profile(&fixture, &profile);
    let current = fixture.canary.as_str();
    let new = unique_canary();

    // Login, current password, new password twice, then the new login.
    let terminal = PromptLines {
        lines: Mutex::new(
            [current, current, new.as_str(), new.as_str(), new.as_str()]
                .iter()
                .map(|line| Zeroizing::new(line.as_bytes().to_vec()))
                .collect(),
        ),
    };
    let script =
        "password change --active-keys keep_active --yes\nping\nconnect\nping\n".as_bytes();
    let mut input = Cursor::new(script.to_vec());
    let mut stderr: Vec<u8> = Vec::new();
    let args: Vec<OsString> = vec!["--profile".into(), PROFILE_NAME.into()];
    fixture.guard.mark("shell: scripted password change");
    let exit = run_scripted(
        args,
        &mut input,
        &mut stderr,
        &terminal,
        Some(path.parent().expect("fixture profiles root")),
    );
    assert_eq!(exit, 0, "scripted session");
    let shown = String::from_utf8_lossy(&stderr);
    assert!(
        !shown.contains(current) && !shown.contains(new.as_str()),
        "a password was echoed"
    );
    assert!(
        shown.contains("primary_login_required"),
        "the ping after the change reports the ended session"
    );
    assert!(
        shown.contains("ping\nfield  value\nok     true\n"),
        "the new password logs in and sends a request"
    );
}

#[test]
fn shell_without_a_pin_shows_the_presented_one() {
    let fixture = boot("shell_without_a_pin_shows_the_presented_one");
    let tcp = format!("127.0.0.1:{}", fixture.tls_addr.port());
    let unpinned = super::ktav_edit::remove_setting(
        &profile_text("tls-tcp", &tcp, Some("localhost"), Some(DB_NAME)),
        "pin",
    );
    overwrite_profile(&fixture, &unpinned);
    let run = run_secret_process(&fixture, None, None, &[], &["ping"]);
    assert_eq!(run.exit_code, 6, "a missing pin is refused");
    let shown = String::from_utf8_lossy(&run.stderr);
    assert!(
        shown.contains(&format!("server presented pin: {}", fixture.pin_hex())),
        "the presented pin is shown"
    );
    assert!(shown.contains("to the profile"), "how to accept it");
}
