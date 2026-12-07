//! Hostile-input tests for the shell's two bounded line readers.
//!
//! Drives the REAL production code included in this test target via
//! `#[path]` (`mod shell` in `tests/admin/main.rs`): the secret reader
//! (`super::read_line_bounded`) and the interactive command-line reader
//! (`crate::shell::parser::run::run_scripted` with an in-memory `Cursor`,
//! quiet args, an explicit temp profile root and a terminal stub that
//! refuses any hidden prompt). Every case runs under the shared watchdog
//! helper and asserts its outcome — no result is discarded.

use std::ffi::OsString;
use std::io::Cursor;
use std::path::Path;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use zeroize::Zeroizing;

use crate::shell::output::ShellError;
use crate::shell::parser::run::run_scripted;
use crate::shell::terminal::secret::{HiddenLineSession, Terminal};

use super::read_line_bounded;

/// Interactive loop cap (`LINE_MAX_BYTES`, shell/parser/input.rs).
const LINE_CAP: usize = 8 * 1024;
/// Fixed synthetic marker bytes (test-only, not a real secret).
const MARKER: &[u8] = b"shamir-hostile-marker-0f41";

/// Watchdog wrapper for one synchronous case.
///
/// The case body runs on a dedicated worker thread with a 32 MiB stack
/// (deep or large-buffer cases) and must report completion within 2
/// seconds. Limitation, stated plainly: the watchdog can only observe
/// completion of the whole case — a CPU loop that never awaits cannot be
/// preempted by a thread watchdog; the expiry is a diagnostic, not a kill.
fn guarded(name: &str, body: impl FnOnce() + Send + 'static) {
    let label = name.to_string();
    let (tx, rx) = mpsc::channel::<()>();
    let worker = thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(move || {
            body();
            let _ = tx.send(());
        })
        .expect("watchdog worker spawns");
    match rx.recv_timeout(Duration::from_secs(2)) {
        Ok(()) => {
            if let Err(payload) = worker.join() {
                std::panic::resume_unwind(payload);
            }
        }
        Err(_) => panic!("case '{label}' exceeded the 2-second watchdog"),
    }
}

/// Terminal stub: any hidden read is the typed `SecretTerminal` refusal
/// (the command-line cases here must never reach the prompt path).
struct RefusingTerminal;

impl Terminal for RefusingTerminal {
    fn begin_hidden_read(&self) -> Result<Box<dyn HiddenLineSession + '_>, ShellError> {
        Err(ShellError::SecretTerminal)
    }
}

/// One scripted interactive session through the REAL production entry:
/// quiet args, explicit temp profile root, injected stdin/stderr.
fn scripted(input: Vec<u8>, root: &Path) -> (u8, String) {
    let mut reader = Cursor::new(input);
    let mut stderr: Vec<u8> = Vec::new();
    let terminal = RefusingTerminal;
    let code = run_scripted(
        [
            OsString::from("-q"),
            OsString::from("--profile"),
            OsString::from("fixture"),
        ],
        &mut reader,
        &mut stderr,
        &terminal,
        Some(root),
    );
    let stderr = String::from_utf8(stderr).expect("scripted stderr is UTF-8");
    (code, stderr)
}

/// Drive the real secret reader over an owned byte buffer, keeping the
/// production result type (`Zeroizing`) so its Debug is exercised too.
fn secret_line(payload: Vec<u8>) -> Result<Zeroizing<Vec<u8>>, ShellError> {
    let mut bytes = payload.into_iter();
    read_line_bounded(|| Ok(bytes.next()))
}

// ── RED ORACLE: post-refusal stream position of the secret reader ────

