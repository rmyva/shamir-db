//! Panic catcher and deadline harness for the logical-dump hostile-input
//! suite. Allocation accounting comes from the crate's single shared
//! counting allocator (`crate::tests::boot::config::hostile_input::alloc`)
//! — this binary has exactly one `#[global_allocator]`, so this harness
//! never installs its own. Accounting is thread-local: each probe runs on a
//! worker thread whose report is awaited with a channel timeout, so a hung
//! decoder is reported as a timeout failure; such a worker is detached and
//! leaks for the rest of the process (std offers no safe way to kill it).
//! The worker thread starts at zero live bytes, so the allocator's
//! thread-local peak is a true live-bytes cap for the case. The budget
//! spans the whole worker run (fixture setup, decode or import, and
//! cleanup), not only the decoder call.

use std::cell::RefCell;
use std::io::Cursor;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use shamir_sync::replication_seed::{decode_value, verify_dump_with_diagnostics};

use crate::tests::boot::config::hostile_input::alloc::peak_live;

/// Observed decoder cap: `FRAME_LIMIT = 16 MiB`
/// (shamir-sync replication_seed codec.rs) bounds the single pre-checksum
/// allocation of header (reader.rs) and frame (frame.rs) buffers; the
/// bound allows one such buffer plus overhead. Scope: the whole worker run
/// (setup included), not only the decoder.
pub(crate) const ALLOC_BOUND_BYTES: u64 = 32 * 1024 * 1024;
/// Every hostile case must refuse within this budget.
pub(crate) const CASE_BUDGET: Duration = Duration::from_millis(2000);
/// Hostile input is shown at most as this many hex bytes on failure.
pub(crate) const HEX_HEAD_BYTES: usize = 128;

thread_local! {
    static FAILURES: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// Fails the calling test when its own hostile cases recorded a problem.
/// Storage is thread-local, so parallel tests cannot contaminate each other.
pub(crate) fn assert_clean(suite: &str) {
    let mut failures: Vec<String> =
        FAILURES.with(|failures| failures.borrow_mut().drain(..).collect());
    failures.sort();
    assert!(
        failures.is_empty(),
        "hostile-input suite '{suite}' produced panics, hangs, refusals-missing or over-allocation:\n{}",
        failures.join("\n")
    );
}

/// Runs one hostile case on a worker thread: panic guard, refusal oracle,
/// 2 s channel-timeout deadline and thread-local peak-allocation bound.
/// `worker` must return `true` only when hostile input decoded as valid;
/// a timeout records a failure and detaches the worker. On success the
/// worker's value is returned for further typed assertions.
pub(crate) fn guarded<R, W, J>(
    name: &str,
    offset: usize,
    byte: u8,
    input: &[u8],
    worker: W,
    judge: J,
) -> Option<R>
where
    R: Send + 'static,
    W: FnOnce() -> R + Send + 'static,
    J: FnOnce(&Result<R, String>, Duration, u64) -> Vec<String> + Send + 'static,
{
    let (sender, receiver) = channel();
    thread::spawn(move || {
        let started = Instant::now();
        let outcome = catch_unwind(AssertUnwindSafe(worker));
        let elapsed = started.elapsed();
        let peak = peak_live() as u64;
        let outcome = outcome.map_err(|_| "panic".to_string());
        let _ = sender.send((outcome, elapsed, peak));
    });
    let (outcome, elapsed, peak) = match receiver.recv_timeout(CASE_BUDGET) {
        Ok(report) => report,
        Err(RecvTimeoutError::Timeout) => {
            record(
                name,
                offset,
                byte,
                input,
                "worker exceeded the deadline; decoder may hang; worker detached",
            );
            return None;
        }
        Err(RecvTimeoutError::Disconnected) => {
            record(
                name,
                offset,
                byte,
                input,
                "worker channel closed unexpectedly",
            );
            return None;
        }
    };
    let before = FAILURES.with(|failures| failures.borrow().len());
    let problems = judge(&outcome, elapsed, peak);
    for problem in problems {
        record(name, offset, byte, input, &problem);
    }
    let added = FAILURES.with(|failures| failures.borrow().len()) - before;
    match outcome {
        Ok(value) if added == 0 => Some(value),
        _ => None,
    }
}

/// Standard judge for hostile decodes: refusal required, budget, bound.
pub(crate) fn hostile_judge(
    outcome: &Result<bool, String>,
    elapsed: Duration,
    peak: u64,
) -> Vec<String> {
    let mut problems = Vec::new();
    match outcome {
        Err(problem) => problems.push(problem.clone()),
        Ok(decoded) if *decoded => problems.push("hostile input decoded as valid".to_string()),
        Ok(_) => {}
    }
    if elapsed > CASE_BUDGET {
        problems.push(format!("elapsed {elapsed:?} exceeds {CASE_BUDGET:?}"));
    }
    if peak > ALLOC_BOUND_BYTES {
        problems.push(format!("peak {peak} bytes exceeds {ALLOC_BOUND_BYTES}"));
    }
    problems
}

/// Hostile artifact case decoded by the verifier; must be refused.
pub(crate) fn run_case(name: &str, offset: usize, byte: u8, input: Vec<u8>) {
    let diagnostic = input.clone();
    guarded(
        name,
        offset,
        byte,
        &diagnostic,
        move || verify_dump_with_diagnostics(Cursor::new(input.as_slice())).is_ok(),
        hostile_judge,
    );
}

/// Hostile canonical value case decoded by the value decoder; must refuse.
pub(crate) fn run_value_case(name: &str, depth: usize, input: Vec<u8>) {
    let diagnostic = input.clone();
    guarded(
        name,
        depth,
        0,
        &diagnostic,
        move || decode_value(input.as_slice()).is_ok(),
        hostile_judge,
    );
}

fn record(name: &str, offset: usize, byte: u8, input: &[u8], problem: &str) {
    FAILURES.with(|failures| {
        failures.borrow_mut().push(format!(
            "{name} offset {offset} byte {byte:#04x} {problem}: {}",
            hex_head(input)
        ))
    });
}

pub(crate) fn hex_head(bytes: &[u8]) -> String {
    let head = bytes.len().min(HEX_HEAD_BYTES);
    let mut text = String::with_capacity(head * 3 + 16);
    for byte in &bytes[..head] {
        text.push_str(&format!("{byte:02x} "));
    }
    if bytes.len() > head {
        text.push_str("...");
    }
    text
}
