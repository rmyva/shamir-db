//! Final stdout delivery of the offline commands (report #2697) and the
//! best-effort stderr paths (report #2698).

use std::io::{self, Write};

use super::{emit_final_report_to, panic_exit};
use shamir_server::runtime::PANIC_EXIT_CODE;

/// Writer that fails every `write` (a closed pipe / full volume).
struct BrokenWrite;

impl Write for BrokenWrite {
    fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
        Err(io::Error::from(io::ErrorKind::BrokenPipe))
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Writer that accepts `write` but fails every `flush`.
struct BrokenFlush(Vec<u8>);

impl Write for BrokenFlush {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Err(io::Error::from(io::ErrorKind::BrokenPipe))
    }
}

#[test]
fn failed_final_stdout_write_is_exit_one_with_completed_context() {
    let mut err = Vec::new();
    let code = emit_final_report_to(
        &mut BrokenWrite,
        &mut err,
        "logical-export verified: 3 items, 10 bytes",
        "the logical export",
    );
    assert_eq!(code, 1);
    let note = String::from_utf8(err).unwrap();
    assert!(note.contains("the final stdout write failed"), "{note}");
    assert!(note.contains("the logical export"), "{note}");
    assert!(note.contains("already completed"), "{note}");
    assert!(note.contains("exit 1"), "{note}");
    assert!(!note.contains("shutdown"), "{note}");
    assert!(!note.contains("panicked"), "{note}");
}

#[test]
fn failed_final_stdout_flush_is_exit_one_too() {
    let mut err = Vec::new();
    let code = emit_final_report_to(
        &mut BrokenFlush(Vec::new()),
        &mut err,
        "logical-import app published: 1 items, 2 bytes, access settings [owner]",
        "the logical import",
    );
    assert_eq!(code, 1);
    let note = String::from_utf8(err).unwrap();
    assert!(note.contains("the logical import"), "{note}");
    assert!(note.contains("already completed"), "{note}");
}

#[test]
fn broken_stderr_does_not_panic_and_still_exits_one() {
    let code = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        emit_final_report_to(
            &mut BrokenWrite,
            &mut BrokenWrite,
            "line",
            "the logical export",
        )
    }))
    .expect("no panic with a broken stderr");
    assert_eq!(code, 1);
}

#[test]
fn healthy_stdout_delivers_the_report_and_exits_zero() {
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = emit_final_report_to(
        &mut out,
        &mut err,
        "logical-export verified: 3 items, 10 bytes",
        "the logical export",
    );
    assert_eq!(code, 0);
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "logical-export verified: 3 items, 10 bytes\n"
    );
    assert!(err.is_empty());
}

#[test]
fn panic_handler_with_broken_stderr_maps_to_panic_exit_code_and_abnormal_flag() {
    let (code, abnormal) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        panic_exit(&mut BrokenWrite)
    }))
    .expect("the panic arm must not panic on a broken stderr");
    assert_eq!(code, PANIC_EXIT_CODE);
    assert!(abnormal);
}
