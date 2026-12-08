//! Test-only counting allocator: counts allocations ONLY on the thread that
//! armed it around one synchronous case, so parallel tests cannot disturb the
//! per-case budget. This is the single `#[global_allocator]` of this crate's
//! lib test binary (none existed before; verified by search) and it delegates
//! everything to `std::alloc::System`. `realloc` is counted using its new
//! size, matching the allocation budget's accounting model.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
    static WATCHING: Cell<bool> = const { Cell::new(false) };
    static ALLOCS: Cell<u64> = const { Cell::new(0) };
    static BYTES: Cell<u64> = const { Cell::new(0) };
}

/// System allocator plus per-thread, per-case allocation accounting.
#[global_allocator]
static GLOBAL: CountingAllocator = CountingAllocator;

pub struct CountingAllocator;

unsafe impl GlobalAlloc for CountingAllocator {
    // SAFETY: forwards to `System` with its usual contract.
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _ = WATCHING.try_with(|watching| {
            if watching.get() {
                ALLOCS.with(|count| count.set(count.get() + 1));
                BYTES.with(|count| count.set(count.get() + layout.size() as u64));
            }
        });
        unsafe { System.alloc(layout) }
    }

    // SAFETY: forwards to `System` with its usual contract.
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    // SAFETY: forwards to `System` with its usual contract.
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let _ = WATCHING.try_with(|watching| {
            if watching.get() {
                ALLOCS.with(|count| count.set(count.get() + 1));
                BYTES.with(|count| count.set(count.get() + new_size as u64));
            }
        });
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

/// Arm counting for the calling thread and reset its counters.
pub fn arm() {
    ALLOCS.with(|count| count.set(0));
    BYTES.with(|count| count.set(0));
    WATCHING.with(|watching| watching.set(true));
}

/// Disarm and return `(allocation count, allocated bytes)` for this case.
pub fn disarm() -> (u64, u64) {
    WATCHING.with(|watching| watching.set(false));
    (ALLOCS.with(Cell::get), BYTES.with(Cell::get))
}
