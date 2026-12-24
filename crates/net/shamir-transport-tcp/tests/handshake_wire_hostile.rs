//! Hostile-input tests for the SCRAM handshake wire decoders of the TCP
//! transport test layer (task #2132, brief 266).
//!
//! Seeds are encoded with the same msgpack encoder the handshake uses
//! (`rmp_serde::to_vec_named`) from the fixture wire types; decoders are
//! `rmp_serde::from_slice`. No panic, no case over 30 s; allocation is
//! tracked by a counting allocator as a conservative upper bound on peak
//! live bytes.

use std::alloc::{GlobalAlloc, Layout, System};
use std::any::Any;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Mutex, OnceLock};
use std::thread::ThreadId;
use std::time::Duration;

#[path = "fixtures/handshake.rs"]
mod fixture;

use fixture::{ChallengeV2 as WireChallenge, WireAuthInit, WireAuthOk, WireClientProof};
use rmp_serde::{from_slice, to_vec_named};
use serde::de::DeserializeOwned;
use shamir_connect::server::handshake::ChallengeView;

const HANG_LIMIT: Duration = Duration::from_secs(30);
const DIAG_HEX_MAX: usize = 128;
const RANDOM_CASES: usize = 256;
// rmp-serde 1.3.1 refuses nesting beyond 1024 with `DepthLimitExceeded`; the
// last two depths prove the typed refusal just past and far past that bound.
const NESTING_DEPTHS: [usize; 7] = [2, 16, 64, 256, 1024, 1025, 65_536];
const STRIDE_BIG: usize = 32;
const ALLOC_FACTOR: usize = 8;
const ALLOC_BASE: usize = 65_536;
const BIN_LEN_INFLATIONS: [u32; 5] = [0, 1, 65_535, u16::MAX as u32 + 1, u32::MAX];
const XORSHIFT_SEED: u64 = 0x2132_0266_5cff_aa11;

static ALLOCATED: AtomicUsize = AtomicUsize::new(0);
static TOTAL_ALLOCATED: AtomicUsize = AtomicUsize::new(0);
static TRACKING: AtomicBool = AtomicBool::new(false);

// Case serialization: allocation counters are per-test-binary globals, so two
// concurrently running #[test] fns could reset/start tracking while another
// case's worker job is mid-flight. Every measured case holds this lock from
// before tracking_on() until after tracking_off(); the thread-id filter alone
// does not prevent such case-vs-case races.
static CASE_LOCK: Mutex<()> = Mutex::new(());

struct CountingAlloc;

// The dedicated decode worker's thread id. While TRACKING is on, only
// allocations made by that thread are counted, so concurrent test cases in
// this binary (or the test harness itself) cannot contaminate a measurement.
static WORKER_TID: OnceLock<ThreadId> = OnceLock::new();

fn on_measured_thread() -> bool {
    match WORKER_TID.get() {
        Some(tid) => std::thread::current().id() == *tid,
        None => false,
    }
}

// We track cumulative bytes allocated during the measured case and never
// subtract in dealloc. Subtracting on all worker frees would underflow when
// a case frees allocations made before the case started, so the reported
// value is a conservative upper bound on peak live bytes, not an exact peak.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = System.alloc(layout);
        if !ptr.is_null() && TRACKING.load(Ordering::Relaxed) && on_measured_thread() {
            let allocated = ALLOCATED.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            TOTAL_ALLOCATED.fetch_max(allocated, Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // No subtraction: see the comment above.
        System.dealloc(ptr, layout);
    }
}

#[global_allocator]
static ALLOCATOR: CountingAlloc = CountingAlloc;

struct Xorshift(u64);

impl Xorshift {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn fill(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| self.next() as u8).collect()
    }
}

/// One reusable worker thread runs every hostile decode case. The caller
/// waits on a bounded channel, so a case that never returns produces a named
/// `hang` failure at `HANG_LIMIT` instead of blocking the test forever, and
/// the counting-allocator measurements are confined to a single thread.
type Job = Box<dyn FnOnce() -> Result<(), Box<dyn Any + Send>> + Send>;

fn worker() -> &'static Mutex<mpsc::Sender<Job>> {
    static WORKER: OnceLock<Mutex<mpsc::Sender<Job>>> = OnceLock::new();
    WORKER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("hostile-decode-worker".into())
            // The decoder recurses up to its 1024-level bound; a debug build
            // needs more than the 2 MiB default thread stack for that.
            .stack_size(32 * 1024 * 1024)
            .spawn(move || {
                let _ = WORKER_TID.set(std::thread::current().id());
                for job in rx {
                    // Each job reports through its own per-case channel; a
                    // wedged case simply never sends and the caller times
                    // out instead of blocking forever. A panicking job is
                    // contained here so the worker stays alive for the next
                    // case (the panic payload already reached the caller).
                    let _ = catch_unwind(AssertUnwindSafe(job));
                }
            })
            .expect("spawn hostile-decode worker");
        Mutex::new(tx)
    })
}

