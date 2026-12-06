//! Test-only per-thread counting allocator wrapping [`System`]: exactly ONE
//! `#[global_allocator]` exists per test binary (verified: the shamir-server
//! lib test binary had none before this module; `main.rs` owns the binary
//! target's allocator). Each thread counts only its own allocations, so a
//! case samples its own window and no parallel test's thread can pollute it.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
    static LIVE: Cell<usize> = const { Cell::new(0) };
    static PEAK: Cell<usize> = const { Cell::new(0) };
}

struct CountingAlloc;

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            LIVE.with(|live| {
                let next = live.get().saturating_add(layout.size());
                live.set(next);
                PEAK.with(|peak| peak.set(peak.get().max(next)));
            });
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.with(|live| live.set(live.get().saturating_sub(layout.size())));
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static CASE_ALLOC: CountingAlloc = CountingAlloc;

/// Peak live bytes observed on the CALLING thread since it started. A case
/// reads this inside its own worker thread, before building its report.
pub fn peak_live() -> usize {
    PEAK.with(Cell::get)
}
