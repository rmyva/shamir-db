//! Watchdog runner: every hostile case runs on a dedicated worker thread
//! with a 32 MiB stack and a 30-second deadline; the case body builds its
//! own current-thread tokio runtime. No lane case decodes or hashes
//! megabytes, so the heavy 20 s variant is not needed here.
//!
//! A CPU loop that never awaits cannot be preempted by this watchdog: on
//! expiry the test fails with the case name, but the worker thread itself
//! keeps running detached (std threads cannot be killed).

use std::sync::mpsc;
use std::time::Duration;

use super::prng::hex_head;

pub(crate) const WATCHDOG: Duration = Duration::from_secs(30);

/// Runs `body` on a 32 MiB worker thread; the body must drive its own
/// current-thread runtime to completion (no runtime is shared across the
/// worker boundary).
pub(crate) fn run_case(name: &str, input: &[u8], body: impl FnOnce() + Send + 'static) {
    let (done, rx) = mpsc::channel::<()>();
    let worker_name = format!("hostile-{name}");
    std::thread::Builder::new()
        .name(worker_name)
        .stack_size(32 * 1024 * 1024)
        .spawn(move || {
            body();
            let _ = done.send(());
        })
        .expect("spawn watchdog worker");
    if rx.recv_timeout(WATCHDOG).is_err() {
        panic!(
            "WATCHDOG EXPIRY (30s) in case '{name}'; len={}; hex(head)={}",
            input.len(),
            hex_head(input)
        );
    }
}
