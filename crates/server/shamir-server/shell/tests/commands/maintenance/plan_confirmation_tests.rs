//! Stored-name confirmations stay exact, and batch user-drop safety is kept.

use std::ffi::OsString;
use std::io::Cursor;

use super::super::super::grammar::Mode;
use super::super::super::session::Ctx;
use super::answer;
use crate::shell::commands::manage::Guard;
use crate::shell::output::ShellError;
use crate::shell::terminal::secret::{HiddenLineSession, Terminal};

struct RefusingTerminal;
static TERMINAL: RefusingTerminal = RefusingTerminal;

impl Terminal for RefusingTerminal {
    fn begin_hidden_read(&self) -> Result<Box<dyn HiddenLineSession + '_>, ShellError> {
        Err(ShellError::SecretTerminal)
    }
}

fn context<'a>(input: &'a mut Cursor<Vec<u8>>, stderr: &'a mut Vec<u8>) -> Ctx<'a> {
    Ctx {
        input,
        stderr,
        terminal: &TERMINAL,
        profile_root: None,
    }
}

#[test]
fn run_scripted_refuses_batch_user_drop_without_yes_before_any_connection() {
    let mut input = Cursor::new(Vec::new());
    let mut stderr = Vec::new();
    let code = crate::shell::parser::run::run_scripted(
        [
            OsString::from("--profile"),
            OsString::from("fixture"),
            OsString::from("--"),
            OsString::from("user"),
            OsString::from("drop"),
            OsString::from("Admin"),
        ],
        &mut input,
        &mut stderr,
        &TERMINAL,
        None,
    );

    assert_eq!(code, ShellError::ConfirmationRequired.exit());
}

#[test]
fn user_drop_requires_yes_in_batch_mode() {
    let mut input = Cursor::new(Vec::new());
    let mut stderr = Vec::new();
    let mut ctx = context(&mut input, &mut stderr);
    let guard = Guard::UserDrop {
        yes: false,
        requested: "Admin".into(),
        if_exists: false,
    };

    assert_eq!(
        answer(Mode::Batch, &guard, &mut ctx),
        Err(ShellError::ConfirmationRequired)
    );
    assert_eq!(
        answer(Mode::Interactive, &guard, &mut ctx),
        Err(ShellError::ConfirmationRequired)
    );
    assert!(
        stderr.is_empty(),
        "stored-name confirmations use a separate flow"
    );
}

#[test]
fn user_drop_yes_is_not_blocked_by_the_batch_confirmation_gate() {
    let mut input = Cursor::new(Vec::new());
    let mut stderr = Vec::new();
    let mut ctx = context(&mut input, &mut stderr);
    let guard = Guard::UserDrop {
        yes: true,
        requested: "Admin".into(),
        if_exists: false,
    };

    assert_eq!(answer(Mode::Batch, &guard, &mut ctx), Ok(()));
    assert!(stderr.is_empty());
}