/// RED ORACLE (suspected production defect, kept red on purpose)
///
/// One shared iterator feeds TWO `read_line_bounded` calls: first an
/// oversized (cap+1) line terminated by LF, then a known next line. The
/// natural invariant is that after the typed `SecretTooLong` refusal the
/// reader has consumed the oversized line UP TO ITS LF, so the next call
/// reads exactly `next-line`. Source reading (shell/terminal/secret.rs,
/// refusal on the byte past `SECRET_MAX_BYTES`) says the LF is left
/// unconsumed, so the next call swallows the leftover byte + LF and
/// returns the WRONG line — this test documents that defect as a red
/// oracle; production code is deliberately not changed.
#[test]
fn red_secret_too_long_then_next_line_from_shared_iterator() {
    guarded(
        "red_secret_too_long_then_next_line_from_shared_iterator",
        || {
            let mut stream = vec![b'a'; super::SECRET_MAX_BYTES + 1];
            stream.push(b'\n');
            stream.extend_from_slice(b"next-line");
            let mut it = stream.into_iter();
            let first = read_line_bounded(|| Ok(it.next()));
            assert!(
                matches!(first, Err(ShellError::SecretTooLong)),
                "the cap+1 line must be refused with SecretTooLong"
            );
            let second = read_line_bounded(|| Ok(it.next()));
            assert!(
                matches!(second.as_ref(), Ok(secret) if secret.as_slice() == b"next-line"),
                "after SecretTooLong the next call must read only the next line"
            );
        },
    );
}

// ── GREEN: no marker bytes in Display / Debug ────────────────────────

/// Error Display/Debug (ShellError has no Display impl, so its Debug and
/// the typed `code()` string are the rendered surfaces) and the Debug of
/// the Ok result never contain the secret bytes (fixed synthetic marker),
/// on success and on the two refusal paths (too long, invalid).
#[test]
fn secret_errors_and_debug_never_leak_marker_bytes() {
    guarded("secret_errors_and_debug_never_leak_marker_bytes", || {
        let marker = String::from_utf8(MARKER.to_vec()).expect("marker is UTF-8");
        let ok = secret_line(
            MARKER
                .iter()
                .copied()
                .chain(b"\n".iter().copied())
                .collect(),
        )
        .expect("a valid capped secret is accepted");
        assert_eq!(ok.as_slice(), MARKER, "the secret is returned in full");
        let debugged = format!("{:?}", ok);
        assert!(
            !debugged.contains(&marker),
            "the Ok Debug output must not contain the marker: {debugged}"
        );
        let too_long = secret_line(
            MARKER
                .iter()
                .copied()
                .chain(vec![b'a'; super::SECRET_MAX_BYTES])
                .collect(),
        );
        assert!(
            matches!(&too_long, Err(err) if *err == ShellError::SecretTooLong),
            "the oversized marker line is refused with SecretTooLong"
        );
        // ShellError has NO Display impl; the rendered surfaces are the
        // Debug of the result and of the error plus the typed code/message.
        let rendered = format!(
            "{:?} | {:?} | {} | {}",
            &too_long,
            too_long.as_ref().unwrap_err(),
            ShellError::SecretTooLong.code(),
            ShellError::SecretTooLong.message(),
        );
        assert!(
            !rendered.contains(&marker),
            "the error Debug/Display must not contain the marker: {rendered}"
        );
        let invalid = secret_line(b"\xff\xfe\n".to_vec());
        assert!(
            matches!(invalid, Err(ShellError::InvalidSecret)),
            "non-UTF-8 content is a typed refusal"
        );
    });
}

// ── GREEN: the real interactive command-line reader ──────────────────

/// Control contrast for the drained-line cases: a VALID line holding an
/// unknown command DOES reach the parser and yields a `usage` record on
/// the captured stderr, and `quit` then exits 0.
#[test]
fn cmdline_valid_unknown_command_yields_usage_then_quit() {
    guarded(
        "cmdline_valid_unknown_command_yields_usage_then_quit",
        || {
            let root = tempfile::tempdir().expect("temp profile root");
            let (code, stderr) = scripted(b"bogus\nquit\n".to_vec(), root.path());
            assert_eq!(code, 0, "quit exits 0 after a handled command");
            assert!(
                stderr.contains("usage"),
                "an accepted line with an unknown command reports usage: {stderr}"
            );
        },
    );
}

