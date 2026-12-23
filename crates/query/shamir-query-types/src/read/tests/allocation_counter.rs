//! Shared allocation oracles for regression tests (P2 carry-overs).
//! The allocator tracks only allocations on the measuring thread; unrelated
//! parallel test threads cannot affect a count. Nested windows are rejected.
//!
//! `measure_allocations` additionally tracks LIVE bytes on the measuring
//! thread with POINTER-LEVEL accuracy: every successful `System` allocation
//! made inside the window is registered (pointer, size) in a fixed,
//! non-allocating thread-local table; `dealloc` and `realloc` adjust the
//! live balance ONLY for pointers registered by the current window, so
//! frees of pre-window allocations can never push the balance negative and
//! every callback is recorded AFTER the `System` call succeeded. `LIVE` is
//! therefore exact while the table has room; if the fixed table fills, the
//! excess window allocations are not tracked and the reported peak becomes
//! a LOWER BOUND (a `dropped` counter counts them; the report is
//! observational — the repository documents NO total-byte allocation cap:
//! `SANE_PREALLOC_CAP = 4096`
//! (`crates/foundation/shamir-types/src/types/value.rs`, the per-container
//! `Vec::with_capacity` clamp used by the `QueryValue` visitor) and
//! `MAX_RAW_WIRE_DEPTH = 256`
//! (`crates/query/shamir-query-types/src/wire/preflight/raw_cursor.rs`) are
//! per-container and per-depth bounds, not byte-size caps. Peak bytes are
//! REPORTED, never asserted against a bound. No second global allocator is
//! introduced — this remains the crate's single test allocator.

#![cfg(test)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::{Cell, RefCell};

thread_local! {
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
    static ALLOCS: Cell<usize> = const { Cell::new(0) };
    static LIVE: Cell<usize> = const { Cell::new(0) };
    static PEAK: Cell<usize> = const { Cell::new(0) };
    /// Window allocations the fixed table could not hold (peak undercount).
    static DROPPED: Cell<usize> = const { Cell::new(0) };
    /// Total REQUESTED bytes: `layout.size()` per alloc/alloc_zeroed and
    /// `new_size` per realloc. `dealloc` is NOT counted (freed memory is not
    /// a new request). Saturating addition: the oracle must report a finite
    /// number, never panic or wrap, inside the allocator hot path.
    static BYTES: Cell<usize> = const { Cell::new(0) };
    static TABLE: RefCell<PointerTable> = const { RefCell::new(PointerTable::new()) };
}

/// Capacity of the fixed, non-allocating pointer table (per thread).
const TABLE_CAPACITY: usize = 4_096;

/// Open-addressed-free linear table of window-allocated (pointer, size)
/// pairs. Fixed-size array storage: push/pop never allocate.
struct PointerTable {
    entries: [(usize, usize); TABLE_CAPACITY],
    count: usize,
}

impl PointerTable {
    const fn new() -> Self {
        Self {
            entries: [(0, 0); TABLE_CAPACITY],
            count: 0,
        }
    }

    fn find(&self, ptr: usize) -> Option<usize> {
        (0..self.count).find(|&i| self.entries[i].0 == ptr)
    }

    /// Insert a fresh window allocation. Returns `false` when full (the
    /// allocation stays untracked; the peak becomes a lower bound).
    fn insert(&mut self, ptr: usize, size: usize) -> bool {
        if self.count >= TABLE_CAPACITY {
            return false;
        }
        self.entries[self.count] = (ptr, size);
        self.count += 1;
        true
    }

    /// Remove a freed window allocation; returns its tracked size.
    fn remove(&mut self, ptr: usize) -> Option<usize> {
        let i = self.find(ptr)?;
        let size = self.entries[i].1;
        self.count -= 1;
        self.entries[i] = self.entries[self.count];
        Some(size)
    }
}

/// Allocation statistics observed inside one measuring window.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct AllocStats {
    /// Number of successful allocation events (alloc / alloc_zeroed /
    /// successful realloc).
    pub(crate) events: usize,
    /// Peak of exact live bytes (window-allocated minus window-freed) during
    /// the window; a LOWER BOUND if `dropped` is nonzero.
    pub(crate) peak_live_bytes: usize,
    /// Window allocations the fixed table could not track.
    pub(crate) dropped: usize,
}

