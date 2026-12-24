//! Shared hostile-case harness for `RecordId`-facing tests: watchdog
//! worker threads and hex rendering.
//!
//! The watchdog cannot preempt a CPU loop that never awaits; it only fails
//! the test when the worker thread misses the deadline. On timeout the
//! worker is detached, never joined: a non-cooperative loop cannot be
//! killed safely from the harness, so we fail the test immediately instead
//! of deadlocking on `join`; the detached thread is reaped when the test
//! process exits.

use std::panic;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

pub(crate) const WATCHDOG: Duration = Duration::from_secs(30);
const WORKER_STACK: usize = 32 * 1024 * 1024;
const HEX_INPUT_MAX: usize = 128;

/// Renders at most the first 128 bytes of `input` as hex for failure text.
pub(crate) fn input_hex(input: &[u8]) -> String {
    let take = input.len().min(HEX_INPUT_MAX);
    let mut out = String::new();
    for byte in &input[..take] {
        out.push_str(&format!("{:02x}", byte));
    }
    if input.len() > take {
        out.push_str("...(truncated)");
    }
    out
}

/// Runs ONE hostile case on a dedicated large-stack worker thread.
/// The body must contain exactly one parser entry invocation.
/// `diag_hex` is the hex of the ACTUAL tested input (truncated at 128 input
/// bytes), passed owned so callers can move that same input into the body.
/// `body` returns `Err(detail)` when the case's oracle fails; on watchdog
/// expiry the test fails naming the case and the input hex, and the worker
/// is detached (see module comment).
pub(crate) fn run_case(
    name: &str,
    diag_hex: String,
    body: impl FnOnce() -> Result<(), String> + Send + 'static,
) {
    let (tx, rx) = mpsc::channel::<Result<(), String>>();
    let worker = thread::Builder::new()
        .name(name.to_string())
        .stack_size(WORKER_STACK)
        .spawn(move || {
            let outcome = panic::catch_unwind(panic::AssertUnwindSafe(body))
                .unwrap_or_else(|e| Err(format!("case panicked: {e:?}")));
            let _ = tx.send(outcome);
            // Without a receiver the worker never blocks on send; if the
            // watchdog already expired the outcome is dropped with the
            // detached thread instead of leaking a blocked sender.
        })
        .expect("spawn hostile-case worker");
    match rx.recv_timeout(WATCHDOG) {
        Ok(Ok(())) => {}
        Ok(Err(detail)) => {
            let _ = worker.join();
            panic!("hostile case '{name}' failed: {detail}; input hex: {diag_hex}");
        }
        Err(mpsc::RecvTimeoutError::Timeout) => {
            // Detach: never join a worker that may be spinning in a
            // non-cooperative CPU loop (join would deadlock the test).
            panic!(
                "hostile case '{name}' did not terminate within {WATCHDOG:?}; input hex: {diag_hex}",
            );
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            let _ = worker.join();
            panic!("hostile case '{name}' worker died without a verdict");
        }
    }
    let _ = worker.join();
}
