//! Test support for the hostile-input tests: the 30-second case watchdog and
//! the test-only counting allocator.
//!
//! There is no `#[global_allocator]` anywhere in shamir-sync (sources or
//! tests), so allocation measurement must install one; it wraps
//! [`std::alloc::System`] and counts bytes only while the current thread is
//! armed, via thread-local state (const-initialized, so the hot path never
//! allocates TLS storage). Only the small RAII/count helpers are public; the
//! allocator type and the `#[global_allocator]` registration are private.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

struct Counting;

thread_local! {
    static ARMED: Cell<bool> = const { Cell::new(false) };
    static BYTES: Cell<u64> = const { Cell::new(0) };
}

fn record(size: usize) {
    // No narrowing cast: clamp an absurd size at u64::MAX and saturate.
    let added = u64::try_from(size).unwrap_or(u64::MAX);
    ARMED.with(|armed| {
        if armed.get() {
            BYTES.with(|bytes| bytes.set(bytes.get().saturating_add(added)));
        }
    });
}

// SAFETY: every method forwards to `System` with identical semantics;
// only an atomic-free thread-local counter is updated on success.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = System.alloc(layout);
        if !pointer.is_null() {
            record(layout.size());
        }
        pointer
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        System.dealloc(pointer, layout);
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new_pointer = System.realloc(pointer, layout, new_size);
        if !new_pointer.is_null() {
            record(new_size);
        }
        new_pointer
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let pointer = System.alloc_zeroed(layout);
        if !pointer.is_null() {
            record(layout.size());
        }
        pointer
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

/// RAII guard: allocations on this thread are counted until it drops.
pub struct ArmedGuard {
    _private: (),
}

/// Arm byte counting on the current thread and reset its counter.
pub fn alloc_arm() -> ArmedGuard {
    ARMED.with(|armed| armed.set(true));
    BYTES.with(|bytes| bytes.set(0));
    ArmedGuard { _private: () }
}

impl Drop for ArmedGuard {
    fn drop(&mut self) {
        ARMED.with(|armed| armed.set(false));
    }
}

/// Bytes allocated on this thread while armed.
pub fn alloc_bytes_armed() -> u64 {
    BYTES.with(|bytes| bytes.get())
}

const WATCHDOG: Duration = Duration::from_secs(30);
const STACK_BYTES: usize = 32 * 1024 * 1024;
const HEX_LIMIT: usize = 128;

fn hex_brief(input: &[u8]) -> String {
    let cut = input.len().min(HEX_LIMIT);
    format!(
        "len={} hex(<=128)={}",
        input.len(),
        hex::encode(&input[..cut])
    )
}

/// Run one synchronous case under the watchdog. An assertion failure inside
/// `case` is re-raised on the caller thread wrapped so the report always
/// contains the case name and the input as hex (at most 128 bytes).
///
/// Caveat: a CPU loop that never awaits cannot be preempted by this watchdog
/// (the timed-out thread keeps running detached); the deadline only makes the
/// test fail fast with the case name and input hex.
pub fn run_case(name: &str, input: &[u8], case: impl FnOnce() + Send + 'static) {
    let (sender, receiver) = mpsc::channel();
    let label = name.to_string();
    let diagnostic = hex_brief(input);
    thread::Builder::new()
        .name(label.clone())
        .stack_size(STACK_BYTES)
        .spawn(move || {
            let outcome = catch_unwind(AssertUnwindSafe(case));
            let _ = sender.send(outcome);
        })
        .expect("spawn watchdog thread");
    match receiver.recv_timeout(WATCHDOG) {
        Ok(Ok(())) => {}
        Ok(Err(payload)) => {
            let inner = payload
                .downcast_ref::<&str>()
                .map(|text| (*text).to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "<opaque panic payload>".to_string());
            panic!("case {label} failed; input {diagnostic}; inner panic: {inner}")
        }
        Err(mpsc::RecvTimeoutError::Timeout) => {
            panic!("case {label} exceeded the 30s watchdog; input {diagnostic}")
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            panic!("case {label} ended without a verdict; input {diagnostic}")
        }
    }
}