/// A line of cap-1 bytes is read as one command line (usage record), the
/// following `quit` line is read separately and exits 0.
#[test]
fn cmdline_line_cap_minus_one_reads_then_quit() {
    guarded("cmdline_line_cap_minus_one_reads_then_quit", || {
        let root = tempfile::tempdir().expect("temp profile root");
        let mut input = vec![b'a'; LINE_CAP - 1];
        input.extend_from_slice(b"\nquit\n");
        let (code, stderr) = scripted(input, root.path());
        assert_eq!(code, 0, "quit exits 0 after the cap-1 line");
        assert!(
            stderr.contains("usage"),
            "the cap-1 line is accepted and parsed as a command: {stderr}"
        );
    });
}

/// A line of exactly cap bytes is still accepted as one command line.
#[test]
fn cmdline_line_cap_exact_reads_then_quit() {
    guarded("cmdline_line_cap_exact_reads_then_quit", || {
        let root = tempfile::tempdir().expect("temp profile root");
        let mut input = vec![b'a'; LINE_CAP];
        input.extend_from_slice(b"\nquit\n");
        let (code, stderr) = scripted(input, root.path());
        assert_eq!(code, 0, "quit exits 0 after the exact-cap line");
        assert!(
            stderr.contains("usage"),
            "the exact-cap line is accepted and parsed as a command: {stderr}"
        );
    });
}

/// A cap+1 line is refused and DRAINED: no usage record for it, and the
/// following `quit` line is read cleanly (exit 0) — the contrast control
/// above shows an accepted bad line would have produced `usage`.
#[test]
fn cmdline_line_cap_plus_one_drained_then_quit() {
    guarded("cmdline_line_cap_plus_one_drained_then_quit", || {
        let root = tempfile::tempdir().expect("temp profile root");
        let mut input = vec![b'a'; LINE_CAP + 1];
        input.extend_from_slice(b"\nquit\n");
        let (code, stderr) = scripted(input, root.path());
        assert_eq!(code, 0, "the drained line must not stop the loop");
        assert!(
            !stderr.contains("usage"),
            "the cap+1 line is drained, never parsed as a command: {stderr}"
        );
    });
}

/// A 1 MiB line with no LF, ending at EOF: refused as oversize, the loop
/// then sees clean EOF and exits 0 without a usage record.
#[test]
fn cmdline_line_one_mib_no_lf_eof_drained() {
    guarded("cmdline_line_one_mib_no_lf_eof_drained", || {
        let root = tempfile::tempdir().expect("temp profile root");
        let input = vec![b'a'; 1024 * 1024];
        let (code, stderr) = scripted(input, root.path());
        assert_eq!(code, 0, "clean EOF after the drained oversize line exits 0");
        assert!(
            !stderr.contains("usage"),
            "the 1 MiB line is refused and drained, never parsed: {stderr}"
        );
    });
}

/// A NUL byte inside a line is a refused control byte: the line is drained
/// (no usage record) and the following `quit` line is read.
#[test]
fn cmdline_line_with_nul_drained_then_quit() {
    guarded("cmdline_line_with_nul_drained_then_quit", || {
        let root = tempfile::tempdir().expect("temp profile root");
        let (code, stderr) = scripted(b"a\x00b\nquit\n".to_vec(), root.path());
        assert_eq!(code, 0, "the loop continues after the refused line");
        assert!(
            !stderr.contains("usage"),
            "the NUL-bearing line is drained, never parsed: {stderr}"
        );
    });
}

