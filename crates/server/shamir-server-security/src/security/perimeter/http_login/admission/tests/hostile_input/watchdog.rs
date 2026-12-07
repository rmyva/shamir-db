//! Watchdog: every hostile case runs on a dedicated 32 MiB worker thread with
//! a 2-second deadline. Expiry fails the test with the case name and input
//! hex. Honest limitation: a CPU loop that never awaits CANNOT be preempted by
//! this watchdog — expiry only reports; the detached worker keeps running
//! until process exit and only delays the test binary's shutdown.
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

const STACK_BYTES: usize = 32 * 1024 * 1024;
const LIMIT: Duration = Duration::from_secs(2);

/// Runs one hostile case under the watchdog and returns its outcome.
pub fn run<R: Send + 'static>(
    case: &str,
    input: &[u8],
    body: impl FnOnce() -> R + Send + 'static,
) -> R {
    let (tx, rx) = mpsc::sync_channel(1);
    let label = case.to_owned();
    let input_hex = super::harness::hex_head(input);
    thread::Builder::new()
        .stack_size(STACK_BYTES)
        .name("hostile-case".into())
        .spawn(move || {
            // Intentional cancellation path: if the watchdog times out first,
            // the main thread panics and `rx` is dropped, so this send fails
            // with a SendError. The case is already reported as expired, so
            // discarding the Result is deliberate, not an ignored error.
            let _ = tx.send(body());
        })
        .expect("spawn case worker");
    match rx.recv_timeout(LIMIT) {
        Ok(value) => value,
        Err(_) => panic!(
            "watchdog expiry (cannot preempt a non-awaiting CPU loop): case={label} input={input_hex}"
        ),
    }
}
