//! Per-case 30s watchdog and bounded (first 128 bytes) hex diagnostics for
//! the #2158 hostile-input tests.
//!
//! LIMITATION (stated per the prompt): an async watchdog (`tokio::time`)
//! can only fire while the watched future awaits; a CPU loop that never
//! awaits CANNOT be preempted by it. Pure-CPU decode work therefore runs on
//! a dedicated 32 MiB worker thread supervised by `recv_timeout`; on expiry
//! the test fails with the case name and input hex, but the worker thread
//! itself is detached and keeps running (it cannot be killed safely).

use std::sync::mpsc;
use std::thread;
use std::time::Duration;

pub(crate) const CASE_BUDGET: Duration = Duration::from_secs(30);

pub(crate) const DIAGNOSTIC_PREFIX_BYTES: usize = 128;

pub(crate) const WORKER_STACK_BYTES: usize = 32 * 1024 * 1024;

pub(crate) fn hex_head(input: &[u8]) -> String {
    let take = input.len().min(DIAGNOSTIC_PREFIX_BYTES);
    let mut out: String = input[..take].iter().map(|b| format!("{b:02x}")).collect();
    if input.len() > DIAGNOSTIC_PREFIX_BYTES {
        out.push_str("...(first ");
        out.push_str(&DIAGNOSTIC_PREFIX_BYTES.to_string());
        out.push_str(" of ");
        out.push_str(&input.len().to_string());
        out.push(')');
    }
    out
}

/// Run one awaitable case under the 30s watchdog; expiry panics with the
/// case name and the input hex (first 128 bytes).
pub(crate) async fn within_budget<F, T>(name: &str, input: &[u8], fut: F) -> T
where
    F: std::future::Future<Output = T>,
{
    let hex = hex_head(input);
    let name = name.to_string();
    match tokio::time::timeout(CASE_BUDGET, fut).await {
        Ok(value) => value,
        Err(_) => panic!("case {name}: 30s watchdog expired; input={hex}"),
    }
}

/// Run one pure-CPU case on a 32 MiB worker thread under the watchdog.
/// See the module docs for the preemption limitation.
pub(crate) fn run_in_big_stack_thread<F, T>(name: &str, input: &[u8], body: F) -> T
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    let hex = hex_head(input);
    let name = name.to_string();
    let (tx, rx) = mpsc::channel();
    let handle = thread::Builder::new()
        .stack_size(WORKER_STACK_BYTES)
        .spawn(move || {
            let _ = tx.send(body());
        })
        .expect("spawn decode worker thread");
    match rx.recv_timeout(CASE_BUDGET) {
        Ok(value) => {
            handle.join().expect("decode worker thread");
            value
        }
        Err(mpsc::RecvTimeoutError::Timeout) => {
            panic!(
                "case {name}: 30s watchdog expired; input={hex}; NOTE: an async \
                 watchdog cannot preempt a CPU loop that never awaits — the \
                 worker thread is abandoned, not killed"
            );
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            panic!("case {name}: worker thread panicked; input={hex}");
        }
    }
}
