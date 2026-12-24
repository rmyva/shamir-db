//! Deterministic hostile-case runner: a persistent decoder worker thread
//! executes each case inside the shared `crate::testing_alloc` allocation
//! window; the calling thread enforces the per-case time budget with a
//! bounded watchdog (a case that misses the budget fails naming itself and
//! the stuck worker is never joined, so it cannot block teardown), catches
//! any unwind, and names the failing input in the CI log (hex, at most 128
//! bytes).
//!
//! ALLOCATION OBSERVABILITY: the crate has a SINGLE test global allocator
//! (`crate::testing_alloc`, `read/tests/allocation_counter.rs`), thread-local
//! to the measuring (decoder worker) thread — unrelated parallel test
//! threads cannot disturb a per-case window. `measure_allocations` reports
//! allocation EVENTS and PEAK LIVE BYTES. The repository documents NO
//! total-byte allocation cap: `SANE_PREALLOC_CAP = 4096`
//! (`crates/foundation/shamir-types/src/types/value.rs`) is a per-container
//! `Vec`/map pre-allocation clamp used by the `QueryValue` visitor, and
//! `MAX_RAW_WIRE_DEPTH = 256`
//! (`crates/query/shamir-query-types/src/wire/preflight/raw_cursor.rs`) is a
//! container-depth bound. Peak live bytes are therefore reported per sweep
//! as evidence only — no byte-size bound is asserted anywhere in this lane.
//!
//! STACK-OVERFLOW SEMANTICS: `catch_unwind` cannot catch a stack overflow
//! (it aborts). Normal libtest runs test cases on threads of ONE shared
//! process unless actual process isolation is established elsewhere; a
//! decoder stack overflow in a case run here can therefore fail the whole
//! suite/process, so every case depth stays within the worker's 32 MiB
//! stack (the deep-response probes use a bounded nesting for that reason).
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use crate::testing_alloc::{measure_allocations, AllocStats};

/// The observed verdict of one decode call: either a decoded value (with an
/// exhaustively recognized root variant and its canonical re-encoding) or a
/// typed decode failure. Every hostile case MUST produce one of these — a
/// `Result` is never discarded.
#[derive(Debug, Clone)]
pub(crate) enum Outcome {
    /// The decoder accepted the frame: variant is the exhaustive
    /// `matches!`-style name of the decoded root variant; `canonical` is the
    /// re-encoding of the decoded value (round-trip stability evidence);
    /// `json` is a best-effort serde_json snapshot of the decoded value for
    /// the full-value oracle (`None` when a nested value refuses a plain
    /// serializer).
    Accepted {
        variant: &'static str,
        canonical: Vec<u8>,
        json: Option<serde_json::Value>,
    },
    /// The decoder rejected the frame with a typed error string.
    Rejected { detail: String },
}

impl Outcome {
    /// `true` when the case was accepted; `(variant, canonical, json)` then
    /// carry the exhaustive variant name, the re-encoded bytes, and the
    /// best-effort JSON snapshot of the decoded value.
    pub(crate) fn as_accepted(&self) -> Option<(&'static str, &[u8], Option<&serde_json::Value>)> {
        match self {
            Outcome::Accepted {
                variant,
                canonical,
                json,
            } => Some((variant, canonical, json.as_ref())),
            Outcome::Rejected { .. } => None,
        }
    }

    /// `true` when the case was rejected.
    pub(crate) fn is_rejected(&self) -> bool {
        matches!(self, Outcome::Rejected { .. })
    }
}

/// Signature of one root decoder entrypoint under test. The function returns
/// the OBSERVED outcome; callers assert on it, the runner only transports it.
pub(crate) type Decode = fn(&[u8]) -> Outcome;

/// One hostile input with its provenance for diagnostics.
pub(crate) struct Case {
    pub name: String,
    pub bytes: Vec<u8>,
    pub offset: Option<usize>,
    pub byte: Option<u8>,
}

/// Per-case wall-clock budget; a slower case fails naming itself.
pub(crate) const CASE_BUDGET: Duration = Duration::from_secs(30);

/// Slack between the calling thread's watchdog deadline and the worker's own
/// elapsed measurement (scheduler jitter cannot fail a fast case).
const CASE_BUDGET_SLACK: Duration = Duration::from_millis(250);

/// Hex shown in a failure diagnostic.
pub(crate) const DIAG_HEX_LIMIT: usize = 128;

/// Lowercase hex of at most the first [`DIAG_HEX_LIMIT`] bytes.
pub(crate) fn hex_head(bytes: &[u8]) -> String {
    bytes
        .iter()
        .take(DIAG_HEX_LIMIT)
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join("")
}

