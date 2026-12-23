//! Counting allocator, armed per synchronous case via a thread-local flag.
//!
//! No other `#[global_allocator]` exists in this test binary (grepped the
//! crate before adding this one). Counts only on the thread that called
//! [`arm`], so parallel test binaries/threads never disturb a case.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

struct Counting;

thread_local! {
    static ARMED: Cell<bool> = const { Cell::new(false) };
    static COUNTED: Cell<usize> = const { Cell::new(0) };
}

// SAFETY: the allocator methods only count calls via the armed thread's
// thread-local `Cell` and forward
// to `System`, which is a sound global allocator; no memory is inspected.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if ARMED.with(Cell::get) {
            COUNTED.with(|c| c.set(c.get() + 1));
        }
        // SAFETY: `layout` has a non-zero size and valid alignment per the
        // `GlobalAlloc` caller contract; `System` upholds the returned
        // pointer guarantees for it.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` was returned by a matching `alloc`/`realloc` with
        // this same `layout`, per the `GlobalAlloc` caller contract.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if ARMED.with(Cell::get) {
            COUNTED.with(|c| c.set(c.get() + 1));
        }
        // SAFETY: `layout` is a valid caller-supplied layout per the
        // `GlobalAlloc` contract; `System.alloc_zeroed` returns memory
        // valid for it, zero-initialized.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if ARMED.with(Cell::get) {
            COUNTED.with(|c| c.set(c.get() + 1));
        }
        // SAFETY: `ptr` was allocated with `layout` and `new_size` is a
        // valid (possibly zero) new size per the `GlobalAlloc` contract.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

/// Arms counting for the current thread until dropped.
pub struct Armed;

impl Drop for Armed {
    fn drop(&mut self) {
        ARMED.with(|armed| armed.set(false));
    }
}

/// Reset the counter and arm it for the current thread only.
#[must_use]
pub fn arm() -> Armed {
    COUNTED.with(|c| c.set(0));
    ARMED.with(|armed| armed.set(true));
    Armed
}

/// Allocations observed on the armed thread since [`arm`].
#[must_use]
pub fn count() -> usize {
    COUNTED.with(Cell::get)
}
