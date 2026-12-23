//! Test-only counting allocator.
//!
//! Sums REQUESTED bytes (not calls) in THREAD-LOCAL state while the
//! per-case flag is armed, so two simultaneously armed measurement threads
//! cannot cross-contaminate each other's counts or resets. The lib test
//! binary of this crate has NO other `#[global_allocator]` (verified by
//! grep over the crate), so this is not a second allocator in one binary.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

std::thread_local! {
    static ARMED: Cell<bool> = const { Cell::new(false) };
    static REQUESTED: Cell<u64> = const { Cell::new(0) };
}

pub(crate) struct CountingAlloc;

// SAFETY: `alloc`/`realloc`/`dealloc` forward the exact arguments to
// `System` and return its result unchanged, so every pointer handed back
// or in comes from / goes to the system allocator with the matching
// layout. The bookkeeping only touches this thread's TLS cells via
// `try_with` (no allocation, no panic even during TLS teardown), and a
// failed TLS access simply skips the count without altering the
// forwarding.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let armed = ARMED.try_with(|flag| flag.get()).unwrap_or(false);
        if armed {
            let _ = REQUESTED
                .try_with(|count| count.set(count.get().saturating_add(layout.size() as u64)));
        }
        // SAFETY: the caller supplies a valid nonzero layout, forwarded
        // unchanged to System.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: ptr was allocated by System through this allocator and the
        // caller provides its original layout.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // Growth reallocation counts only the new request target once
        // (lesson: summing old+new double-counts Vec growth).
        let armed = ARMED.try_with(|flag| flag.get()).unwrap_or(false);
        if armed {
            let _ =
                REQUESTED.try_with(|count| count.set(count.get().saturating_add(new_size as u64)));
        }
        // SAFETY: ptr/layout identify a live System allocation with the exact
        // forwarded layout; new_size is the caller-supplied new request size,
        // satisfying the GlobalAlloc caller's contract.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

/// The single allocator of this test binary.
#[global_allocator]
static ALLOCATOR: CountingAlloc = CountingAlloc;

/// Arms the counter on this thread for the duration of `body` and returns
/// the total requested bytes. The counter is synchronous on one thread and
/// fully thread-local, so parallel tests cannot interfere.
pub(crate) fn armed_bytes<T>(body: impl FnOnce() -> T) -> (T, u64) {
    let _ = REQUESTED.try_with(|count| count.set(0));
    let _ = ARMED.try_with(|flag| flag.set(true));
    let value = body();
    let _ = ARMED.try_with(|flag| flag.set(false));
    let used = REQUESTED.try_with(|count| count.get()).unwrap_or(0);
    (value, used)
}