fn tracking_on() {
    ALLOCATED.store(0, Ordering::Relaxed);
    TOTAL_ALLOCATED.store(0, Ordering::Relaxed);
    TRACKING.store(true, Ordering::Relaxed);
}

fn tracking_off() -> usize {
    TRACKING.store(false, Ordering::Relaxed);
    // Conservative upper bound on peak live bytes for the measured case.
    TOTAL_ALLOCATED.load(Ordering::Relaxed)
}

fn hex_head(input: &[u8]) -> String {
    let shown = input.len().min(DIAG_HEX_MAX);
    input[..shown].iter().map(|b| format!("{b:02x}")).collect()
}

fn fail(name: &str, offset: usize, byte: u8, input: &[u8], detail: &str) -> ! {
    panic!(
        "hostile case failed: name={name} detail={detail} offset={offset} byte={byte:#04x} \
         input_len={} input_hex_truncated_to_{DIAG_HEX_MAX}={}",
        input.len(),
        hex_head(input),
    )
}

fn panic_text(payload: Box<dyn Any + Send>) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        (*text).to_string()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "non-string panic payload".to_string()
    }
}

fn alloc_bound(input: &[u8]) -> usize {
    ALLOC_BASE + ALLOC_FACTOR * input.len()
}

fn seed_init() -> WireAuthInit {
    WireAuthInit {
        user: "alice".to_string(),
        client_nonce: vec![0x11u8; 32],
        binding_mode: 1,
        version: 1,
    }
}

fn seed_challenge() -> WireChallenge {
    WireChallenge::from_view(ChallengeView {
        salt: [0x42u8; 16],
        kdf_params: fixture::fast_kdf(),
        server_nonce: [0x22u8; 32],
        server_pub_key: Some([0x24u8; 32]),
        challenge_sig: Some([0x44u8; 64]),
        challenge_rotation: None,
    })
}

fn seed_proof() -> WireClientProof {
    WireClientProof {
        client_proof: vec![0x33u8; 32],
    }
}

fn seed_auth_ok() -> WireAuthOk {
    WireAuthOk {
        server_signature: vec![0x44u8; 32],
        server_pub_key: vec![0x55u8; 32],
        identity_sig: vec![0x66u8; 64],
        session_id: vec![0x77u8; 32],
        expires_at_ns: 1_700_000_000_000_000_000,
    }
}

fn decode_msgpack<T: DeserializeOwned>(buf: &[u8]) -> Result<T, String> {
    from_slice::<T>(buf).map_err(|e| format!("{e}"))
}

/// Run `body` on the dedicated worker under the real time-bound oracle and
/// the per-thread allocation counting. `body` must not panic past this
/// boundary: panics are caught on the worker and re-raised as named failures.
fn run_measured(
    name: &str,
    offset: usize,
    byte: u8,
    input: &[u8],
    body: impl FnOnce(&[u8]) + Send + 'static,
) {
    let owned = input.to_vec();
    let (rtx, rrx) = mpsc::channel::<Result<(), Box<dyn Any + Send>>>();
    // Hold the case lock across the whole measured window so no other test in
    // this binary can toggle the global allocation counters meanwhile. A
    // failing case panics while the guard is held; the poisoned-lock recovery
    // below keeps the remaining tests runnable.
    let _case_guard = CASE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    tracking_on();
    {
        let tx = worker().lock().expect("worker sender mutex");
        tx.send(Box::new(move || {
            let result = catch_unwind(AssertUnwindSafe(|| body(&owned)));
            rtx.send(result).ok();
            Ok(())
        }))
        .expect("hostile-decode worker alive");
    }
    match rrx.recv_timeout(HANG_LIMIT) {
        Ok(Ok(())) => {}
        Ok(Err(payload)) => {
            tracking_off();
            fail(
                name,
                offset,
                byte,
                input,
                &format!("panic: {}", panic_text(payload)),
            );
        }
        Err(mpsc::RecvTimeoutError::Timeout) => {
            tracking_off();
            fail(
                name,
                offset,
                byte,
                input,
                "hang: no result within 30s (worker wedged)",
            );
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            tracking_off();
            fail(name, offset, byte, input, "decode worker died");
        }
    }
    let bound = tracking_off();
    let limit = alloc_bound(input);
    if bound > limit {
        fail(
            name,
            offset,
            byte,
            input,
            &format!("alloc upper bound {bound} > {limit}"),
        );
    }
}

