//! Per-thread counting global allocator used to observe per-case heap
//! activity. This test module owns the suite's sole global allocator. Counting
//! is thread-local and armed only around synchronous decode operations.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

/// Cap on bytes allocated or freed during one armed case window.
///
/// Established against the pinned dependency source, VERIFIED: the repo-root
/// `Cargo.lock` pins serde and serde_core at 1.0.229 (registry source), and
/// `serde_core-1.0.229/src/private/size_hint.rs:13` declares
/// `const MAX_PREALLOC_BYTES: usize = 1024 * 1024` (used by fn `cautious`
/// on the same line-region, line 20 divides it by the element size). A
/// hostile declared count therefore reserves at most 1 MiB up front; CI
/// observed 1,048,753 gross bytes for a DROP replacement (the 1 MiB reserve
/// plus small bookkeeping allocations). Reallocation growth is counted
/// CUMULATIVELY here (`GlobalAlloc::realloc` is the default alloc + copy +
/// dealloc, and both the fresh allocation and the freed old block are
/// tallied), so a full 1 MiB -> 2 MiB growth chain reports 3 MiB gross and
/// 3 MiB freed. 4 MiB covers that worst chain with headroom while remaining
/// far below any actual declared huge-count allocation.
pub const CASE_ALLOC_CAP_BYTES: u64 = 4 * (1 << 20);

/// Cap on individual allocation calls during one armed case window.
pub const CASE_ALLOC_CAP_CALLS: u64 = 8_192;

#[derive(Clone, Copy)]
struct Tally {
    live: bool,
    bytes: u64,
    freed: u64,
    calls: u64,
}

thread_local! {
    // `const` init: TLS access inside the allocator never allocates.
    static TALLY: Cell<Tally> = const {
        Cell::new(Tally { live: false, bytes: 0, freed: 0, calls: 0 })
    };
}

/// Allocation statistics observed over one armed case window.
#[derive(Clone, Copy, Debug)]
pub struct AllocStats {
    /// Gross bytes allocated during the window.
    pub gross_bytes: u64,
    /// Gross bytes freed during the window.
    pub freed_bytes: u64,
    /// Number of allocation calls during the window.
    pub calls: u64,
}

impl AllocStats {
    /// True when the case stayed inside the documented caps
    /// ([`CASE_ALLOC_CAP_BYTES`] for allocated and freed bytes / [`CASE_ALLOC_CAP_CALLS`]).
    pub fn within_caps(&self) -> bool {
        self.gross_bytes <= CASE_ALLOC_CAP_BYTES
            && self.freed_bytes <= CASE_ALLOC_CAP_BYTES
            && self.calls <= CASE_ALLOC_CAP_CALLS
    }
}

/// `tally_of` is for synchronous decode closures only; the per-thread
/// tally does not attribute work performed on spawned executor threads.
pub fn tally_of<T>(f: impl FnOnce() -> T) -> (T, AllocStats) {
    let _ = TALLY.try_with(|c| {
        c.set(Tally {
            live: true,
            bytes: 0,
            freed: 0,
            calls: 0,
        });
    });
    let out = f();
    let stats = TALLY
        .try_with(|c| {
            let t = c.get();
            c.set(Tally { live: false, ..t });
            AllocStats {
                gross_bytes: t.bytes,
                freed_bytes: t.freed,
                calls: t.calls,
            }
        })
        .unwrap_or(AllocStats {
            gross_bytes: 0,
            freed_bytes: 0,
            calls: 0,
        });
    (out, stats)
}

/// Wraps [`System`], adding per-thread counting. Costs one TLS read per
/// alloc/free on every thread of the test binary; realloc goes through
/// the [`GlobalAlloc`] default (alloc + copy + dealloc) and is counted
/// accordingly.
pub struct CountingAlloc;

// SAFETY: This allocator forwards every allocation operation to `System` with
// its original layout/pointer; the thread-local accounting has no effect on
// allocation validity and uses fallible TLS access to avoid unwinding.
unsafe impl GlobalAlloc for CountingAlloc {
    // SAFETY: `System` is a valid allocator; returned pointers and layouts are
    // forwarded unchanged, and the thread-local tally only records scalar data.
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: The caller of `GlobalAlloc::alloc` guarantees `layout` is valid.
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            let _ = TALLY.try_with(|c| {
                let mut t = c.get();
                if t.live {
                    t.bytes = t.bytes.wrapping_add(layout.size() as u64);
                    t.calls = t.calls.wrapping_add(1);
                    c.set(t);
                }
            });
        }
        ptr
    }

    // SAFETY: `System` owns every non-null pointer returned by `alloc` above.
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let _ = TALLY.try_with(|c| {
            let mut t = c.get();
            if t.live {
                t.freed = t.freed.wrapping_add(layout.size() as u64);
                c.set(t);
            }
        });
        // SAFETY: The caller guarantees `ptr` was allocated by this allocator
        // with `layout`; forwarding both unchanged satisfies `System`'s contract.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static HOSTILE_CASE_GLOBAL_ALLOC: CountingAlloc = CountingAlloc;
