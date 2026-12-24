//! Per-case execution oracle: every hostile case runs on its own worker
//! thread so (a) a panic is caught and named without killing the test
//! process, (b) the per-thread allocation window is fresh, and (c) a hung
//! case fails the test at the deadline instead of hanging CI. A case that
//! times out deliberately leaks its worker thread (a process-global
//! deadline or a killable child would need a harness this test binary does
//! not have); the leak only happens on a failure, and the test fails with
//! the case name either way.
//!
//! Peak live bytes are recorded, not bounded: the decoder declares no
//! allocation cap of its own, so no test-chosen threshold is imposed —
//! observed peaks are reported as data instead.
use std::panic::AssertUnwindSafe;
use std::sync::mpsc;
use std::time::Duration;

use super::alloc_counter;

pub const CASE_DEADLINE: Duration = Duration::from_secs(30);

/// First `max` bytes of `input` as hex, for failure messages.
pub fn hex_prefix(input: &[u8], max: usize) -> String {
    let take = input.len().min(max);
    input[..take].iter().map(|b| format!("{b:02x}")).collect()
}

fn panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        return (*text).to_owned();
    }
    if let Some(text) = payload.downcast_ref::<String>() {
        return text.clone();
    }
    "opaque panic payload".to_owned()
}

/// Run one case. `case` receives a copy of the input and returns `Err`
/// with the failing offset/byte/detail when a property other than
/// panic/time is violated. On success returns the case's observed peak
/// live bytes (recorded and reported by the caller as data — the decoder
/// declares no allocation cap, so no bound is asserted); on panic,
/// property violation or timeout the test panics with the case name and
/// the input's <=128-byte hex prefix.
pub fn run_case(
    label: &str,
    input: &str,
    case: impl FnOnce(String) -> Result<(), String> + Send + 'static,
) -> usize {
    let owned = input.to_owned();
    let (tx, rx) = mpsc::channel::<Result<usize, String>>();
    let _worker = std::thread::spawn(move || {
        let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| case(owned.clone())));
        let peak = alloc_counter::peak_live();
        let reported = match outcome {
            Ok(Ok(())) => Ok(peak),
            Ok(Err(detail)) => Err(detail),
            Err(payload) => Err(format!("PANIC: {}", panic_message(payload))),
        };
        let _ = tx.send(reported);
    });
    let hex = hex_prefix(input.as_bytes(), 128);
    match rx.recv_timeout(CASE_DEADLINE) {
        Ok(Ok(peak)) => peak,
        Ok(Err(detail)) => {
            panic!("case {label} FAILED: {detail}; offset/byte see detail; input hex: {hex}")
        }
        Err(mpsc::RecvTimeoutError::Timeout) => panic!(
            "case {label} exceeded the {} s per-case deadline (hang); input hex: {hex}",
            CASE_DEADLINE.as_secs()
        ),
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            panic!("case {label}: worker exited without reporting; input hex: {hex}");
        }
    }
}
