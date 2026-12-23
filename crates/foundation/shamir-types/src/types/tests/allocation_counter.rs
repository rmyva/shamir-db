//! Shared allocation-count oracle for regression tests (P2 carry-overs).
//! The allocator tracks only activity on the measuring thread; unrelated
//! parallel test threads cannot affect a count. Nested windows are rejected.

#![cfg(test)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

thread_local! {
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
    /// Live (allocated minus deallocated) bytes on this thread.
    static LIVE: Cell<usize> = const { Cell::new(0) };
    /// Peak of `LIVE` observed during the current measuring window.
    static PEAK: Cell<usize> = const { Cell::new(0) };
}

struct CountingAllocator;

impl CountingAllocator {
    fn record_alloc(size: usize) {
        // TLS teardown can invoke allocator callbacks; try_with deliberately
        // ignores access failure during teardown rather than panicking there.
        // Bookkeeping only runs inside an active window so every byte is
        // attributable to the case under measurement.
        let _ = ACTIVE.try_with(|active| {
            if !active.get() {
                return;
            }
            let _ = ALLOCS.try_with(|allocs| allocs.set(allocs.get() + 1));
            let _ = LIVE.try_with(|live| {
                let now = live.get().saturating_add(size);
                live.set(now);
                let _ = PEAK.try_with(|peak| peak.set(peak.get().max(now)));
            });
        });
    }
    fn record_dealloc(size: usize) {
        // Same teardown policy as `record_alloc`. `saturating_sub` absorbs
        // deallocations of pointers created before the window opened (their
        // bytes were never counted as live inside it).
        let _ = ACTIVE.try_with(|active| {
            if active.get() {
                let _ = LIVE.try_with(|live| live.set(live.get().saturating_sub(size)));
            }
        });
    }
}

// SAFETY: every operation forwards its arguments unchanged to `System`;
// callback bookkeeping uses non-allocating TLS Cells via `try_with` and does
// not panic, including when TLS is being destroyed.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        Self::record_alloc(layout.size());
        // SAFETY: the caller supplies a valid nonzero layout, forwarded unchanged.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        Self::record_alloc(layout.size());
        // SAFETY: the valid nonzero caller layout is forwarded unchanged.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        Self::record_dealloc(layout.size());
        // SAFETY: ptr was allocated by System through this allocator and the
        // caller provides its original layout.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // Modelled as deallocate-old + allocate-new so the live total and its
        // peak reflect the true transient footprint of a growth.
        Self::record_dealloc(layout.size());
        Self::record_alloc(new_size);
        // SAFETY: ptr/layout identify a live System allocation; new_size and
        // alignment satisfy the GlobalAlloc caller's contract.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

struct WindowGuard;

impl Drop for WindowGuard {
    fn drop(&mut self) {
        let _ = ACTIVE.try_with(|active| active.set(false));
    }
}

/// Count allocations made on this thread while `f` runs. Nested windows
/// panic before changing state; the guard disables counting during unwinding.
pub(crate) fn count_allocations<T>(f: impl FnOnce() -> T) -> (usize, T) {
    ACTIVE.with(|active| {
        assert!(!active.get(), "nested allocation-counting window");
        ALLOCS.with(|allocs| allocs.set(0));
        active.set(true);
    });
    let _guard = WindowGuard;
    let result = f();
    let count = ALLOCS.with(Cell::get);
    (count, result)
}

/// Track the PEAK LIVE (allocated minus deallocated) bytes on this thread
/// while `f` runs. Reallocation is modelled as deallocate-old plus
/// allocate-new; deallocation of pointers allocated before the window opened
/// is absorbed by `saturating_sub` and never drives the total negative.
/// Nested windows panic before changing state; the guard disables counting
/// during unwinding.
pub(crate) fn count_allocation_bytes<T>(f: impl FnOnce() -> T) -> (usize, T) {
    ACTIVE.with(|active| {
        assert!(!active.get(), "nested allocation-counting window");
        LIVE.with(|live| live.set(0));
        PEAK.with(|peak| peak.set(0));
        active.set(true);
    });
    let _guard = WindowGuard;
    let result = f();
    let peak = PEAK.with(Cell::get);
    (peak, result)
}
