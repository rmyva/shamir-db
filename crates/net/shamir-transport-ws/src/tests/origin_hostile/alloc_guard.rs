//! Test-only counting allocator (task 304 / #2168).
//!
//! Counts allocated BYTES only on threads that arm the guard, so parallel
//! tests cannot disturb a running case. `alloc` adds `layout.size()` and
//! `realloc` adds the new size (growth reallocations may be recounted). Derived bound: `validate_origin`
//! allocates only the rejected-origin copy (`browser.rs:188`,
//! `NotAllowed(origin.to_string())`); the accepted path allocates nothing.
//! The default `realloc` reallocates via alloc+copy, so growth can be
//! recounted; assertions therefore allow 2x input length + 64 slack.
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
    static ARMED: Cell<bool> = const { Cell::new(false) };
    static COUNT: Cell<usize> = const { Cell::new(0) };
}

struct CountingAlloc;

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ARMED.with(|armed| {
            if armed.get() {
                COUNT.with(|count| count.set(count.get().saturating_add(layout.size())));
            }
        });
        // SAFETY: forwards to the System allocator with caller-supplied
        // layout, upholding its contract (valid layout, non-null result
        // or null on failure) unchanged.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: ptr/layout were produced by `alloc` above and are
        // passed through to System's dealloc, which owns the matching
        // free contract.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ARMED.with(|armed| {
            if armed.get() {
                COUNT.with(|count| count.set(count.get().saturating_add(new_size)));
            }
        });
        // SAFETY: ptr/layout came from this allocator's alloc; new_size
        // semantics are delegated to System's realloc, which reports
        // failure as null and leaves the old block usable.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static COUNTING_ALLOC: CountingAlloc = CountingAlloc;

/// Run `f` with the per-thread allocated-byte counter armed.
pub fn counted<T>(f: impl FnOnce() -> T) -> (T, usize) {
    ARMED.with(|armed| armed.set(true));
    COUNT.with(|count| count.set(0));
    let out = f();
    ARMED.with(|armed| armed.set(false));
    let total = COUNT.with(Cell::get);
    (out, total)
}
