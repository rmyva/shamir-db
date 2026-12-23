//! Test-only counting allocator — the ONLY `#[global_allocator]` of this
//! crate's lib test binary (every hostile-input measurement module shares
//! it; `src/main.rs` owns the separate bin target's allocator).
//!
//! Two thread-local measures are exposed:
//! * `armed_bytes` — sums REQUESTED bytes (not calls) while the per-thread
//!   flag is armed, so two simultaneously armed measurement threads cannot
//!   cross-contaminate each other's counts or resets.
//! * `peak_live` — peak LIVE bytes since this thread started, sampled by a
//!   case inside its own worker thread (a fresh thread starts at zero, so
//!   no reset is needed); reported as data, never asserted as a bound.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

std::thread_local! {
    static ARMED: Cell<bool> = const { Cell::new(false) };
    static REQUESTED: Cell<u64> = const { Cell::new(0) };
    static LIVE: Cell<usize> = const { Cell::new(0) };
    static PEAK: Cell<usize> = const { Cell::new(0) };
}

pub(crate) struct CountingAlloc;

/// Adds `size` to this thread's live total and raises its peak.
fn note_live(size: usize) {
    let _ = LIVE.try_with(|live| live.set(live.get().saturating_add(size)));
    note_peak();
}

fn note_peak() {
    let _ = LIVE.try_with(|live| {
        let current = live.get();
        let _ = PEAK.try_with(|peak| peak.set(peak.get().max(current)));
    });
}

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
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            note_live(layout.size());
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let _ = LIVE.try_with(|live| live.set(live.get().saturating_sub(layout.size())));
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
        let ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if !ptr.is_null() {
            // Live delta is `new_size - layout.size()`; saturating at zero
            // only if a shrink exceeded the tracked live total.
            let _ = LIVE.try_with(|live| {
                let next = live.get().saturating_add(new_size);
                live.set(next.saturating_sub(layout.size()));
            });
            note_peak();
        }
        ptr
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

/// Peak live bytes observed on the CALLING thread since it started. A case
/// reads this inside its own worker thread, before building its report.
pub(crate) fn peak_live() -> usize {
    PEAK.try_with(Cell::get).unwrap_or(0)
}
