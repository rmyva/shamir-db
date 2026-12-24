//! Case runner: 30-second watchdog plus bounded hex diagnostics.
//!
//! LIMITATION (stated plainly): the watchdog detects a case that overruns
//! 30 s and fails the test, but it CANNOT preempt a pure-CPU loop that
//! never awaits — the spawned worker thread keeps burning CPU after the
//! test reports failure; only the test verdict is bounded, not the thread.

use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::thread;
use std::time::Duration;

const WATCHDOG: Duration = Duration::from_secs(30);
const HEX_LIMIT: usize = 128;
const WORKER_STACK: usize = 32 * 1024 * 1024;

/// Hex-encode at most `HEX_LIMIT` leading bytes of `bytes`.
pub(crate) fn hex_prefix(bytes: &[u8]) -> String {
    let take = bytes.len().min(HEX_LIMIT);
    let mut out = String::with_capacity(take * 3 + 1);
    for byte in &bytes[..take] {
        out.push_str(&format!("{byte:02x} "));
    }
    if bytes.len() > take {
        out.push_str("...(truncated)");
    }
    out.trim_end().to_string()
}

/// Run `case` on a 32 MiB worker thread under a 30 s watchdog.
///
/// On expiry the test panics with the case name and the input as bounded
/// hex; a worker panic is resumed on the test thread so its message
/// surfaces verbatim.
pub(crate) fn run_case(
    name: &str,
    input_len: usize,
    input_hex: &str,
    case: impl FnOnce() + Send + 'static,
) {
    let (done_tx, done_rx) =
        std::sync::mpsc::channel::<Result<(), Box<dyn std::any::Any + Send>>>();
    let worker = thread::Builder::new()
        .name(format!("hostile-case-{name}"))
        .stack_size(WORKER_STACK)
        .spawn(move || {
            let outcome = catch_unwind(AssertUnwindSafe(case));
            done_tx.send(outcome).ok();
        })
        .expect("spawn hostile-input case worker");
    match done_rx.recv_timeout(WATCHDOG) {
        Ok(Ok(())) => {}
        Ok(Err(payload)) => resume_unwind(payload),
        Err(_) => panic!(
            "hostile-input case '{name}' exceeded the 30s watchdog; input({input_len} bytes) = \
             [{input_hex}]; NOTE: a CPU loop that never awaits cannot be preempted by this \
             watchdog"
        ),
    }
    let _ = worker;
}
