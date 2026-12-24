//! Shared harness for the hostile-input codec suite.
//!
//! Allocation findings: the crate source contains no allocation-cap
//! beyond `SANE_PREALLOC_CAP = 4096`, which caps only the *initial*
//! reserve of the `QueryValue` deserialization visitors
//! (`shamir-types/src/types/value.rs:115-120`, applied at
//! value.rs:236, 259, 274, 288); eventual growth of the decoded
//! containers is uncapped. `decode_error_list` allocates
//! `Vec::with_capacity(items.len())` (`codecs/decode.rs:75-79`) and the
//! field path allocates `Vec::with_capacity(parts.len())`
//! (`codecs/decode.rs:104-110`), both straight from actual decoded
//! lengths with no separate count cap.
//!
//! This suite measures allocations with a counting global allocator
//! (below): a `#[global_allocator]` that forwards to `std::alloc
//! ::System` and, when armed on the calling thread through a
//! const-initialized thread-local, records the maximum single request
//! size (not cumulative growth, not realloc totals) plus the request
//! count around one synchronous closure. Only this lib-test binary sees
//! the allocator; production builds do not (the module lives under the
//! `cfg(test)` tests tree). The allocator is non-reentrant per thread:
//! arming inside an armed section restarts the measurement.
//!
//! Honesty note on allocation oracles: a measured maximum request is
//! compared only with a ceiling derived from production source
//! (`4096 * size_of::<QueryValue>()` for the capped initial reserve; the
//! map hint's initial reserve is capped the same way at value.rs:259 and
//! 274, and no separate map allocator ceiling is asserted anywhere in
//! this suite). Any other measured allocator requests are reported
//! explicitly (`AllocReport`), and there is deliberately NO
//! total-allocation or realloc-byte threshold anywhere in this suite.
//! 4096 is a source constant, never described as a measured cap.
//!
//! The watchdog runs each hostile case on a dedicated worker thread with a
//! 30-second timeout and a large (32 MiB) stack so that deep structural
//! trees and large allocations do not overflow the default stack.
//!
//! Honesty note on timeouts: a worker thread stuck in a CPU loop is NOT
//! preempted or reclaimed by this watchdog. On timeout the harness prints
//! the case name, offset/byte (when meaningful, else N/A) and the input
//! hex (truncated at 128 bytes), then aborts the process so the hang is
//! attributed; it cannot unwind or free the stuck thread. This
//! abort-on-timeout behaviour is retained deliberately.
//!
//! Every failed assertion (worker error, recovered worker panic, or
//! timeout) reports the case name, the mutation offset and byte when they
//! exist (offset/byte are N/A for whole-buffer cases), and the input hex
//! truncated at 128 bytes.
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::process;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use shamir_query_types::read::{FieldId, IdPath};
use shamir_types::core::interner::{Interner, InternerKey};
use shamir_types::types::value::QueryValue;

use crate::validator::{
    decode_validation_result, validation_to_query_value, Validation, ValidatorDecodeError,
};

// ------------------------ numeric-lane fixtures ------------------------------

/// Repo scope slot stamped on every decoded field fault in this suite.
pub const HOSTILE_REPO: u64 = 5;

/// The suite's dictionary. Field-name segments in hostile trees resolve
/// through this interner on demand (a registration-valid name resolves to
/// its published id; an invalid or malformed name refuses with
/// `UnresolvedField` — the decoder never echoes it).
pub fn hostile_dict() -> &'static Interner {
    static DICT: std::sync::LazyLock<Interner> = std::sync::LazyLock::new(Interner::new);
    &DICT
}

/// Name -> id resolver handed to `decode_validation_result`.
pub fn resolve_hostile(name: &str) -> Option<FieldId> {
    let key = hostile_dict().touch_ind_unmetered(name).ok()?;
    FieldId::new(key.into_key().id())
}

/// Id -> name speller handed to `validation_to_query_value`.
pub fn spell_hostile(id: FieldId) -> Option<String> {
    hostile_dict()
        .get_str(&InternerKey::new(id.get()))
        .map(|s| s.to_string())
}

/// Numeric path from name segments via the suite dictionary.
pub fn hpath(segments: &[&str]) -> IdPath {
    let ids: Option<Vec<FieldId>> = segments.iter().map(|s| resolve_hostile(s)).collect();
    IdPath::new(ids.expect("all hostile fixture names resolve")).expect("nonempty")
}

