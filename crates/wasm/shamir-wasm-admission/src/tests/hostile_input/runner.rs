//! Case runner: 30-second hang guard, panic capture, hex diagnostics and the
//! fixed-seed xorshift PRNG. Std only, no external crate.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use crate::types::{AdmissionError, AdmissionPolicy, ModuleReport};

/// Wall-clock guard for one hostile case.
pub(crate) const CASE_GUARD: Duration = Duration::from_secs(30);

const HEX_HEAD_BYTES: usize = 128;

/// The decoder result for one case, or a diagnostic naming the case when it
/// panicked or hung.
pub(crate) type Outcome = Result<Result<ModuleReport, AdmissionError>, String>;

fn hex_head(bytes: &[u8]) -> String {
    let head = bytes.len().min(HEX_HEAD_BYTES);
    let mut text = String::with_capacity(head * 3 + 1);
    for byte in &bytes[..head] {
        text.push_str(&format!("{byte:02x} "));
    }
    text
}

fn diagnostic(
    name: &str,
    bytes: &[u8],
    why: &str,
    offset: Option<usize>,
    byte: Option<u8>,
) -> String {
    let at = offset
        .map(|value| value.to_string())
        .unwrap_or_else(|| "default".to_string());
    let replaced = byte
        .map(|value| format!("{value:#04x}"))
        .unwrap_or_else(|| "default".to_string());
    format!(
        "case {name} ({why}); offset {at}; byte {replaced}; input hex (max {HEX_HEAD_BYTES} bytes): {}",
        hex_head(bytes)
    )
}

/// The full diagnostic for a failed property assertion: case, why, offset,
/// byte and input hex.
pub(crate) fn diagnose(name: &str, bytes: &[u8], outcome: &Outcome) -> String {
    match outcome {
        Ok(_) => diagnostic(name, bytes, "unexpected result", None, None),
        Err(text) => text.clone(),
    }
}

/// Runs `admit_module` under `policy` in a guarded thread: a panic or more
/// than [`CASE_GUARD`] elapsed fails with the case name, offset, input hex.
/// The timed-out worker thread cannot be killed and is abandoned.
pub(crate) fn run(name: &str, bytes: &[u8], policy: &AdmissionPolicy) -> Outcome {
    run_at(name, bytes, policy, None, None)
}

/// Like [`run`], with the failing offset and byte for the diagnostic; the
/// named defaults "default" are printed when they are unknown.
pub(crate) fn run_at(
    name: &str,
    bytes: &[u8],
    policy: &AdmissionPolicy,
    offset: Option<usize>,
    byte: Option<u8>,
) -> Outcome {
    let (sender, receiver) = mpsc::channel();
    let case = name.to_string();
    let input = bytes.to_vec();
    let policy = *policy;
    let spawned = thread::Builder::new().name(case).spawn(move || {
        let result = catch_unwind(AssertUnwindSafe(|| crate::admit_module(&input, &policy)));
        let _ = sender.send(result);
    });
    if spawned.is_err() {
        return Err(diagnostic(
            name,
            bytes,
            "worker thread spawn failed",
            offset,
            byte,
        ));
    }
    match receiver.recv_timeout(CASE_GUARD) {
        Ok(Ok(result)) => Ok(result),
        Ok(Err(payload)) => {
            let why = match payload.downcast_ref::<String>() {
                Some(text) => format!("panicked: {text}"),
                None => "panicked (non-string payload)".to_string(),
            };
            Err(diagnostic(name, bytes, &why, offset, byte))
        }
        Err(_) => Err(diagnostic(
            name,
            bytes,
            "no result within 30s: hang suspected",
            offset,
            byte,
        )),
    }
}

/// Admission policy with the default limits.
pub(crate) fn admission() -> AdmissionPolicy {
    AdmissionPolicy::Admission(crate::AdmissionLimits::default())
}

/// Fixed-seed xorshift64* PRNG; deterministic, std only.
pub(crate) struct Rng(u64);

impl Rng {
    /// Seeds the generator; the seed is ORed with 1 to stay nonzero.
    pub(crate) fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    /// The next raw 64-bit value.
    pub(crate) fn next(&mut self) -> u64 {
        let mut state = self.0;
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        self.0 = state;
        state.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// The next pseudo-random byte.
    pub(crate) fn byte(&mut self) -> u8 {
        (self.next() >> 33) as u8
    }

    /// A pseudo-random value below `bound`.
    pub(crate) fn below(&mut self, bound: usize) -> usize {
        (self.next() % u64::from(u32::try_from(bound.max(1)).unwrap_or(u32::MAX))) as usize
    }
}
