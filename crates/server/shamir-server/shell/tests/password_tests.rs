//! `password change` refusals that never dial: the mandatory key choice, the
//! confirmation and the passwords on argv.

use std::ffi::OsString;
use std::io::Cursor;

use shamir_client::ActiveKeysChoice;
use tempfile::TempDir;
use zeroize::Zeroizing;

use crate::shell::commands::PasswordChange;
use crate::shell::output::ShellError;
use crate::shell::parser::run::run_scripted;
use crate::shell::terminal::secret::{HiddenLineSession, Terminal};

/// Nothing in these paths may reach a secret prompt.
struct RefusingTerminal;

impl Terminal for RefusingTerminal {
    fn begin_hidden_read(&self) -> Result<Box<dyn HiddenLineSession + '_>, ShellError> {
        Ok(Box::new(RefusingLine))
    }
}

struct RefusingLine;

impl HiddenLineSession for RefusingLine {
    fn read_line(&mut self) -> Result<Zeroizing<Vec<u8>>, ShellError> {
        panic!("no secret may be read before the command is accepted")
    }

    fn restore(self: Box<Self>) -> Result<(), ShellError> {
        Ok(())
    }
}

/// One scripted session over an empty profile root: a dial would fail loudly.
fn scripted(options: &[&str], lines: &str) -> (u8, String) {
    let root = TempDir::new().expect("tempdir");
    let mut argv: Vec<OsString> = ["-q", "--profile", "fixture"]
        .iter()
        .map(OsString::from)
        .collect();
    argv.extend(options.iter().map(OsString::from));
    let mut input = Cursor::new(lines.as_bytes().to_vec());
    let mut stderr: Vec<u8> = Vec::new();
    let code = run_scripted(
        argv,
        &mut input,
        &mut stderr,
        &RefusingTerminal,
        Some(root.path()),
    );
    let stderr = String::from_utf8(stderr).expect("scripted stderr is UTF-8");
    (code, stderr)
}

#[test]
fn the_key_choice_is_mandatory_and_has_no_default() {
    for (flag, expected) in [
        (Some("keep_active"), Ok(ActiveKeysChoice::KeepActive)),
        (Some("revoke_all"), Ok(ActiveKeysChoice::RevokeAll)),
        (None, Err(ShellError::ActiveKeysRequired)),
        (Some(""), Err(ShellError::ActiveKeysRequired)),
        (Some("keep-active"), Err(ShellError::ActiveKeysRequired)),
    ] {
        let action = PasswordChange {
            active_keys: flag.map(str::to_owned),
            yes: true,
        };
        assert_eq!(action.choice(), expected, "{flag:?}");
    }
    let message = ShellError::ActiveKeysRequired.message();
    assert!(message.contains("keep_active") && message.contains("revoke_all"));
}

#[test]
fn a_missing_choice_is_refused_before_any_dial() {
    let (_, shown) = scripted(&[], "password change --yes\n");
    assert!(shown.contains("active_keys_required"), "{shown}");
}

#[test]
fn a_declined_confirmation_sends_nothing() {
    let (code, shown) = scripted(&[], "password change --active-keys keep_active\nno\n");
    assert_eq!(code, ShellError::ConfirmationRequired.exit());
    assert!(shown.contains("confirmation_required"), "{shown}");
}

#[test]
fn passwords_on_argv_are_refused_before_parsing() {
    for flag in ["--password", "--old-password", "--new-password=x"] {
        let (code, _) = scripted(&[flag], "");
        assert_eq!(code, ShellError::ArgvSecret.exit(), "{flag}");
    }
}