impl CountingAllocator {
    /// Record one SUCCESSFUL allocator callback: allocations and growing
    /// reallocs are events and (when the pointer is tracked) live-byte
    /// deltas; `dealloc` and reallocs of untracked pointers only adjust the
    /// tracked balance / drop tracking. Bookkeeping uses non-allocating TLS
    /// via `try_with`; teardown-time callbacks are deliberately ignored.
    fn record_success(kind: Callback, ptr: *mut u8, new_ptr: *mut u8, new_size: usize) {
        let _ = ACTIVE.try_with(|active| {
            if !active.get() {
                return;
            }
            if matches!(kind, Callback::Alloc | Callback::Realloc) {
                let _ = ALLOCS.try_with(|allocs| allocs.set(allocs.get() + 1));
                let _ = BYTES.try_with(|bytes| bytes.set(bytes.get().saturating_add(new_size)));
            }
            let _ = TABLE.try_with(|table| {
                let mut table = table.borrow_mut();
                let delta: isize = match kind {
                    Callback::Alloc => {
                        if table.insert(new_ptr as usize, new_size) {
                            new_size as isize
                        } else {
                            let _ = DROPPED.try_with(|d| d.set(d.get() + 1));
                            0
                        }
                    }
                    Callback::Dealloc => {
                        // Pre-window allocations are untracked: ignore.
                        match table.remove(ptr as usize) {
                            Some(tracked) => -(tracked as isize),
                            None => 0,
                        }
                    }
                    Callback::Realloc => match table.remove(ptr as usize) {
                        Some(tracked) => {
                            let tracked_now = if table.insert(new_ptr as usize, new_size) {
                                new_size
                            } else {
                                let _ = DROPPED.try_with(|d| d.set(d.get() + 1));
                                0
                            };
                            tracked_now as isize - tracked as isize
                        }
                        None => 0,
                    },
                };
                let _ = LIVE.try_with(|live| {
                    let new_live = live.get().saturating_add_signed(delta);
                    live.set(new_live);
                    let _ = PEAK.try_with(|peak| {
                        if new_live > peak.get() {
                            peak.set(new_live);
                        }
                    });
                });
            });
        });
    }
}

/// Which allocator callback succeeded.
#[derive(Clone, Copy)]
enum Callback {
    Alloc,
    Dealloc,
    Realloc,
}

struct CountingAllocator;

// SAFETY: every operation forwards its arguments unchanged to `System` and
// records bookkeeping only after the `System` call succeeded, so the tables
// never see failed allocations; the bookkeeping uses non-allocating TLS
// (`Cell`/`RefCell` over a fixed array) via `try_with` and does not panic,
// including when TLS is being destroyed.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller supplies a valid nonzero layout, forwarded unchanged.
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            Self::record_success(Callback::Alloc, ptr, ptr, layout.size());
        }
        ptr
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the valid nonzero caller layout is forwarded unchanged.
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            Self::record_success(Callback::Alloc, ptr, ptr, layout.size());
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: ptr was allocated by System through this allocator with
        // exactly this layout, forwarded unchanged for the free.
        unsafe { System.dealloc(ptr, layout) };
        Self::record_success(Callback::Dealloc, ptr, ptr, 0);
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: ptr/layout identify a live System allocation; new_size and
        // alignment satisfy the GlobalAlloc caller's contract.
        let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if !new_ptr.is_null() {
            Self::record_success(Callback::Realloc, ptr, new_ptr, new_size);
        }
        new_ptr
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

/// Measure allocations made on this thread while `f` runs: successful
/// allocation EVENTS plus pointer-exact LIVE/PEAK bytes (see the module
/// note: no byte-size cap is documented; the peak is reported, never
/// asserted, and is a lower bound if any window allocation was dropped from
/// the fixed table). Nested windows panic before changing state; the guard
/// disables counting during unwinding.
pub(crate) fn measure_allocations<T>(f: impl FnOnce() -> T) -> (AllocStats, T) {
    ACTIVE.with(|active| {
        assert!(!active.get(), "nested allocation-counting window");
        ALLOCS.with(|allocs| allocs.set(0));
        LIVE.with(|live| live.set(0));
        PEAK.with(|peak| peak.set(0));
        DROPPED.with(|dropped| dropped.set(0));
        TABLE.with(|table| table.borrow_mut().count = 0);
        active.set(true);
    });
    let _guard = WindowGuard;
    let result = f();
    let stats = ACTIVE.with(|_| AllocStats {
        events: ALLOCS.with(Cell::get),
        peak_live_bytes: PEAK.with(Cell::get),
        dropped: DROPPED.with(Cell::get),
    });
    (stats, result)
}

/// Count allocations made on this thread while `f` runs (event count only).
/// Preserved for existing callers; built on [`measure_allocations`].
pub(crate) fn count_allocations<T>(f: impl FnOnce() -> T) -> (usize, T) {
    let (stats, result) = measure_allocations(f);
    (stats.events, result)
}

/// Count the total REQUESTED bytes of the allocations made on this thread
/// while `f` runs. Measurement semantics, exactly as recorded by the
/// allocator above: `alloc`/`alloc_zeroed` contribute `layout.size()`;
/// `realloc` contributes `new_size` (the newly requested portion);
/// `dealloc` contributes NOTHING (frees are not new requests). Values are
/// accumulated with saturating addition. Nested windows panic before
/// changing state; the guard disables counting during unwinding, mirroring
/// [`count_allocations`]. Arming affects ONLY the current thread.
pub(crate) fn count_allocation_bytes<T>(f: impl FnOnce() -> T) -> (usize, T) {
    ACTIVE.with(|active| {
        assert!(!active.get(), "nested allocation-counting window");
        ALLOCS.with(|allocs| allocs.set(0));
        BYTES.with(|bytes| bytes.set(0));
        active.set(true);
    });
    let _guard = WindowGuard;
    let result = f();
    let total = ACTIVE.with(|_| BYTES.with(Cell::get));
    (total, result)
}