/// Per-case watchdog timeout.
pub const GUARD_TIMEOUT: Duration = Duration::from_secs(30);

/// Worker stack size for hostile cases (deep trees / large buffers).
pub const GUARD_STACK: usize = 32 * 1024 * 1024;

/// Hexdump truncation point, in bytes.
pub const HEX_TRUNC: usize = 128;

/// Identifying context for one hostile case. Rendered on every failed
/// assertion: name, offset and byte when meaningful (`None` renders N/A),
/// and the input hex (first [`HEX_TRUNC`] bytes).
pub struct CaseCtx {
    /// Case label.
    pub name: String,
    /// Mutation offset in the encoded input, when meaningful.
    pub offset: Option<usize>,
    /// Replacement byte, when meaningful.
    pub byte: Option<u8>,
    /// Full input (hex rendering is truncated to [`HEX_TRUNC`]).
    pub hex: Vec<u8>,
}

impl CaseCtx {
    /// Context for a whole-buffer case (offset/byte N/A).
    pub fn new(name: impl Into<String>, bytes: &[u8]) -> Self {
        Self {
            name: name.into(),
            offset: None,
            byte: None,
            hex: bytes.to_vec(),
        }
    }

    /// Context for a single-byte replacement case at `offset`.
    pub fn at_byte(name: impl Into<String>, bytes: &[u8], offset: usize, byte: u8) -> Self {
        Self {
            name: name.into(),
            offset: Some(offset),
            byte: Some(byte),
            hex: bytes.to_vec(),
        }
    }

    /// Context for an offset-targeted structural case (byte N/A).
    pub fn at_offset(name: impl Into<String>, bytes: &[u8], offset: usize) -> Self {
        Self {
            name: name.into(),
            offset: Some(offset),
            byte: None,
            hex: bytes.to_vec(),
        }
    }

    fn describe(&self) -> String {
        let offset = match self.offset {
            Some(o) => o.to_string(),
            None => "N/A".to_string(),
        };
        let byte = match self.byte {
            Some(b) => format!("{b:#04x}"),
            None => "N/A".to_string(),
        };
        format!(
            "case={} offset={} byte={} input_hex={}",
            self.name,
            offset,
            byte,
            hex_prefix(&self.hex)
        )
    }
}

/// Deterministic xorshift64* PRNG (std-only), seeded from a constant.
pub struct XorShift(u64);

impl XorShift {
    /// Create a generator; a zero seed is bumped to a nonzero state.
    pub fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    /// Next 64 pseudo-random bits.
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Fill `buf` with pseudo-random bytes.
    pub fn fill_bytes(&mut self, buf: &mut [u8]) {
        for chunk in buf.chunks_mut(8) {
            let word = self.next_u64().to_le_bytes();
            chunk.copy_from_slice(&word[..chunk.len()]);
        }
    }
}

/// Hex of the first [`HEX_TRUNC`] bytes, with an ellipsis when truncated.
pub fn hex_prefix(bytes: &[u8]) -> String {
    let n = bytes.len().min(HEX_TRUNC);
    let mut out = String::with_capacity(n * 2 + 3);
    for b in &bytes[..n] {
        out.push_str(&format!("{b:02x}"));
    }
    if bytes.len() > n {
        out.push_str("...");
    }
    out
}

fn panic_payload_text(payload: &Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else if let Some(s) = payload.downcast_ref::<&'static str>() {
        (*s).to_string()
    } else {
        "opaque panic payload".to_string()
    }
}

/// Run one hostile case under the watchdog and return the worker's value.
///
/// The case runs on a dedicated worker thread with a [`GUARD_STACK`] stack
/// and a [`GUARD_TIMEOUT`] budget. `case` returns the accepted value `T`
/// directly; any recovered worker panic (or a case that panics on its own
/// `Err`, via [`guard_case`]) surfaces as a panic in the calling test
/// thread carrying the full [`CaseCtx`] description; a timeout additionally
/// aborts the process (see module doc: CPU loops are not preempted).
pub fn guarded<T, F>(ctx: CaseCtx, case: F) -> T
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let (tx, rx) = mpsc::channel::<Result<T, String>>();
    let spawner = thread::Builder::new().stack_size(GUARD_STACK);
    let handle = spawner
        .spawn(move || {
            let outcome = catch_unwind(AssertUnwindSafe(case));
            let _ = tx.send(match outcome {
                Ok(value) => Ok(value),
                Err(payload) => Err(format!("worker panicked: {}", panic_payload_text(&payload))),
            });
        })
        .expect("spawn watchdog worker");
    let value = match rx.recv_timeout(GUARD_TIMEOUT) {
        Ok(Ok(value)) => value,
        Ok(Err(msg)) => panic!("hostile case failed: {} :: {msg}", ctx.describe()),
        Err(mpsc::RecvTimeoutError::Timeout) => {
            eprintln!("hostile case exceeded the watchdog: {}", ctx.describe());
            // Retained abort-on-timeout: the stuck thread cannot be
            // reclaimed; abort attributes the hang to this case.
            process::abort();
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            panic!("hostile case failed: {} :: worker lost", ctx.describe());
        }
    };
    // Normal completion: reap the worker thread.
    let _ = handle.join();
    value
}

