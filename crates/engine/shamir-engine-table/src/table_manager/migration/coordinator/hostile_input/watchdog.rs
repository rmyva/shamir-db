//! Watchdog runner: every hostile case runs on a dedicated worker thread
//! with a 32 MiB stack and a 30-second deadline; the case body drives its
//! own current-thread tokio runtime. No case in these folders decodes or
//! hashes megabytes (Postcard's slice flavor compares a declared length with
//! the remaining input before taking or copying a slice, and the state
//! decoder also caps the whole input), so no heavy 20 s variant exists.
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
            "WATCHDOG EXPIRY (30s) in case '{name}'; len={}; hex(head)={}",
            input.len(),
            hex_head(input)
        );
    }
}