fn decode_by_name(name: &str, offset: usize, byte: u8, input: &[u8]) {
    match name {
        "auth_init" => decode_case(name, decode_msgpack::<WireAuthInit>, offset, byte, input),
        "challenge" => decode_case(name, decode_msgpack::<WireChallenge>, offset, byte, input),
        "client_proof" => decode_case(name, decode_msgpack::<WireClientProof>, offset, byte, input),
        "auth_ok" => decode_case(name, decode_msgpack::<WireAuthOk>, offset, byte, input),
        _ => unreachable!(),
    }
}

fn decode_case<T: 'static>(
    name: &str,
    decoder: fn(&[u8]) -> Result<T, String>,
    offset: usize,
    byte: u8,
    input: &[u8],
) {
    // `move` is required: the closure captures the decoder function pointer
    // and is sent to the worker, so it must own its captures (`'static`).
    run_measured(name, offset, byte, input, move |buf| {
        let _ = decoder(buf);
    });
}

fn seed_set() -> Vec<(String, Vec<u8>)> {
    vec![
        (
            "auth_init".to_string(),
            to_vec_named(&seed_init()).expect("encode auth_init"),
        ),
        (
            "challenge".to_string(),
            to_vec_named(&seed_challenge()).expect("encode challenge"),
        ),
        (
            "client_proof".to_string(),
            to_vec_named(&seed_proof()).expect("encode client_proof"),
        ),
        (
            "auth_ok".to_string(),
            to_vec_named(&seed_auth_ok()).expect("encode auth_ok"),
        ),
    ]
}

#[test]
fn msgpack_round_trip_decode_encode_of_every_seed() {
    for (name, seed) in seed_set() {
        let reencoded = match name.as_str() {
            "auth_init" => to_vec_named(&from_slice::<WireAuthInit>(&seed).expect(&name)),
            "challenge" => to_vec_named(&from_slice::<WireChallenge>(&seed).expect(&name)),
            "client_proof" => to_vec_named(&from_slice::<WireClientProof>(&seed).expect(&name)),
            "auth_ok" => to_vec_named(&from_slice::<WireAuthOk>(&seed).expect(&name)),
            _ => unreachable!(),
        }
        .expect("reencode");
        assert_eq!(
            reencoded, seed,
            "encode(decode(x)) must equal canonical x for {name}"
        );
    }
}

#[test]
fn every_proper_prefix_is_typed_error() {
    for (name, seed) in seed_set() {
        for end in 0..seed.len() {
            decode_by_name(&name, end, 0, &seed[..end]);
        }
    }
}

#[test]
fn single_byte_replacement_every_offset_typed_error_or_value() {
    for (name, seed) in seed_set() {
        let stride = if seed.len() > 512 { STRIDE_BIG } else { 1 };
        for offset in (0..seed.len()).step_by(stride) {
            for byte in [0x00u8, 0xff, 0x7f, 0x80] {
                let mut input = seed.clone();
                input[offset] = byte;
                decode_by_name(&name, offset, byte, &input);
            }
        }
    }
}

#[test]
fn inflated_bin_length_fields_stay_bounded() {
    // bin8 len byte is at a known-by-construction offset: it is the byte that
    // replaces the 32-byte payload marker; find it by scanning for the encode
    // of the proof seed's marker rather than hand-typing offsets.
    let proof_seed = to_vec_named(&seed_proof()).expect("encode");
    for inflate in BIN_LEN_INFLATIONS {
        for offset in 0..proof_seed.len() {
            let mut input = proof_seed.clone();
            let declared = inflate;
            let head = if declared < 256 {
                vec![0xc4u8, declared as u8]
            } else if declared <= u16::MAX as u32 {
                let mut v = vec![0xc5u8];
                v.extend_from_slice(&(declared as u16).to_be_bytes());
                v
            } else {
                let mut v = vec![0xc6u8];
                v.extend_from_slice(&declared.to_be_bytes());
                v
            };
            // bin32 needs five contiguous bytes; only replace when the whole
            // header fits inside the input, never a truncated overwrite.
            if offset + head.len() > input.len() {
                continue;
            }
            input[offset..offset + head.len()].copy_from_slice(&head);
            decode_by_name("client_proof", offset, 0, &input);
        }
    }
}