/// [`guarded`] for a case that passes by returning `Ok(())` and fails by
/// returning an `Err` description (or by panicking). The `Err` is turned
/// into a panic INSIDE the worker thread so [`guarded`]'s
/// `catch_unwind` path reports it with the full [`CaseCtx`] context.
pub fn guard_case<F>(ctx: CaseCtx, case: F)
where
    F: FnOnce() -> Result<(), String> + Send + 'static,
{
    guarded(ctx, move || {
        if let Err(msg) = case() {
            panic!("case failed: {msg}");
        }
    });
}

// ---------------------- counting global allocator ---------------------------

thread_local! {
    /// Armed = `Some((max_request_bytes_so_far, request_count))` for the
    /// closure currently being measured on THIS thread; `None` = not
    /// measuring (every other thread of this test binary, and every
    /// allocation outside a measured closure, records nothing).
    /// Const-initialized so allocator callbacks can never observe an
    /// lazily-initialized TLS cell mid-initialization.
    static MEASURE: Cell<Option<(u64, u64)>> = const { Cell::new(None) };
}

/// Global allocator of the hostile-input test binary: forwards every
/// operation to [`System`] and, while the calling thread is inside
/// [`measure_peak_allocation`], records each request's byte size.
/// Callbacks use `try_with` so thread teardown / TLS re-entrancy can
/// never panic from inside the allocator.
struct CountingAlloc;

// SAFETY: every operation delegates to `std::alloc::System` with the
// caller-supplied `Layout`/pointer pair, so the validity contract of
// `GlobalAlloc` (valid `Layout` in, unique valid pointer out, matching
// ptr/layout on dealloc/realloc) is upheld exactly as System upholds it.
// `record_request` only writes a const-initialized `Cell` thread-local
// (`MEASURE`, `try_with`-guarded) and performs no allocation, locking or
// recursion, so the allocator stays reentrancy-safe.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record_request(layout.size());
        // SAFETY: forwards the caller-provided layout to the System
        // allocator; the GlobalAlloc contract (valid layout, unique
        // pointer on success) is satisfied by System itself.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the ptr/layout pair is handed to us by the caller under
        // the GlobalAlloc contract and is exactly what System.dealloc
        // requires (pointer previously allocated with this layout).
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        record_request(new_size);
        // SAFETY: System.realloc applies the same growth/shrink contract
        // as GlobalAlloc::realloc (ptr allocated with `layout`, new_size
        // nonzero); only the new request size is recorded, never summed.
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record_request(layout.size());
        // SAFETY: forwards the caller-provided layout to the System
        // zeroing allocator under the identical GlobalAlloc contract.
        unsafe { System.alloc_zeroed(layout) }
    }
}

#[global_allocator]
static COUNTING_ALLOC: CountingAlloc = CountingAlloc;

fn record_request(size: usize) {
    let _ = MEASURE.try_with(|m| {
        if let Some((max, count)) = m.get() {
            m.set(Some((
                max.max(u64::try_from(size).unwrap_or(u64::MAX)),
                count.saturating_add(1),
            )));
        }
    });
}

/// Maximum single allocator request (bytes) and number of allocator
/// requests observed during one [`measure_peak_allocation`] closure on
/// one thread. This is NOT a total-allocation or realloc-byte figure.
#[derive(Debug, Clone, Copy)]
pub struct AllocReport {
    /// Largest single allocation/realloc/alloc_zeroed request, in bytes.
    pub max_request_bytes: u64,
    /// Number of allocator requests observed (reported, never thresholded).
    pub request_count: u64,
}

/// RAII disarm guard: sets this thread's `MEASURE` cell back to `None`
/// when dropped, so the thread is never left armed on the unwind path.
struct DisarmOnDrop;

