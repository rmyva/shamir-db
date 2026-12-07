use super::super::helpers::repo;
use crate::repo::seed::install::translate_row;
use bytes::Bytes;
use futures::FutureExt;
use shamir_collections::TFxMap;
use shamir_collections::TMap;
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryRepo;
use shamir_storage::types::Store;
use shamir_types::core::interner::InternerKey;
use shamir_types::types::value::InnerValue;
use std::alloc::GlobalAlloc;
use std::alloc::Layout;
use std::alloc::System;
use std::cell::Cell;
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;

pub(super) const RECEIPT_KEY: &[u8] = b"__meta__/seed_install/receipt";
pub(super) const INVENTORY_KEY: &[u8] = b"__meta__/seed_install/inventory";
pub(super) const TWO_SECONDS: Duration = Duration::from_secs(2);

// Cap constants under test: row.rs:13; receipt.rs:62; inventory.rs:41/63/70;
// writer.rs:58.
pub(super) const ROW_CAP: usize = 16 * 1024 * 1024;
pub(super) const RECEIPT_CAP: usize = 32 * 1024;
pub(super) const INVENTORY_CAP: usize = 64 * 1024 * 1024;
pub(super) const TABLE_COUNT_CAP: usize = 65_536;

// Test-only counting allocator wrapping System. Counters are THREAD-LOCAL
// `Cell`s (const-initialized, never allocate, so the allocator cannot recurse
// into TLS init): only the synchronous `translate_row` decode path is measured
// and it runs entirely on the calling thread; async cases see their own zeroed
// arms and do not assert allocation caps. MEASUREMENT LIMIT (deliberate,
// honest): total bytes handed out while the arm is ACTIVE, deallocation never
// decrements — a strict upper bound on true peak live bytes, so staying under
// a cap still proves the cap holds. `ACTIVE` is armed strictly around the
// decode closure; callbacks use `try_with` so a racing thread teardown skips
// counting instead of panicking inside the allocator.
thread_local! {
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
    static COUNTED: Cell<usize> = const { Cell::new(0) };
    static PEAK: Cell<usize> = const { Cell::new(0) };
}

struct CountingAlloc;

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            let _ = ACTIVE.try_with(|active| {
                if active.get() {
                    let _ = COUNTED.try_with(|counted| {
                        let next = counted.get().saturating_add(layout.size());
                        counted.set(next);
                        let _ = PEAK.try_with(|peak| peak.set(peak.get().max(next)));
                    });
                }
            });
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // No counting here: deallocated bytes are NOT subtracted (attribution
        // is impossible; preserves the upper bound).
        unsafe { System.dealloc(ptr, layout) };
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let out = unsafe { System.realloc(ptr, layout, new_size) };
        if !out.is_null() {
            let _ = ACTIVE.try_with(|active| {
                if active.get() {
                    // Counted as a fresh allocation of the new size: the old
                    // block cannot be safely subtracted (upper bound preserved).
                    let _ = COUNTED.try_with(|counted| {
                        let next = counted.get().saturating_add(new_size);
                        counted.set(next);
                        let _ = PEAK.try_with(|peak| peak.set(peak.get().max(next)));
                    });
                }
            });
        }
        out
    }
}

#[global_allocator]
static COUNTING: CountingAlloc = CountingAlloc;

pub(super) fn counted_reset() {
    COUNTED.with(|counted| counted.set(0));
    PEAK.with(|peak| peak.set(0));
}

pub(super) fn counted_take() -> usize {
    PEAK.with(|peak| peak.replace(0))
}

/// Fixed-seed xorshift64 PRNG (no external crate).
pub(super) struct Xorshift(pub(super) u64);

impl Xorshift {
    pub(super) fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    pub(super) fn bytes(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| (self.next() >> 24) as u8).collect()
    }
}

pub(super) fn replaced(bytes: &[u8], offset: usize, byte: u8) -> Vec<u8> {
    let mut out = bytes.to_vec();
    out[offset] = byte;
    out
}

pub(super) fn hex_prefix(input: &[u8]) -> String {
    let end = input.len().min(128);
    input[..end].iter().map(|b| format!("{b:02x}")).collect()
}

// A failing case prints its name and up to 128 input bytes as hex.
pub(super) fn report(name: &str, input: &[u8]) -> ! {
    panic!(
        "hostile case {name}: hex[0..{}] {}",
        input.len().min(128),
        hex_prefix(input),
    );
}

// Properties per sync case: no panic, no hang, bounded allocation under the
// declared cap.
pub(super) fn harness<T>(name: &str, input: &[u8], cap: usize, f: impl FnOnce() -> T) -> T {
    counted_reset();
    let start = Instant::now();
    ACTIVE.with(|active| active.set(true));
    let outcome = std::panic::catch_unwind(AssertUnwindSafe(f));
    ACTIVE.with(|active| active.set(false));
    let elapsed = start.elapsed();
    let counted = counted_take();
    if elapsed >= TWO_SECONDS {
        report(name, input);
    }
    assert!(
        counted <= cap,
        "case {name} counted {counted} allocation bytes, above the declared cap {cap}",
    );
    match outcome {
        Ok(value) => value,
        Err(_) => report(name, input),
    }
}