/// Invalid UTF-8 content is a refusal: the line is drained (no usage
/// record) and the following `quit` line is read.
#[test]
fn cmdline_line_invalid_utf8_drained_then_quit() {
    guarded("cmdline_line_invalid_utf8_drained_then_quit", || {
        let root = tempfile::tempdir().expect("temp profile root");
        let mut input = b"\xff\xfe".to_vec();
        input.extend_from_slice(b"\nquit\n");
        let (code, stderr) = scripted(input, root.path());
        assert_eq!(code, 0, "the loop continues after the refused line");
        assert!(
            !stderr.contains("usage"),
            "the invalid-UTF-8 line is drained, never lossy-parsed: {stderr}"
        );
    });
}

/// A lone CR at EOF (no LF ever follows): the CR ends the partial line,
/// which is empty, so the loop then sees clean EOF and exits 0. CRLF-
/// terminated content is covered separately below.
#[test]
fn cmdline_line_lone_cr_at_eof_clean_eof() {
    guarded("cmdline_line_lone_cr_at_eof_clean_eof", || {
        let root = tempfile::tempdir().expect("temp profile root");
        let (code, stderr) = scripted(b"\r".to_vec(), root.path());
        assert_eq!(code, 0, "the lone CR at EOF does not stop the loop");
        assert!(
            !stderr.contains("usage"),
            "the lone CR ends an empty line that is skipped: {stderr}"
        );
    });
}

/// A CRLF terminator is stripped: the content becomes a real command line
/// (usage record for the unknown command), then `quit` exits 0.
#[test]
fn cmdline_line_crlf_terminator_stripped() {
    guarded("cmdline_line_crlf_terminator_stripped", || {
        let root = tempfile::tempdir().expect("temp profile root");
        let (code, stderr) = scripted(b"bogus\r\nquit\n".to_vec(), root.path());
        assert_eq!(code, 0, "quit exits 0 after the CRLF-terminated line");
        assert!(
            stderr.contains("usage"),
            "CRLF is stripped so the content parses as a command: {stderr}"
        );
    });
}

/// A lone ESC byte is a refused control byte: the line is drained (no
/// usage record) and the following `quit` line is read.
#[test]
fn cmdline_line_lone_esc_drained_then_quit() {
    guarded("cmdline_line_lone_esc_drained_then_quit", || {
        let root = tempfile::tempdir().expect("temp profile root");
        let (code, stderr) = scripted(b"\x1b\nquit\n".to_vec(), root.path());
        assert_eq!(code, 0, "the loop continues after the refused line");
        assert!(
            !stderr.contains("usage"),
            "the ESC-bearing line is drained, never parsed: {stderr}"
        );
    });
}

/// A very long run of whitespace inside the cap (a valid line with zero
/// tokens) is silently skipped, then `quit` exits 0 with no records.
#[test]
fn cmdline_line_long_whitespace_skipped_then_quit() {
    guarded("cmdline_line_long_whitespace_skipped_then_quit", || {
        let root = tempfile::tempdir().expect("temp profile root");
        let mut input = vec![b' '; LINE_CAP - 192];
        input.extend_from_slice(b"\nquit\n");
        let (code, stderr) = scripted(input, root.path());
        assert_eq!(code, 0, "a whitespace-only line does not stop the loop");
        assert!(
            stderr.trim().is_empty(),
            "a whitespace-only line yields no records: '{stderr}'"
        );
    });
}

/// An oversized line is drained and the NEXT line is still read correctly:
/// `quit` on the next line exits 0, and no usage record exists for the
/// drained line (contrast control: a valid bad line yields `usage`).
#[test]
fn cmdline_oversize_drained_then_next_quit_line() {
    guarded("cmdline_oversize_drained_then_next_quit_line", || {
        let root = tempfile::tempdir().expect("temp profile root");
        let mut input = vec![b'x'; LINE_CAP + 64];
        input.extend_from_slice(b"\nquit\n");
        let (code, stderr) = scripted(input, root.path());
        assert_eq!(
            code, 0,
            "the next line after the drain is read: quit exits 0"
        );
        assert!(
            !stderr.contains("usage"),
            "the oversize line is drained, never parsed as a command: {stderr}"
        );
    });
}