impl Drop for DisarmOnDrop {
    fn drop(&mut self) {
        let _ = MEASURE.try_with(|m| m.set(None));
    }
}

/// Run `f` once, synchronously, on the calling thread and report the
/// maximum single allocator request and the request count observed by
/// allocations made on this thread while `f` runs. Other threads (the
/// test runner, previously spawned watchdog workers) record nothing;
/// nested calls restart the per-thread measurement. If `f` panics, the
/// RAII guard ([`DisarmOnDrop`]) disarms this thread's TLS during unwind,
/// so the thread is never left measuring. Arming touches `MEASURE`, a
/// const-initialized `Cell`, so it neither allocates nor runs lazy
/// initializers — no warm-up allocation is needed before arming. The
/// measurement is per-thread by construction (one `Cell` per thread), so
/// no thread can affect another thread's measurement.
pub fn measure_peak_allocation<F, T>(f: F) -> (T, AllocReport)
where
    F: FnOnce() -> T,
{
    MEASURE.with(|m| m.set(Some((0, 0))));
    // Dropped after the report below is extracted: on both the normal and
    // the unwind path the thread ends up disarmed.
    let _guard = DisarmOnDrop;
    let value = f();
    let report = MEASURE
        .try_with(|m| {
            let (max, count) = m.replace(None).unwrap_or((0, 0));
            AllocReport {
                max_request_bytes: max,
                request_count: count,
            }
        })
        .unwrap_or(AllocReport {
            max_request_bytes: 0,
            request_count: 0,
        });
    (value, report)
}

/// Source-derived ceiling (bytes) for ONE capped initial-collection
/// reserve request: `SANE_PREALLOC_CAP = 4096`
/// (`shamir-types/src/types/value.rs:120`) caps only the initial
/// `Vec::with_capacity` reserve (`value.rs:236`), so a hostile array
/// count hint cannot make the first allocation proportional to the
/// declared count. Measured maxima are compared with this ceiling; this
/// is a source constant, never a measured cap.
pub fn prealloc_ceiling_bytes() -> u64 {
    4096u64 * u64::try_from(std::mem::size_of::<QueryValue>()).unwrap_or(u64::MAX)
}

// ------------------------ refusal classification ----------------------------

/// Classified refusal outcome of [`check_bytes`] / a rejected tree.
///
/// The MessagePack layer (`QueryValue::from_bytes`) returns
/// `rmp_serde::decode::Error`, whose pinned 1.3.1 variants are
/// `InvalidMarkerRead`, `InvalidDataRead`, `TypeMismatch`, `OutOfRange`,
/// `LengthMismatch`, `Uncategorized`, `Syntax`, `Utf8Error`,
/// `DepthLimitExceeded` (rmp-serde-1.3.1/src/decode.rs:24-48).
/// rmp-serde is NOT a direct dependency of this crate (only
/// `shamir-types` depends on it) and dependency manifests must not be
/// touched, so those variants cannot be matched by name here. The
/// classification therefore identifies the MessagePack class exactly and
/// splits it further using the dependency-free
/// `std::error::Error::source()` implementation of the pinned source
/// (decode.rs:51-67), which returns `Some(..)` for exactly
/// `InvalidMarkerRead`, `InvalidDataRead` and `Utf8Error` and `None` for
/// exactly `TypeMismatch`, `OutOfRange`, `LengthMismatch`,
/// `Uncategorized`, `Syntax` and `DepthLimitExceeded`. No `Display`
/// strings are used anywhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectClass {
    /// `rmp_serde::decode::Error` with a wrapped source error — exactly
    /// `InvalidMarkerRead` / `InvalidDataRead` / `Utf8Error` in the
    /// pinned 1.3.1 source.
    MsgPackDecodeWrapped,
    /// `rmp_serde::decode::Error` without a wrapped source error —
    /// exactly `TypeMismatch` / `OutOfRange` / `LengthMismatch` /
    /// `Uncategorized` / `Syntax` / `DepthLimitExceeded` in the pinned
    /// 1.3.1 source.
    MsgPackDecodeDirect,
    /// `ValidatorDecodeError::UnexpectedRootType`.
    UnexpectedRootType,
    /// `ValidatorDecodeError::BadItemType`.
    BadItemType,
    /// `ValidatorDecodeError::MissingCode`.
    MissingCode,
    /// `ValidatorDecodeError::NonStringCode`.
    NonStringCode,
    /// `ValidatorDecodeError::BadFieldType`.
    BadFieldType,
    /// `ValidatorDecodeError::BadStopType`.
    BadStopType,
    /// `ValidatorDecodeError::UnresolvedField` — a "field" segment that the
    /// suite dictionary refuses (invalid name shape).
    UnresolvedField,
    /// `ValidatorDecodeError::UnrepresentableFault` — the guest sent
    /// `"ambiguous_output"`, a code unrepresentable without its required
    /// metadata.
    UnrepresentableFault,
}

