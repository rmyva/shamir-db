//! Per-case support (properties 5, 6, 8): counting allocator, 30-second
//! watchdog, failure diagnostics.
//!
//! Allocation counting: a crate-wide search found NO `#[global_allocator]`
//! anywhere in `shamir-engine-repo` before this suite (checked 2026-12-07;
//! only sibling test binaries in other crates declare one). This is the
//! test binary's single allocator and counts bytes ONLY on the thread that
//! armed a case, so parallel tests cannot disturb a measurement.
//!
//! LIMITATION, stated plainly: a case that spins on the CPU without
//! awaiting or blocking CANNOT be preempted by this watchdog. On expiry
//! the test thread panics with the case name and input hex, but the worker
//! thread keeps running detached until the process exits.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

thread_local! {
    static ARMED: Cell<bool> = const { Cell::new(false) };
    static BYTES: Cell<u64> = const { Cell::new(0) };
    static ALLOCS: Cell<u64> = const { Cell::new(0) };
    static LARGE_ALLOCS: Cell<u64> = const { Cell::new(0) };
}

/// Counts only while a case guard is alive on its own worker thread.
pub struct CaseAlloc;

pub struct CaseAllocGuard;

impl CaseAlloc {
    pub fn arm() -> CaseAllocGuard {
        ARMED.with(|armed| armed.set(true));
        CaseAllocGuard
    }
}

impl Drop for CaseAllocGuard {
    fn drop(&mut self) {
        ARMED.with(|armed| armed.set(false));
    }
}

/// Bytes allocated on the calling thread since [`CaseAlloc::arm`].
pub fn allocated_bytes() -> u64 {
    BYTES.with(|bytes| bytes.get())
}

/// Large allocations on the calling thread since [`CaseAlloc::arm`].
/// The 4 KiB threshold excludes validation-error strings while identifying
/// the per-element Vec reservations in hostile event/op policy bodies.
pub fn large_allocation_count() -> u64 {
    LARGE_ALLOCS.with(|count| count.get())
}

pub struct CountingAllocator;

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if ARMED.with(|armed| armed.get()) {
            BYTES.with(|bytes| bytes.set(bytes.get() + layout.size() as u64));
            ALLOCS.with(|count| count.set(count.get() + 1));
            if layout.size() >= 4096 {
                LARGE_ALLOCS.with(|count| count.set(count.get() + 1));
            }
        }
        System.alloc(layout)
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        System.dealloc(ptr, layout)
    }
}

#[global_allocator]
static CASE_COUNTING_ALLOCATOR: CountingAllocator = CountingAllocator;

/// Per-case budget.
pub const WATCHDOG: Duration = Duration::from_secs(30);
/// Worker stacks are oversized so deep producer/decoder recursion (row
/// nesting far beyond the documented bound) is not a stack overflow before
/// the decoder's own limit fires.
const WORKER_STACK: usize = 32 * 1024 * 1024;
const HEX_LIMIT: usize = 128;

/// Runs one synchronous case on a fresh 32 MiB worker thread under the
/// watchdog, with allocation counting armed on that thread only. Panics of
/// the body are converted to input-rich diagnostics on the test thread.
pub fn run_case<T, F>(name: &str, input: &[u8], body: F) -> T
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    run_case_within(name, input, WATCHDOG, body)
}

/// [`run_case`] with an explicit budget, for a case whose honest cost scales
/// with its input (a multi-MiB body decoded element by element in an
/// unoptimized test build).
pub fn run_case_within<T, F>(name: &str, input: &[u8], budget: Duration, body: F) -> T
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let name = name.to_string();
    let input: Vec<u8> = input.to_vec();
    let (done, wait) = mpsc::channel::<()>();
    let worker = thread::Builder::new()
        .name(name.clone())
        .stack_size(WORKER_STACK)
        .spawn(move || {
            let _armed = CaseAlloc::arm();
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(body));
            let _ = done.send(());
            result
        })
        .expect("spawn decode worker");
    match wait.recv_timeout(budget) {
        Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => match worker.join() {
            Ok(Ok(value)) => value,
            Ok(Err(panic)) => {
                let why = if let Some(message) = panic.downcast_ref::<String>() {
                    message.clone()
                } else if let Some(message) = panic.downcast_ref::<&'static str>() {
                    (*message).to_string()
                } else {
                    "non-string panic payload".to_string()
                };
                case_fail(&name, 0, input.first().copied().unwrap_or(0), &input, &why)
            }
            Err(panic) => {
                let why = if let Some(message) = panic.downcast_ref::<String>() {
                    message.clone()
                } else if let Some(message) = panic.downcast_ref::<&'static str>() {
                    (*message).to_string()
                } else {
                    "non-string panic payload".to_string()
                };
                case_fail(&name, 0, input.first().copied().unwrap_or(0), &input, &why)
            }
        },
        Err(mpsc::RecvTimeoutError::Timeout) => {
            panic!(
                "watchdog: case '{}' exceeded {:?} at offset 0 byte {:#04x}; input(hex, <=128): {}",
                name,
                budget,
                input.first().copied().unwrap_or(0),
                hex_prefix(&input)
            );
        }
    }
}

/// Failure diagnostic: case name, offset, offending byte, input hex.
pub fn case_fail(name: &str, offset: usize, byte: u8, input: &[u8], why: &str) -> ! {
    panic!(
        "case '{}' failed at offset {} byte {:#04x}: {}; input(hex, <=128): {}",
        name,
        offset,
        byte,
        why,
        hex_prefix(input)
    );
}

pub fn hex_prefix(bytes: &[u8]) -> String {
    let limit = bytes.len().min(HEX_LIMIT);
    let mut out = String::with_capacity(limit * 3 + 4);
    for byte in &bytes[..limit] {
        out.push_str(&format!("{byte:02x} "));
    }
    if bytes.len() > limit {
        out.push_str("...");
    }
    out
}
