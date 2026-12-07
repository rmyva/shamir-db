//! Hostile-input decode vectors for handshake wire frames.
//!
//! Deterministic, bounded byte vectors (accepted-seed controls, every
//! proper prefix, every single-byte replacement at every offset from the
//! mandated set `{0x00, 0xFF, 0x7F, 0x80}`, and a fixed number of
//! fixed-seed pseudo-random full byte strings) are run through the same
//! `rmp_serde::from_slice::<WireType>` calls the production handshake
//! code uses.
//!
//! Every case runs on its own worker thread guarded by an mpsc
//! `recv_timeout` watchdog (2s). NOTE: a thread watchdog cannot preempt
//! a CPU-only decode loop — it can only detect that the worker never
//! signalled completion, at which point the worker thread is
//! intentionally leaked and the case fails. All generated vectors are
//! bounded (seed-sized, well under 4 KiB) and no recursion/depth is
//! involved, so each worker uses the configured 32 MiB stack
//! (`with_watchdog` sets it explicitly).
//!
//! These tests exercise only the synchronous serde codec on raw byte
//! slices — not `handle_connection`, its state machine, or any
//! production side effect. Header-aware inflation, duplicate/unknown
//! field handling, ticket-size policy, nesting depth and allocator
//! bounds are NOT covered (no test allocator is installed). No manual
//! wire fixtures are used: every seed is produced by the same producer
//! encoders (`rmp_serde::to_vec_named` / `rmp_serde::to_vec`) the
//! handshake uses.

use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use serde::de::DeserializeOwned;

use crate::connection::wire::{AuthInit, ClientProof, ResumeInit, ResumeProofInit};

/// Per-case wall-clock budget enforced by the worker watchdog.
const CASE_BUDGET: Duration = Duration::from_secs(2);
/// Number of fixed-seed pseudo-random full byte strings per wire type.
const RANDOM_STRINGS_PER_TYPE: usize = 16;
/// Mandated single-byte replacement set for mutation vectors.
const REPLACE_BYTES: [u8; 4] = [0x00, 0xFF, 0x7F, 0x80];
/// Panic-context hex dumps are capped at this many bytes.
const HEX_DUMP_LIMIT: usize = 128;

/// Expected decode outcome for a generated vector.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Outcome {
    /// The producer seed must decode and its canonical re-encoding must
    /// be byte-identical to the seed (producer-canonical control).
    MustAcceptSeed,
    /// The vector must be refused by the codec.
    MustRefuse,
    /// Either outcome is allowed; acceptance carries extra invariants
    /// (value differs from seed, stable re-encode/re-decode).
    AllowAny,
}

/// Fixed-seed xorshift64* pseudo-random generator (deterministic; no
/// external crates).
struct XorShift(u64);

impl XorShift {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn next_byte(&mut self) -> u8 {
        (self.next_u64() >> 24) as u8
    }
}

/// Hex dump of at most [`HEX_DUMP_LIMIT`] bytes, for panic context.
fn hex_bytes(frame: &[u8]) -> String {
    let take = frame.len().min(HEX_DUMP_LIMIT);
    let mut out = String::with_capacity(take * 2);
    for b in &frame[..take] {
        out.push_str(&format!("{b:02X}"));
    }
    if frame.len() > take {
        out.push_str("...");
    }
    out
}

