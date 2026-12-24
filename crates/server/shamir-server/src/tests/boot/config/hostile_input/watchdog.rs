//! Watchdog runner: every hostile case runs on a dedicated worker thread
//! with a 32 MiB stack and a 30-second deadline. The lane has no case that
//! decodes or hashes megabytes, so the heavy 20 s variant is not needed.
//!
//! A CPU loop that never awaits cannot be preempted by this watchdog: on
//! expiry the test fails with the case name, but the worker thread itself
//! keeps running detached (std threads cannot be killed).

use std::any::Any;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use super::prng::hex_head;

pub(crate) const WATCHDOG: Duration = Duration::from_secs(30);

pub(crate) fn run_case<T: Send + 'static>(
    name: &str,
    input: &[u8],
    body: impl FnOnce() -> T + Send + 'static,
) -> T {
    let (done, rx) = mpsc::channel::<std::thread::Result<T>>();
    let worker_name = format!("hostile-{name}");
    std::thread::Builder::new()
        .name(worker_name)
        .stack_size(32 * 1024 * 1024)
        .spawn(move || {
            let result = catch_unwind(AssertUnwindSafe(body));
            let _ = done.send(result);
        })
        .expect("spawn watchdog worker");

    match rx.recv_timeout(WATCHDOG) {
        Ok(Ok(result)) => result,
        Ok(Err(payload)) => panic!(
            "WATCHDOG WORKER PANIC in case '{name}'; input[{}]={:x}; hex(head)={}; worker panic: {}",
            input.len(),
            input.first().copied().unwrap_or(0),
            hex_head(input),
            panic_message(payload.as_ref())
        ),
        Err(RecvTimeoutError::Timeout) => panic!(
            "WATCHDOG EXPIRY (30s) in case '{name}'; input[{}]={:x}; hex(head)={}",
            input.len(),
            input.first().copied().unwrap_or(0),
            hex_head(input)
        ),
        Err(RecvTimeoutError::Disconnected) => panic!(
            "WATCHDOG WORKER DISCONNECTED in case '{name}'; input[{}]={:x}; hex(head)={}",
            input.len(),
            input.first().copied().unwrap_or(0),
            hex_head(input)
        ),
    }
}

fn panic_message(payload: &(dyn Any + Send)) -> &str {
    if let Some(message) = payload.downcast_ref::<&'static str>() {
        message
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message
    } else {
        "non-string panic payload"
    }
}
