//! RED ORACLE (suspected production defect, kept red on purpose).
//!
//! Suspected defect: trailing bytes after a valid resume-OK message are
//! silently ignored by the production decode calls `rmp_serde::from_slice`
//! at `client/handshake/resume.rs:84` (bound) and `resume.rs:185` (unbound).
//!
//! rmp-serde 1.3.1 `from_slice` → `from_read_ref` deserializes ONE value
//! from the slice and never checks that the input is fully consumed, so a
//! hostile peer can append arbitrary bytes inside the frame body without a
//! typed refusal. This test asserts the CORRECT behavior (typed refusal of
//! trailing bytes); it stays red until the production sites enforce
//! exact-consumption. No production code is changed by this lane.
//!
//! Scope note: exactly ONE red-oracle test is kept here, targeting ONLY the
//! trailing-bytes behavior of the resume-OK decode (`resume.rs:84` / `:185`
//! — preferred oracle). The proof-OK trailing-bytes red test was removed to
//! keep this lane single-targeted.

use super::harness::{hex, ok_seed, watched_sync};
use crate::client::handshake::wire::WireResumeOk;

/// RED ORACLE (suspected production defect, kept red on purpose).
/// Trailing bytes after a valid resume-OK payload must be refused by the
/// production decode at `client/handshake/resume.rs:84` (bound) and
/// `resume.rs:185` (unbound); rmp-serde 1.3.1 accepts and ignores them.
#[test]
fn red_trailing_bytes_after_resume_ok_are_refused() {
    let (mut input, _) = ok_seed();
    let seed_len = input.len();
    let offset = seed_len; // index of the appended trailing byte
    let byte = 0xc0_u8; // a real trailing byte: msgpack nil
    let case = "red/trailing-resume-ok";
    input.push(byte);

    let verdict = watched_sync(case, &input, |bytes| {
        rmp_serde::from_slice::<WireResumeOk>(bytes).is_err()
    });
    assert!(
        verdict,
        "RED FINDING: trailing bytes after a valid resume-OK are accepted \
         by rmp_serde::from_slice (client/handshake/resume.rs:84 and :185), \
         case={case} offset={offset} byte={byte:#04x} seed_len={seed_len} \
         input={}",
        hex(&input)
    );
}
