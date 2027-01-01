//! Exact stored-name confirmation accepts only the precise physical line.

use std::io::Cursor;

use super::Ctx;
use crate::shell::output::ShellError;

fn confirm(input: &[u8], expected: &str) -> Result<(), ShellError> {
    let mut input = Cursor::new(input.to_vec());
    let mut stderr = Vec::new();
    let mut ctx = Ctx {
        input: &mut input,
        stderr: &mut stderr,
        terminal: crate::shell::terminal::secret::os_terminal(),
        profile_root: None,
    };
    ctx.confirm_stored_name(expected)
}

#[test]
fn exact_stored_name_is_accepted_and_fallback_spelling_must_match_verbatim() {
    assert_eq!(confirm(b"Admin\n", "Admin"), Ok(()));
    assert_eq!(confirm(b"admin\n", "admin"), Ok(()));
    for input in [b"ADMIN\n".as_slice(), b"admin \n", b"\n"] {
        assert_eq!(
            confirm(input, "admin"),
            Err(ShellError::StoredNameMismatch),
            "{input:?} must not confirm the exact stored spelling"
        );
    }
}