/// Exhaustive variant match over `ValidatorDecodeError` (all seven
/// variants named; no wildcard).
fn classify_validator_error(e: ValidatorDecodeError) -> RejectClass {
    match e {
        ValidatorDecodeError::UnexpectedRootType => RejectClass::UnexpectedRootType,
        ValidatorDecodeError::BadItemType => RejectClass::BadItemType,
        ValidatorDecodeError::MissingCode => RejectClass::MissingCode,
        ValidatorDecodeError::NonStringCode => RejectClass::NonStringCode,
        ValidatorDecodeError::BadFieldType => RejectClass::BadFieldType,
        ValidatorDecodeError::BadStopType => RejectClass::BadStopType,
        ValidatorDecodeError::UnresolvedField => RejectClass::UnresolvedField,
        ValidatorDecodeError::UnrepresentableFault => RejectClass::UnrepresentableFault,
    }
}

/// Outcome of [`check_bytes`] for one hostile byte input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckOutcome {
    /// The input was refused; the class identifies the exact error source
    /// (see [`RejectClass`]).
    Refused(RejectClass),
    /// The input was accepted and is stable under decode -> producer
    /// encode -> decode with identical `errors` and `stop`.
    AcceptedStable,
}

/// Stability oracle for an already-decoded tree: decode -> producer
/// encode -> decode must reproduce the decoded `errors` and `stop`
/// exactly.
pub fn check_tree_stable(tree: &QueryValue) -> Result<(), String> {
    let outcome = decode_validation_result(tree, HOSTILE_REPO, &resolve_hostile)
        .map_err(|e| format!("stable-check decode failed: {e}"))?;
    let rebuilt = Validation {
        errors: outcome.errors.clone(),
        stop: outcome.stop,
    };
    let bytes2 = validation_to_query_value(&rebuilt, HOSTILE_REPO, &spell_hostile)
        .map_err(|e| format!("re-encode failed: {e}"))?
        .to_bytes()
        .map_err(|e| format!("re-encode failed: {e}"))?;
    let qv2 =
        QueryValue::from_bytes(&bytes2).map_err(|e| format!("re-decode bytes failed: {e}"))?;
    match decode_validation_result(&qv2, HOSTILE_REPO, &resolve_hostile) {
        Ok(outcome2) if outcome2.errors == outcome.errors && outcome2.stop == outcome.stop => {
            Ok(())
        }
        Ok(outcome2) => Err(format!(
            "accepted value is not decode/encode/decode stable: \
             first pass {} error(s) stop={}, second pass {} error(s) stop={}",
            outcome.errors.len(),
            outcome.stop,
            outcome2.errors.len(),
            outcome2.stop
        )),
        Err(e) => Err(format!("accepted value failed to re-decode: {e}")),
    }
}

/// Every hostile byte input must yield a typed decoder error (from either
/// the MessagePack decode or the validation decode) or an accepted value
/// that is stable under decode -> producer encode -> decode. The MessagePack
/// refusal class is split via `Error::source()` as documented on
/// [`RejectClass`]; validator refusals are matched exhaustively over all
/// seven `ValidatorDecodeError` variants — no wildcard anywhere.
pub fn check_bytes(bytes: &[u8]) -> Result<CheckOutcome, String> {
    let qv = match QueryValue::from_bytes(bytes) {
        Ok(qv) => qv,
        Err(e) => {
            return Ok(if std::error::Error::source(&e).is_some() {
                CheckOutcome::Refused(RejectClass::MsgPackDecodeWrapped)
            } else {
                CheckOutcome::Refused(RejectClass::MsgPackDecodeDirect)
            });
        }
    };
    match decode_validation_result(&qv, HOSTILE_REPO, &resolve_hostile) {
        Ok(_) => {}
        Err(e) => return Ok(CheckOutcome::Refused(classify_validator_error(e))),
    }
    check_tree_stable(&qv)?;
    Ok(CheckOutcome::AcceptedStable)
}