// Properties per async case: no panic and no hang (via `tokio::time::timeout`,
// which only fires BETWEEN polls — a single never-yielding poll outlives the
// deadline; accepted because the decoder under test is depth- and length-
// capped, with CI job timeouts as backstop). Allocation is intentionally NOT
// measured in async cases; refusals are verified by typed outcomes instead.
pub(super) async fn harness_async<T>(name: &str, input: &[u8], fut: impl Future<Output = T>) -> T {
    let hex = hex_prefix(input);
    let shown = input.len().min(128);
    match tokio::time::timeout(TWO_SECONDS, AssertUnwindSafe(fut).catch_unwind()).await {
        Ok(Ok(value)) => value,
        Ok(Err(_)) => panic!("hostile case {name} panicked; hex[0..{shown}] {hex}"),
        Err(_) => panic!("hostile case {name} exceeded 2s; hex[0..{shown}] {hex}"),
    }
}

pub(super) fn empty_remap() -> TFxMap<u64, u64> {
    TFxMap::default()
}

pub(super) fn full_remap() -> TFxMap<u64, u64> {
    let mut remap = TFxMap::default();
    remap.insert(700, 11);
    remap.insert(900, 22);
    remap
}

pub(super) fn nested(depth: usize) -> InnerValue {
    let mut value = InnerValue::Bin(vec![1]);
    for _ in 0..depth {
        let mut map = TMap::default();
        map.insert(InternerKey::new(700), value);
        value = InnerValue::Map(map);
    }
    value
}

// Strict oracle: only a typed `DbError::Codec` refusal is accepted; `Ok` is
// never legitimate for mutated/prefix/random/deep-nested hostile frames.
pub(super) fn row_case(name: &str, input: &[u8], remap: &TFxMap<u64, u64>, detail: &str) {
    let owned = Bytes::from(input.to_vec());
    let remap = remap.clone();
    // The budget is the documented ROW_CAP itself, built OUTSIDE the active
    // window so only decode closure allocations are counted.
    let result = harness(name, input, ROW_CAP, move || {
        translate_row(owned.clone(), &remap)
    });
    let Err(error) = result else {
        panic!(
            "hostile case {name} ({detail}): input must be refused, not decoded; \
             hex[0..{}] {}",
            input.len().min(128),
            hex_prefix(input),
        );
    };
    assert!(
        matches!(error, DbError::Codec(_)),
        "hostile case {name} ({detail}): refusal must be a typed Codec error, \
         got {error:?}; hex[0..{}] {}",
        input.len().min(128),
        hex_prefix(input),
    );
}

// Lenient oracle for single-byte replacements and random blobs: a mutation can
// itself be a canonical record (changed digest digit, RecordId byte), so accept
// a typed Codec refusal OR `Ok` where the input decodes as a canonical Map and
// the `translate_row` output (empty remap) equals that value byte for byte.
pub(super) fn row_case_lenient(name: &str, input: &[u8], remap: &TFxMap<u64, u64>, detail: &str) {
    let owned = Bytes::from(input.to_vec());
    let remap = remap.clone();
    let result = harness(name, input, ROW_CAP, move || {
        translate_row(owned.clone(), &remap)
    });
    match result {
        Err(DbError::Codec(_)) => {}
        Err(error) => panic!(
            "hostile case {name} ({detail}): refusal must be a typed Codec error, \
             got {error:?}; hex[0..{}] {}",
            input.len().min(128),
            hex_prefix(input),
        ),
        Ok(bytes) => {
            let decoded = InnerValue::from_bytes(input).unwrap_or_else(|e| {
                panic!(
                    "hostile case {name} ({detail}): Ok output but input does not decode: {e}; \
                     hex[0..{}] {}",
                    input.len().min(128),
                    hex_prefix(input),
                )
            });
            assert!(
                matches!(decoded, InnerValue::Map(_)),
                "hostile case {name} ({detail}): decoded input must be a Map",
            );
            assert_eq!(
                decoded.to_bytes().unwrap(),
                input,
                "hostile case {name} ({detail}): decoded input must be canonical",
            );
            let translated = InnerValue::from_bytes(&bytes).unwrap_or_else(|e| {
                panic!("hostile case {name} ({detail}): output does not decode: {e}")
            });
            assert_eq!(
                translated, decoded,
                "hostile case {name} ({detail}): empty remap must leave the value unchanged",
            );
            assert_eq!(
                translated.to_bytes().unwrap(),
                input,
                "hostile case {name} ({detail}): output must be the canonical input bytes",
            );
        }
    }
}

pub(super) async fn store() -> Arc<dyn Store> {
    repo(Arc::new(InMemoryRepo::new()), Vec::new())
        .tx_info_store()
        .await
        .unwrap()
}

/// Envelope bytes without the wall-clock `written_at_nanos` field (magic 4,
/// version 2, then a u64): it differs on every encode, so a re-encode can
/// only be compared without it.
pub(super) fn without_write_time(bytes: &[u8]) -> Vec<u8> {
    const BEFORE_TIME: usize = 6;
    const TIME: usize = 8;
    let mut out = bytes[..BEFORE_TIME.min(bytes.len())].to_vec();
    out.extend_from_slice(bytes.get(BEFORE_TIME + TIME..).unwrap_or(&[]));
    out
}