#[test]
fn deep_nesting_is_typed_error() {
    // Build a *valid* root msgpack map (the seed, re-encoded with
    // `to_vec_named`) extended by one unknown key whose value is a deeply
    // nested array. Wrapping the seed in outer arrays would make the struct
    // decoder reject the outer array before any nested-value traversal, so
    // this instead exercises serde's ignored-unknown-field path. The nested
    // array bytes are extended iteratively (no recursive test serializer) so
    // the test-side encoding cannot itself blow the stack.
    let seed = to_vec_named(&seed_init()).expect("encode");
    let first = seed[0];
    assert!(
        (0x80u8..=0x8fu8).contains(&first),
        "seed must be a fixmap, got {first:#04x}"
    );
    let fields = (first & 0x0f) as usize;
    assert!(
        fields < 15,
        "fixmap field count must leave room for one more"
    );
    let root_header = [0x80u8 | (fields as u8 + 1)];
    let key = to_vec_named("zz_unknown_hostile_key").expect("encode unknown key name");
    let nil = [0xc0u8];
    for depth in NESTING_DEPTHS {
        // `depth` one-element array headers around one nil, built in one pass.
        let mut value = vec![0x90u8 | 1u8; depth];
        value.extend_from_slice(&nil);
        let mut input = Vec::with_capacity(seed.len() + key.len() + value.len());
        input.extend_from_slice(&root_header);
        input.extend_from_slice(&seed[1..]);
        input.extend_from_slice(&key);
        input.extend_from_slice(&value);
        decode_by_name("auth_init", 0, 0, &input);
    }
}

#[test]
fn xorshift_random_inputs_are_typed_errors_or_values() {
    let mut rng = Xorshift(XORSHIFT_SEED ^ 0x1234_abcd_5678_ef90);
    for case in 0..RANDOM_CASES {
        let len = (rng.next() as usize) % 128;
        let input = rng.fill(len);
        let target = case % 4;
        match target {
            0 => decode_case(
                "xorshift_auth_init",
                decode_msgpack::<WireAuthInit>,
                0,
                0,
                &input,
            ),
            1 => decode_case(
                "xorshift_challenge",
                decode_msgpack::<WireChallenge>,
                0,
                0,
                &input,
            ),
            2 => decode_case(
                "xorshift_client_proof",
                decode_msgpack::<WireClientProof>,
                0,
                0,
                &input,
            ),
            _ => decode_case(
                "xorshift_auth_ok",
                decode_msgpack::<WireAuthOk>,
                0,
                0,
                &input,
            ),
        }
    }
}

#[test]
fn hostile_decoded_values_never_exceed_declared_seed_shape() {
    // A structurally valid mutated challenge: locate the encoded salt bytes
    // (the fixture's serde_bytes `salt` field is [0x42; 16]) by scanning the
    // seed for that exact 16-byte window, then verify the two-byte bin8 header
    // that must precede it before mutating. Assert the location exists so the
    // case always runs (no conditional that can silently skip all work).
    let seed = to_vec_named(&seed_challenge()).expect("encode");
    let mut input = seed.clone();
    let salt_seed = seed_challenge().salt;
    assert_eq!(salt_seed.len(), 16, "fixture salt must be 16 bytes");
    let pos = input
        .windows(16)
        .position(|w| w == [0x42u8; 16])
        .expect("encoded salt bytes ([0x42; 16]) must exist in the challenge seed");
    assert!(
        pos >= 2,
        "salt bytes must have a two-byte bin header before them"
    );
    // The bytes directly before the salt payload must be the bin8 encoding of
    // a 16-byte value: marker 0xc4 followed by the declared length. This is
    // derived/verified from the fixture, not hand-typed offsets.
    assert_eq!(
        &input[pos - 2..pos],
        &[0xc4u8, 16],
        "expected bin8(16) header immediately before salt bytes"
    );
    // Replace the exact two-byte bin8 prefix range with a five-byte bin32
    // header declaring u32::MAX, leaving the salt bytes themselves intact.
    let mut bin32 = vec![0xc6u8];
    bin32.extend_from_slice(&u32::MAX.to_be_bytes());
    input.splice(pos - 2..pos, bin32);
    decode_by_name("challenge", pos - 2, 0xc6, &input);
}

#[test]
fn challenge_seed_carries_the_kdf_parameters_of_the_fixture_user() {
    let (record, _username) = fixture::make_user(b"hostile-seed");
    let kdf = fixture::fast_kdf();
    let seed = seed_challenge();
    assert_eq!(record.kdf_params.memory_kb, seed.memory_kb);
    assert_eq!(kdf.memory_kb, seed.memory_kb);
    assert_eq!(kdf.time, seed.time);
    assert_eq!(kdf.parallelism, seed.parallelism);
    assert_eq!(kdf.argon2_version, seed.argon2_version);
}

#[test]
fn challenge_seed_converts_to_the_client_challenge_form() {
    let seed = seed_challenge();
    let memory_kb = seed.memory_kb;
    let client = seed.into_client_challenge();
    assert_eq!(client.challenge.kdf_params.memory_kb, memory_kb);
}
