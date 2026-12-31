//! Shell key login against a real server: enroll a key through the scripted
//! REPL, log in with it over TLS-TCP (scripted) and local IPC (batch), and
//! send a request.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::Cursor;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Mutex;

use zeroize::Zeroizing;

use crate::shell::output::ShellError;
use crate::shell::parser::run::run_scripted;
use crate::shell::terminal::secret::HiddenLineSession;
use crate::shell::terminal::secret::Terminal;

use super::harness::secure_fixture::{private_key_file, run_secret_process};
use super::harness::{
    boot, connect_tls_owned, overwrite_profile, profile_text, ShellFixture, DB_NAME, PROFILE_NAME,
};

/// The private-key seed as the shell takes it: 64 hex digits.
const KEY_HEX: &str = "5151515151515151515151515151515151515151515151515151515151515151";

/// The seed of a key that is enrolled from a file.
const FILE_KEY_HEX: &str = "5252525252525252525252525252525252525252525252525252525252525252";

/// A terminal answering each hidden prompt with the next prepared line.
struct QueuedTerminal {
    lines: Mutex<VecDeque<Zeroizing<Vec<u8>>>>,
}

impl QueuedTerminal {
    fn new(lines: &[&str]) -> Self {
        Self {
            lines: Mutex::new(
                lines
                    .iter()
                    .map(|line| Zeroizing::new(line.as_bytes().to_vec()))
                    .collect(),
            ),
        }
    }
}

impl Terminal for QueuedTerminal {
    fn begin_hidden_read(&self) -> Result<Box<dyn HiddenLineSession + '_>, ShellError> {
        let line = self.lines.lock().expect("terminal lock").pop_front();
        Ok(Box::new(QueuedLine(line)))
    }
}

struct QueuedLine(Option<Zeroizing<Vec<u8>>>);

impl HiddenLineSession for QueuedLine {
    fn read_line(&mut self) -> Result<Zeroizing<Vec<u8>>, ShellError> {
        self.0.take().ok_or(ShellError::InvalidSecret)
    }

    fn restore(self: Box<Self>) -> Result<(), ShellError> {
        Ok(())
    }
}

fn pinned(fixture: &ShellFixture, transport: &str, address: &str, sni: Option<&str>) -> String {
    super::ktav_edit::set_string(
        &profile_text(transport, address, sni, Some(DB_NAME)),
        "pin",
        &fixture.pin_hex(),
    )
}

/// Run the REPL with `options` on `script`; returns what it showed.
fn scripted(
    fixture: &ShellFixture,
    profile: &Path,
    options: &[&str],
    lines: &[&str],
    script: &str,
) -> String {
    let terminal = QueuedTerminal::new(lines);
    let mut input = Cursor::new(script.as_bytes().to_vec());
    let mut stderr: Vec<u8> = Vec::new();
    let mut args: Vec<OsString> = vec!["--profile".into(), PROFILE_NAME.into()];
    args.extend(options.iter().map(Into::into));
    fixture.guard.mark("shell: scripted key session");
    let exit = run_scripted(
        args,
        &mut input,
        &mut stderr,
        &terminal,
        Some(profile.parent().expect("fixture profiles root")),
    );
    assert_eq!(exit, 0, "scripted session must succeed");
    let shown = String::from_utf8_lossy(&stderr).into_owned();
    assert!(
        !shown.contains("error"),
        "a failed command renders the fixed error block"
    );
    shown
}

#[test]
fn shell_key_login_after_enrollment_serves_requests() {
    const PING_OK: &str = "ping\nfield  value\nok     true\n";
    let fixture = boot("shell_key_login_after_enrollment_serves_requests");
    let tcp = format!("127.0.0.1:{}", fixture.tls_addr.port());
    let tls_profile = pinned(&fixture, "tls-tcp", &tcp, Some("localhost"));
    let path = overwrite_profile(&fixture, &tls_profile);

    // Password session: the first prompt is the password, the second the key.
    scripted(
        &fixture,
        &path,
        &[],
        &[fixture.canary.as_str(), KEY_HEX],
        "ping\nkey enroll --label e2e --yes\n",
    );
    let (tls_addr, pin) = (fixture.tls_addr, fixture.pin);
    let password = Zeroizing::new(fixture.canary.as_bytes().to_vec());
    let kid = fixture.rt.run(async move {
        let client = connect_tls_owned(tls_addr, pin, password)
            .await
            .expect("fixture verified connect");
        let keys = client.list_auth_keys(None).await.expect("list keys");
        client.close().await;
        keys.into_iter().next().expect("the enrolled key").kid
    });

    // The explicit prompt is about the login: it is asked once, for the password.
    let new_key = private_key_file(&fixture, FILE_KEY_HEX);
    scripted(
        &fixture,
        &path,
        &["--secret-prompt"],
        &[fixture.canary.as_str()],
        &format!("key enroll --label file --key-file {new_key} --yes\n"),
    );

    // A leading newline: the edited profile may end without one.
    let kid_line = format!("\nkid: {kid}\n");

    overwrite_profile(&fixture, &format!("{tls_profile}{kid_line}"));
    let shown = scripted(&fixture, &path, &["--auth", "key"], &[KEY_HEX], "ping\n");
    assert!(shown.contains(PING_OK), "a request over the key session");

    let ipc_profile = pinned(&fixture, "ipc", &fixture.ipc_addr, None);
    overwrite_profile(&fixture, &format!("{ipc_profile}{kid_line}"));
    let key_file = private_key_file(&fixture, KEY_HEX);
    let ping = || {
        run_secret_process(
            &fixture,
            None,
            None,
            &[],
            &["--auth", "key", "--key-file", &key_file, "--", "ping"],
        )
    };
    assert_eq!(ping().exit_code, 0, "key login over IPC and a ping");

    // Two sources of the one key of a login.
    let both = [
        "--auth",
        "key",
        "--secret-prompt",
        "--key-file",
        &key_file,
        "--",
        "ping",
    ];
    let refused = run_secret_process(&fixture, None, None, &[], &both);
    assert_eq!(refused.exit_code, 6, "a file and a prompt for one key");
    assert!(
        String::from_utf8_lossy(&refused.stdout).contains("secret_source_conflict"),
        "the refusal is typed"
    );

    fixture.guard.mark("shell: key file readable by others");
    let repair = expose_to_others(&key_file);
    let refused = ping();
    assert_eq!(refused.exit_code, 6, "an exposed key file is refused");
    assert!(
        String::from_utf8_lossy(&refused.stdout).contains("insecure_key_file"),
        "the refusal is typed"
    );
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains(repair),
        "the repair command is shown"
    );
}

/// Lets another account read `path`; returns the start of the repair command.
#[cfg(unix)]
fn expose_to_others(path: &str) -> &'static str {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644)).expect("widen");
    "chmod 600 "
}

#[cfg(windows)]
fn expose_to_others(path: &str) -> &'static str {
    let status = std::process::Command::new("icacls")
        .args([path, "/grant", "*S-1-1-0:R"])
        .status()
        .expect("icacls");
    assert!(status.success(), "icacls grant");
    "icacls "
}
