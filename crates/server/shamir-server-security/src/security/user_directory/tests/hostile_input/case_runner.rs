//! Per-case 30-second watchdog. NOTE: a CPU loop that never awaits cannot be
//! preempted by this watchdog; the expiry then fails the test from the
//! coordinating thread, and the stuck worker thread leaks by design.

use std::sync::mpsc;
use std::time::Duration;

/// Per-case watchdog budget.
pub(crate) const WATCHDOG: Duration = Duration::from_secs(30);
/// Decode workers get a large stack for hostile input.
const CASE_THREAD_STACK: usize = 32 * 1024 * 1024;
/// Hex prefix length in failure messages.
const MAX_HEX_IN_MESSAGE: usize = 128;

enum CaseOutcome {
    Done,
    Panicked(String),
}

/// Hex of at most the first 128 input bytes, for assertion messages.
pub(crate) fn hex_prefix(input: &[u8]) -> String {
    let mut text = hex::encode(&input[..input.len().min(MAX_HEX_IN_MESSAGE)]);
    if input.len() > MAX_HEX_IN_MESSAGE {
        text.push_str("...(truncated)");
    }
    text
}

/// Run one synchronous case on a 32 MiB worker thread under the watchdog.
pub(crate) fn run_case(
    name: &str,
    offset: usize,
    byte: u8,
    input: &[u8],
    case: impl FnOnce() + Send + 'static,
) {
    let (sender, receiver) = mpsc::channel::<CaseOutcome>();
    let label = name.to_string();
    let hex = hex_prefix(input);
    let handle = std::thread::Builder::new()
        .stack_size(CASE_THREAD_STACK)
        .spawn(move || {
            let outcome = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(case)) {
                Ok(()) => CaseOutcome::Done,
                Err(payload) => CaseOutcome::Panicked(format!("{payload:?}")),
            };
            let _ = sender.send(outcome);
        })
        .expect("spawn case thread");
    match receiver.recv_timeout(WATCHDOG) {
        Ok(CaseOutcome::Done) => {}
        Ok(CaseOutcome::Panicked(message)) => {
            panic!("case {label} panicked: {message}; input(hex, <=128): {hex}")
        }
        Err(_) => panic!(
            "watchdog expired after {WATCHDOG:?}: case {label} off {offset} \
             byte {byte:#04x}; input(hex, <=128): {hex}; a CPU loop that \
             never awaits cannot be preempted by this watchdog"
        ),
    }
    handle.join().expect("case thread finished");
}
