//! Watchdog runner: every hostile case runs on a dedicated worker thread
//! with a 32 MiB stack and a 30-second deadline. The lane has no case that
//! decodes or hashes megabytes, so the heavy 20 s variant is not needed.
//!
//! A CPU loop that never awaits cannot be preempted by this watchdog: on
//! expiry the test fails with the case name, but the worker thread itself
//! keeps running detached (std threads cannot be killed).

use std::sync::mpsc;
use std::time::Duration;

use super::prng::hex_head;

pub(crate) const WATCHDOG: Duration = Duration::from_secs(30);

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
            "WATCHDOG EXPIRY (30s) in case '{name}'; input[{}]={:x}; hex(head)={}",
            input.len(),
            input.first().copied().unwrap_or(0),
            hex_head(input)
        );
    }
}
