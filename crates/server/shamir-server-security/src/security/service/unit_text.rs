//! Text that goes into a service definition or comes out of its command line.
//! Pure functions, the same on every OS.

use std::path::Path;

/// The path as text a service definition can hold. A line break ends a line
/// of a unit or script, and no escape brings it back on every platform.
pub fn definition_path(path: &Path) -> anyhow::Result<&str> {
    let text = path
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("path is not valid UTF-8: {}", path.display()))?;
    if text.chars().any(char::is_control) {
        anyhow::bail!("path has a control character: {text:?}");
    }
    Ok(text)
}

/// A service account name: letters, digits, `_`, `.`, `-` and a final `$`,
/// not starting with `-` or `.`.
pub fn check_user_name(user: &str) -> anyhow::Result<()> {
    let body = user.strip_suffix('$').unwrap_or(user);
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-');
    if body.is_empty() || body.starts_with(['-', '.']) || !body.chars().all(plain) {
        anyhow::bail!("--user {user:?} is not a valid account name");
    }
    Ok(())
}

/// One double-quoted word of a systemd `ExecStart=` line. `$` needs no escape
/// because the line carries the `:` prefix.
pub(super) fn systemd_word(text: &str) -> String {
    let escaped = text
        .replace('\\', r"\\")
        .replace('"', "\\\"")
        .replace('%', "%%");
    format!("\"{escaped}\"")
}

/// Text of an XML element.
pub(super) fn xml_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// One single-quoted shell word.
pub(super) fn sh_word(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// The service command line is stored where every local user can read it, so
/// a service does not take the bootstrap password from it.
pub fn refuse_password_argument(args: &[String]) -> anyhow::Result<()> {
    let present = args
        .iter()
        .any(|a| a == "--bootstrap-password" || a.starts_with("--bootstrap-password="));
    if present {
        anyhow::bail!(
            "a service does not accept --bootstrap-password: its command line is readable \
             by local users. Remove it from the service (`sc qc shamir-server`), and set the \
             password with --bootstrap-password-stdin in a foreground run or use the \
             random token"
        );
    }
    Ok(())
}
