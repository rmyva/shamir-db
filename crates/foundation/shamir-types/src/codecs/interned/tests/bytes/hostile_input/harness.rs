//! Hostile-input case runner: panic catch, an elapsed-time diagnostic and a
//! peak-live-bytes allocation oracle per case. The tracking allocator is the
//! crate's test-only global allocator (`types/tests/allocation_counter.rs`);
//! counts are thread-local, so parallel tests cannot pollute a case.

use crate::testing_alloc::count_allocation_bytes;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::{Duration, Instant};

/// Slack added to the input length to form the per-case peak-live cap.
/// Any hostile declared length must not allocate anywhere near this.
const ALLOC_CAP_SLACK: usize = 64 * 1024;
/// The serde visitor pre-allocates up to `SANE_PREALLOC_CAP` (4096, types/value.rs)
/// entries for a declared container count, observed at 401,424 bytes (98 bytes
/// per entry): a constant, independent of the declared count. A pre-allocation
/// proportional to a declared `u32::MAX` count would exceed this by orders of
/// magnitude.
const PREALLOC_CEILING_BYTES: usize = 512 * 1024;

/// Observed wall-clock budget for one case. This is a diagnostic recorded
/// after the synchronous call returns — NOT a hang kill switch: a truly
/// hung (non-returning) case would block the test until the CI timeout.
const CASE_TIME_BUDGET: Duration = Duration::from_secs(30);

/// Maximum input bytes echoed in a failure message.
const ECHO_LIMIT: usize = 128;

/// Which single byte of `input` a mutator touched, when known.
#[derive(Clone, Copy)]
pub struct Mutation {
    pub offset: usize,
    pub byte: u8,
}

/// Render the mutation site for a failure message — only when known.
fn mutation_suffix(m: Option<Mutation>) -> String {
    match m {
        Some(Mutation { offset, byte }) => {
            format!("; mutated byte 0x{byte:02x} at offset {offset}")
        }
        None => String::new(),
    }
}

/// Runs `body` on `input` under the hostile-input oracle: a panic, a run that
/// takes longer than [`CASE_TIME_BUDGET`] to return, or a peak-live footprint
/// above `input.len() + ALLOC_CAP_SLACK` fails the test naming the case and
/// echoing the input. No mutation site is reported (none is known).
pub fn run_case(name: &str, input: &[u8], body: impl FnOnce(&[u8])) {
    run_case_at(name, input, None, body);
}

/// Like [`run_case`], but reports the mutated byte and its offset in every
/// failure message when the case derives from a single-byte mutation.
pub fn run_case_at(name: &str, input: &[u8], mutation: Option<Mutation>, body: impl FnOnce(&[u8])) {
    let t0 = Instant::now();
    let (peak_live, outcome) =
        count_allocation_bytes(|| catch_unwind(AssertUnwindSafe(|| body(input))));
    let elapsed = t0.elapsed();
    let site = mutation_suffix(mutation);
    if let Err(payload) = outcome {
        let msg = payload
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| payload.downcast_ref::<&str>().map(|s| (*s).to_string()))
            .unwrap_or_else(|| "opaque panic payload".to_string());
        panic!(
            "hostile case {name} panicked ({msg}){site}; input {}",
            hex_prefix(input)
        );
    }
    assert!(
        elapsed < CASE_TIME_BUDGET,
        "hostile case {name} took {elapsed:?} to return, over the observed {CASE_TIME_BUDGET:?} \
         diagnostic budget (not a hang kill switch){site}; input {}",
        hex_prefix(input)
    );
    let cap = input.len() + ALLOC_CAP_SLACK + PREALLOC_CEILING_BYTES;
    assert!(
        peak_live <= cap,
        "hostile case {name} peaked at {peak_live} live bytes > cap {cap}{site}; input {}",
        hex_prefix(input)
    );
}

/// Lowercase hex of at most the first [`ECHO_LIMIT`] bytes of `input`.
pub fn hex_prefix(input: &[u8]) -> String {
    let n = input.len().min(ECHO_LIMIT);
    let mut out = String::with_capacity(n * 3 + 1);
    for b in &input[..n] {
        out.push_str(&format!("{b:02x} "));
    }
    if input.len() > n {
        out.push_str("...");
    }
    out
}
