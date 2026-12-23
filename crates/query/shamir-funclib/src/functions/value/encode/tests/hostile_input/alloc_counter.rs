//! Test-only counting allocator. Grep verified: NO existing
//! `#[global_allocator]` anywhere in shamir-funclib or its dependency closure
//! (crate sources, dev-dependencies, bench-scale-tool 0.1.0 vendored source).
//! Counts ONLY allocations made on the thread that armed it (thread-local
//! flag), so parallel tests cannot disturb a measurement; growth
//! reallocations are counted too (each `realloc` adds one allocation and
//! `new_size` bytes while armed). The instrumentation itself only touches
//! thread-local `Cell`s, which never allocate, so no recursive allocation is
//! possible. Thresholds cited by callers are derived from inspected source:
//! serde caps a hinted initial reservation at 1 MiB
//! (`size_hint::cautious`, serde-1.0.229 `src/core/private/size_hint.rs:12-21`,
//! `MAX_PREALLOC_BYTES = 1024 * 1024`); shamir-types repeats the cap as
//! `SANE_PREALLOC_CAP = 4096` elements (shamir-types
//! `src/types/value.rs:120`). A refused `parse_json` constructs no
//! containers, so any allocation beyond a small constant would be growth
//! proportional to the input. The measurement in `measure` covers ONLY the
//! `f` closure it arms around; the caller prepares its input argument (the
//! `QueryValue::Str` copy) BEFORE arming, and the guarded worker's own
//! bookkeeping (hex head, channel) happens outside the armed region, so no
//! instrumentation work is ever counted.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
    static ARMED: Cell<bool> = const { Cell::new(false) };
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
    static BYTES: Cell<usize> = const { Cell::new(0) };
}

pub(super) struct CountingAlloc;

// SAFETY: `CountingAlloc` is a stateless zero-sized wrapper over the
// `System` allocator; every pointer/layout handed to its methods is
// forwarded verbatim, so it upholds the same contract as `System`.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // Bookkeeping uses only `Cell` thread-locals (no allocation, hence
        // no recursion into this allocator); `try_with` makes allocation
        // during thread teardown a no-op instead of a panic.
        let _ = ARMED.try_with(|armed| {
            if armed.get() {
                ALLOCS.with(|c| c.set(c.get() + 1));
                BYTES.with(|b| b.set(b.get() + layout.size()));
            }
        });
        // SAFETY: forwarding a caller-supplied (non-zero for alloc)
        // layout to the `System` allocator, per `GlobalAlloc` contract.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` denotes a live block previously allocated by this
        // allocator with the same `layout`.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // Growth reallocations count too: one allocation, `new_size` bytes.
        let _ = ARMED.try_with(|armed| {
            if armed.get() {
                ALLOCS.with(|c| c.set(c.get() + 1));
                BYTES.with(|b| b.set(b.get() + new_size));
            }
        });
        // SAFETY: forwarding a grow/shrink of a live block (`ptr`, the
        // original `layout`) to `System`; `new_size` may be larger or
        // smaller than `layout.size()` per the `GlobalAlloc` contract.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static HOSTILE_COUNTING_ALLOC: CountingAlloc = CountingAlloc;

struct ArmedGuard;

impl ArmedGuard {
    fn arm() -> Self {
        ARMED.with(|a| a.set(true));
        ALLOCS.with(|c| c.set(0));
        BYTES.with(|b| b.set(0));
        Self
    }
}

impl Drop for ArmedGuard {
    fn drop(&mut self) {
        ARMED.with(|a| a.set(false));
    }
}

/// Arm the counter for this thread only, run `f`, disarm on return OR
/// unwind (RAII guard, so a panicking case never leaves the TLS flag
/// armed for later tests on the same thread), return the counts.
pub(super) fn measure<T>(f: impl FnOnce() -> T) -> (T, usize, usize) {
    let guard = ArmedGuard::arm();
    let value = f();
    let allocs = ALLOCS.with(Cell::get);
    let bytes = BYTES.with(Cell::get);
    drop(guard);
    (value, allocs, bytes)
}