/// Run `f` on a dedicated worker thread and enforce [`CASE_BUDGET`].
///
/// On timeout the worker thread is intentionally leaked (a thread
/// watchdog cannot preempt a CPU-only decode loop; see module docs).
fn with_watchdog<R, F>(case: String, f: F) -> R
where
    F: FnOnce() -> R + Send + 'static,
    R: Send + 'static,
{
    let (tx, rx) = mpsc::channel::<()>();
    let handle = thread::Builder::new()
        .name("hostile-input-case".to_owned())
        .stack_size(32 * 1024 * 1024)
        .spawn(move || {
            let r = f();
            let _ = tx.send(());
            r
        })
        .expect("spawn hostile-input watchdog worker thread");
    match rx.recv_timeout(CASE_BUDGET) {
        Ok(()) => match handle.join() {
            Ok(r) => r,
            Err(payload) => std::panic::resume_unwind(payload),
        },
        Err(mpsc::RecvTimeoutError::Timeout) => {
            panic!(
                "watchdog: case {case} exceeded {}s; worker thread intentionally leaked. \
                 A thread watchdog cannot preempt a CPU-only loop, so this indicates \
                 a hang beyond what this test design can bound.",
                CASE_BUDGET.as_secs()
            );
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => match handle.join() {
            Ok(r) => r,
            Err(payload) => std::panic::resume_unwind(payload),
        },
    }
}

/// Decode `frame` as `T`, enforce the invariants implied by `outcome`,
/// and always include the case name, length and hex dump (capped) in
/// panic context.
fn run_case<T, F, E, S>(
    case: String,
    frame: Vec<u8>,
    seed: Vec<u8>,
    ty: &'static str,
    encode: F,
    outcome: Outcome,
    same: S,
) where
    T: DeserializeOwned + Send + 'static,
    F: Fn(&T) -> Result<Vec<u8>, E> + Send + 'static,
    E: std::fmt::Display,
    S: Fn(&T, &T) -> bool + Send + 'static,
{
    // Every diagnostic below must show case and input hex; the input
    // hex is baked into the watchdog case context (computed before the
    // frame is moved into the worker closure) so the timeout panic
    // carries it too.
    let input_hex = hex_bytes(&frame);
    // Decorate `case` itself with the input hex so every panic inside
    // the worker closure (and the watchdog timeout) carries it.
    let case = format!("{case}; input={input_hex}");
    with_watchdog(case.clone(), move || {
        let hex = input_hex;
        let seed_decoded: T = rmp_serde::from_slice(&seed)
            .unwrap_or_else(|e| panic!("{case}: seed frame for {ty} does not decode: {e}"));
        let decoded: T = match rmp_serde::from_slice(&frame) {
            Ok(v) => v,
            Err(e) => match outcome {
                Outcome::MustRefuse => return,
                Outcome::AllowAny => return,
                Outcome::MustAcceptSeed => panic!(
                    "{case}: required acceptance of {ty} frame failed: {e}; \
                         len={} hex={hex}",
                    frame.len()
                ),
            },
        };
        let re_encoded = encode(&decoded)
            .unwrap_or_else(|e| panic!("{case}: re-encode of decoded {ty} failed: {e}"));
        let re_decoded: T = rmp_serde::from_slice(&re_encoded)
            .unwrap_or_else(|e| panic!("{case}: re-encoded {ty} frame does not decode: {e}"));
        let stable = encode(&re_decoded)
            .unwrap_or_else(|e| panic!("{case}: second encode of decoded {ty} failed: {e}"));
        assert_eq!(
            re_encoded,
            stable,
            "{case}: {ty} decode->encode->decode->encode is not stable; hex={}",
            hex_bytes(&re_encoded)
        );
        match outcome {
            Outcome::MustAcceptSeed => {
                assert_eq!(
                    re_encoded.as_slice(),
                    seed.as_slice(),
                    "{case}: producer encoding of decoded {ty} is not canonical (differs from \
                     producer encoder output); hex={}",
                    hex_bytes(&re_encoded)
                );
                assert!(
                    same(&decoded, &seed_decoded),
                    "{case}: accepted-seed control decoded value differs from seed value; \
                     input hex={hex}"
                );
            }
            // Accepted mutation/random vector: the decoded value must
            // differ from the seed value (field comparison; the wire
            // structs expose no derives).
            Outcome::AllowAny => assert!(
                !same(&decoded, &seed_decoded),
                "{case}: accepted {ty} vector decodes to a value equal to the seed value; \
                 input hex={hex}"
            ),
            Outcome::MustRefuse => panic!(
                "{case}: expected refusal of {ty} frame, but it decoded successfully; \
                 input hex={hex}"
            ),
        }
    });
}

/// Produce `n` full pseudo-random byte strings of `len` bytes from a
/// fixed seed (deterministic across runs and platforms).
fn random_frames(len: usize, n: usize, rng_seed: u64) -> Vec<Vec<u8>> {
    let mut rng = XorShift(rng_seed);
    (0..n)
        .map(|_| (0..len).map(|_| rng.next_byte()).collect::<Vec<u8>>())
        .collect()
}

/// Full hostile-input suite for one wire type:
/// - accepted-seed control (decode + canonical producer encoding),
/// - every single-byte replacement from [`REPLACE_BYTES`] at every
///   offset, skipping replacements that leave the byte unchanged,
/// - every proper prefix (all cuts `0..seed.len()`) must be refused
///   when decoded as this type,
/// - [`RANDOM_STRINGS_PER_TYPE`] fixed-seed pseudo-random full byte
///   strings with any defined outcome.
///
/// Every case runs under its own watchdog thread.
fn hostile_case_type<T, F, E, S>(
    name: &'static str,
    ty: &'static str,
    rng_seed: u64,
    encode: F,
    same: S,
) where
    T: DeserializeOwned + Send + 'static,
    F: Fn(&T) -> Result<Vec<u8>, E> + Copy + Send + 'static,
    E: std::fmt::Display,
    S: Fn(&T, &T) -> bool + Copy + Send + 'static,
{
    let seed = seed_frame(name);
    assert!(
        seed.len() <= 4096,
        "{name}: seed frame exceeds the 4 KiB corpus bound (len={})",
        seed.len()
    );

    // Accepted-seed control: decodes as this type, decoded value equals
    // the seed value (canonical bytes), producer encoding canonical.
    run_case::<T, F, E, S>(
        format!("{name} accepted-seed control"),
        seed.clone(),
        seed.clone(),
        ty,
        encode,
        Outcome::MustAcceptSeed,
        same,
    );

    // Single-byte replacements at every offset, mandated byte set.
    for pos in 0..seed.len() {
        for &b in REPLACE_BYTES.iter() {
            if seed[pos] == b {
                continue; // replacement leaves the byte unchanged
            }
            let mut frame = seed.clone();
            frame[pos] = b;
            run_case::<T, F, E, S>(
                format!("{name} offset {pos} byte {b:#04X}"),
                frame,
                seed.clone(),
                ty,
                encode,
                Outcome::AllowAny,
                same,
            );
        }
    }

    // Every proper prefix must be refused when decoded as this type
    // (empty frame included at cut = 0).
    for cut in 0..seed.len() {
        run_case::<T, F, E, S>(
            format!("{name} truncated to {cut} bytes"),
            seed[..cut].to_vec(),
            seed.clone(),
            ty,
            encode,
            Outcome::MustRefuse,
            same,
        );
    }

    // Fixed-seed pseudo-random full byte strings.
    for (i, frame) in random_frames(seed.len(), RANDOM_STRINGS_PER_TYPE, rng_seed)
        .into_iter()
        .enumerate()
    {
        run_case::<T, F, E, S>(
            format!("{name} random #{i}"),
            frame,
            seed.clone(),
            ty,
            encode,
            Outcome::AllowAny,
            same,
        );
    }
}

/// Produce the seed frame for a wire type using the same producer
/// encoders the handshake code uses (`to_vec_named` for struct-with-map
/// payloads, `to_vec` for the packed single-field payloads).
fn seed_frame(name: &str) -> Vec<u8> {
    match name {
        "auth_init" => rmp_serde::to_vec_named(&AuthInit {
            user: "alice".to_owned(),
            client_nonce: vec![7u8; 32],
            binding_mode: 1,
            version: 1,
        })
        .expect("encode AuthInit seed"),
        "client_proof" => rmp_serde::to_vec(&ClientProof {
            client_proof: vec![9u8; 64],
        })
        .expect("encode ClientProof seed"),
        "resume_init" => rmp_serde::to_vec_named(&ResumeInit {
            ticket: vec![1u8; 16],
            client_nonce: vec![7u8; 32],
            binding_mode: 1,
        })
        .expect("encode ResumeInit seed"),
        "resume_proof_init" => rmp_serde::to_vec(&ResumeProofInit {
            client_nonce: vec![7u8; 32],
        })
        .expect("encode ResumeProofInit seed"),
        other => panic!("unknown seed type {other}"),
    }
}

#[test]
fn auth_init_hostile_input() {
    hostile_case_type::<AuthInit, _, _, _>(
        "auth_init",
        "AuthInit",
        0x2545_F491_4F6C_DD1D,
        rmp_serde::to_vec_named,
        |a, b| {
            a.user == b.user
                && a.client_nonce == b.client_nonce
                && a.binding_mode == b.binding_mode
                && a.version == b.version
        },
    );
}

#[test]
fn client_proof_hostile_input() {
    hostile_case_type::<ClientProof, _, _, _>(
        "client_proof",
        "ClientProof",
        0x9E37_79B9_7F4A_7C15,
        rmp_serde::to_vec,
        |a, b| a.client_proof == b.client_proof,
    );
}

#[test]
fn resume_init_hostile_input() {
    hostile_case_type::<ResumeInit, _, _, _>(
        "resume_init",
        "ResumeInit",
        0xDEAD_BEEF_CAFE_F00D,
        rmp_serde::to_vec_named,
        |a, b| {
            a.ticket == b.ticket
                && a.client_nonce == b.client_nonce
                && a.binding_mode == b.binding_mode
        },
    );
}

#[test]
fn resume_proof_init_hostile_input() {
    hostile_case_type::<ResumeProofInit, _, _, _>(
        "resume_proof_init",
        "ResumeProofInit",
        0x0123_4567_89AB_CDEF,
        rmp_serde::to_vec,
        |a, b| a.client_nonce == b.client_nonce,
    );
}