fn diagnostic(case: &Case) -> String {
    format!(
        "case `{}` offset={:?} byte={:?} input[0..{}]={}",
        case.name,
        case.offset,
        case.byte,
        DIAG_HEX_LIMIT,
        hex_head(&case.bytes)
    )
}

struct Job {
    case: Case,
    decode: Decode,
}

struct CaseResult {
    elapsed: Duration,
    stats: AllocStats,
    outcome: Option<Outcome>,
    panicked: bool,
}

/// One persistent worker thread per runner: jobs are executed sequentially
/// with the allocation window (events + live/peak bytes) active INSIDE the
/// worker, so the thread-local count stays valid and undisturbed.
pub(crate) struct DecoderRunner {
    job_tx: Sender<Job>,
    result_rx: Receiver<CaseResult>,
}

impl DecoderRunner {
    pub(crate) fn new() -> Self {
        let (job_tx, job_rx) = channel::<Job>();
        let (result_tx, result_rx) = channel::<CaseResult>();
        std::thread::Builder::new()
            .name("hostile-decoder-worker".to_owned())
            // The decoders recurse up to rmp-serde's 1024-level bound; a debug
            // build needs more than the 2 MiB default thread stack for that.
            .stack_size(32 * 1024 * 1024)
            .spawn(move || {
                // Ends when the runner (and every clone of its sender) drops.
                while let Ok(job) = job_rx.recv() {
                    let started = Instant::now();
                    let (stats, outcome) = measure_allocations(|| {
                        catch_unwind(AssertUnwindSafe(|| (job.decode)(&job.case.bytes)))
                    });
                    let elapsed = started.elapsed();
                    let _ = result_tx.send(CaseResult {
                        elapsed,
                        stats,
                        outcome: outcome.as_ref().ok().cloned(),
                        panicked: outcome.is_err(),
                    });
                }
            })
            .expect("decoder worker thread spawns");
        Self { job_tx, result_rx }
    }

    /// Execute one hostile case: the watchdog deadline is the calling
    /// thread's `recv_timeout`, so a genuinely hung decoder is reported at
    /// the budget even though its worker stays stuck; that worker is
    /// detached (never joined) and cannot block teardown. Returns the
    /// observed [`Outcome`] and allocation [`AllocStats`] (events + peak
    /// live bytes; NO byte-size bound exists to assert).
    pub(crate) fn run_case(&self, case: &Case, decode: Decode) -> (Outcome, AllocStats) {
        let diag = diagnostic(case);
        self.job_tx
            .send(Job {
                case: Case {
                    name: case.name.clone(),
                    bytes: case.bytes.clone(),
                    offset: case.offset,
                    byte: case.byte,
                },
                decode,
            })
            .expect("decoder worker channel is alive");
        match self.result_rx.recv_timeout(CASE_BUDGET) {
            Ok(result) => {
                assert!(
                    result.elapsed <= CASE_BUDGET + CASE_BUDGET_SLACK,
                    "hostile case exceeded the {CASE_BUDGET:?} budget: elapsed={:?} {diag}",
                    result.elapsed
                );
                assert!(
                    !result.panicked,
                    "hostile case panicked (unwind caught): {diag}"
                );
                let outcome = result.outcome.unwrap_or_else(|| {
                    panic!("hostile case produced no observed outcome: {diag}")
                });
                (outcome, result.stats)
            }
            Err(RecvTimeoutError::Timeout) => panic!(
                "hostile case TIMED OUT after {CASE_BUDGET:?} (decoder hung; worker detached): {diag}"
            ),
            Err(RecvTimeoutError::Disconnected) => {
                panic!("decoder worker exited unexpectedly: {diag}")
            }
        }
    }
}

/// Aggregate sweep summary line: observed allocation EVENTS, PEAK LIVE
/// BYTES and DROPPED (untracked) window allocations. No total byte-size
/// allocation cap is documented in the repository (`SANE_PREALLOC_CAP` is a
/// per-container clamp, `MAX_RAW_WIRE_DEPTH` a depth bound), so the peak is
/// reported, never asserted; a nonzero `dropped` makes the peak a lower
/// bound (see the allocator module note).
pub(crate) fn sweep_summary(
    calls: usize,
    max_events: usize,
    peak_bytes: usize,
    dropped: usize,
) -> String {
    let bound_note = if dropped == 0 {
        "exact while tracked"
    } else {
        "LOWER BOUND: untracked window allocations dropped from the fixed table"
    };
    format!(
        "hostile sweep: {calls} decode calls, max observed allocation EVENTS {max_events}, \
         peak live bytes {peak_bytes} ({bound_note}; dropped {dropped}) — reported only: no \
         total byte-size allocation cap is documented in the repository; SANE_PREALLOC_CAP=4096 \
         is a per-container clamp and MAX_RAW_WIRE_DEPTH=256 is a depth bound, neither is a byte cap"
    )
}
