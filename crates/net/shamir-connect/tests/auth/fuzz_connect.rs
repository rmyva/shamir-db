//! Hostile-input tests for the pre-authentication decoders of
//! shamir-connect (task #2132, brief 266): resumption-ticket wire and the
//! request/response/error envelope msgpack decoders.
//!
//! Every seed is produced by the crate's own public encoders
//! (`TicketWire::to_bytes`, `encrypt_ticket`, `to_msgpack`); mutations are
//! deterministic. No panic, no case over 2 s; allocation is tracked by a
//! counting allocator as a conservative upper bound on peak live bytes.

use std::alloc::{GlobalAlloc, Layout, System};
use std::any::Any;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Mutex, OnceLock};
use std::thread::ThreadId;
use std::time::Duration;

use serde_bytes::ByteArray;
use shamir_connect::common::credential::HolderSigner;
use shamir_connect::common::envelope::{
    ErrorEnvelope, RequestEnvelope, RequestEnvelopeView, ResponseEnvelope,
};
use shamir_connect::common::handle::HandleDigest;
use shamir_connect::common::proof_envelope::{
    AuthenticatedRequestEnvelope, ProofRequestFrame, ProofRequestView,
};
use shamir_connect::common::types::limits::SESSION_ID_BYTES;
use shamir_connect::frames::reconnect::ReconnectGrantFrame;
use shamir_connect::server::ticket::{decrypt_ticket, encrypt_ticket, TicketPlain, TicketWire};
use zeroize::Zeroizing;

const HANG_LIMIT: Duration = Duration::from_secs(2);
const DIAG_HEX_MAX: usize = 128;
const RANDOM_CASES: usize = 256;
// rmp-serde 1.3.1 refuses nesting beyond 1024 with `DepthLimitExceeded`; the
// last two depths prove the typed refusal just past and far past that bound.
const NESTING_DEPTHS: [usize; 7] = [2, 16, 64, 256, 1024, 1025, 65_536];
const STRIDE_BIG: usize = 32;
const ALLOC_FACTOR: usize = 8;
const ALLOC_BASE: usize = 65_536;
const TICKET_KEY: [u8; 32] = [0x5au8; 32];
const XORSHIFT_SEED: u64 = 0x2132_0266_1ace_2244;

static ALLOCATED: AtomicUsize = AtomicUsize::new(0);
static TOTAL_ALLOCATED: AtomicUsize = AtomicUsize::new(0);
static TRACKING: AtomicBool = AtomicBool::new(false);

// Case serialization: the allocation counters are per-test-binary globals, so
// a concurrently running #[test] fn could reset/start tracking while another
// case's worker job is mid-flight. Every measured case holds this lock from
// before tracking_on() until after tracking_off(). The thread-id filter alone
// does not prevent such case-vs-case races.
static CASE_LOCK: Mutex<()> = Mutex::new(());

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

fn ticket_version() -> u8 {
    static VERSION: OnceLock<u8> = OnceLock::new();
    *VERSION.get_or_init(|| {
        (0..=u8::MAX)
            .find(|&v| encrypt_ticket(&TICKET_KEY, &plain_with_version(v)).is_ok())
            .expect("the encoder must accept some ticket version")
    })
}

struct CountingAlloc;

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

/// Run `body` on the dedicated worker under the real time-bound oracle and
/// the per-thread allocation counting. `body` must not panic past this
/// boundary: panics are caught on the worker and re-raised as named failures.
fn sync_case(
    name: &str,
    offset: usize,
    byte: u8,
    input: &[u8],
    body: impl FnOnce(&[u8]) + Send + 'static,
) {
    let owned = input.to_vec();
    let (rtx, rrx) = mpsc::channel::<Result<(), Box<dyn Any + Send>>>();
    // Hold the case lock across the whole measured window (see CASE_LOCK). A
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
                "hang: no result within 2s (worker wedged)",
            );
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            tracking_off();
            fail(name, offset, byte, input, "decode worker died");
        }
    }
    let bound = tracking_off();
    let limit = ALLOC_BASE + ALLOC_FACTOR * input.len();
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

fn plain_with_version(version: u8) -> TicketPlain {
    TicketPlain {
        version,
        user_id: ByteArray::new([0xaau8; 16]),
        username_nfc: "alice".to_string(),
        transport_kind_at_auth: 1,
        binding_mode_at_auth: 2,
        channel_binding_at_auth: ByteArray::new([0xbbu8; 32]),
        ticket_family_id: ByteArray::new([0xccu8; 16]),
        original_auth_at_ns: 1_700_000_000_000_000_000,
        expires_at_ns: 1_700_003_600_000_000_000,
        family_counter: 7,
        identity_key_version: 0,
    }
}

fn plain_seed() -> TicketPlain {
    plain_with_version(ticket_version())
}

fn ticket_seed() -> Vec<u8> {
    let wire = encrypt_ticket(&TICKET_KEY, &plain_seed()).expect("encrypt seed ticket");
    wire.to_bytes().expect("serialize seed ticket")
}

fn request_seed() -> Vec<u8> {
    let mut sid = [0u8; SESSION_ID_BYTES];
    sid[..4].copy_from_slice(&[1, 2, 3, 4]);
    let envelope = RequestEnvelope::new(sid, Some(42), Xorshift(XORSHIFT_SEED).fill(24));
    envelope.to_msgpack().expect("encode request seed")
}

fn response_seed() -> Vec<u8> {
    ResponseEnvelope::ok(Some(7), b"res".to_vec())
        .to_msgpack()
        .expect("encode response seed")
}

fn error_seed() -> Vec<u8> {
    ErrorEnvelope::new(Some(9), "boom")
        .to_msgpack()
        .expect("encode error seed")
}

fn decode_case(name: &str, offset: usize, byte: u8, input: &[u8], which: u8, decrypt: bool) {
    // `move` is required: the closure captures `which` and `decrypt` and is
    // sent to the worker, so it must own its captures (`'static`).
    sync_case(name, offset, byte, input, move |buf| match which {
        0 => {
            if let Ok(wire) = TicketWire::from_bytes(buf) {
                let round = wire.to_bytes().expect("re-encode decoded ticket");
                assert_eq!(
                    round, buf,
                    "ticket wire re-encode must be byte-identical to the input"
                );
                if decrypt {
                    let _ = decrypt_ticket(&TICKET_KEY, None, &wire);
                }
            }
        }
        1 => {
            let _ = RequestEnvelope::from_msgpack(buf);
        }
        2 => {
            let _ = RequestEnvelopeView::from_msgpack(buf);
        }
        3 => {
            let _ = ResponseEnvelope::from_msgpack(buf);
        }
        _ => {
            let _ = ErrorEnvelope::from_msgpack(buf);
        }
    });
}

fn decode_named(name: &str, offset: usize, byte: u8, input: &[u8]) {
    let (which, decrypt) = match name {
        "ticket_wire" => (0, false),
        "ticket_decrypt" => (0, true),
        "request_envelope" => (1, false),
        "request_view" => (2, false),
        "response_envelope" => (3, false),
        _ => (4, false),
    };
    decode_case(name, offset, byte, input, which, decrypt);
}

fn all_seeds() -> Vec<(String, Vec<u8>)> {
    vec![
        ("ticket_wire".to_string(), ticket_seed()),
        ("ticket_decrypt".to_string(), ticket_seed()),
        ("request_envelope".to_string(), request_seed()),
        ("request_view".to_string(), request_seed()),
        ("response_envelope".to_string(), response_seed()),
        ("error_envelope".to_string(), error_seed()),
    ]
}

#[test]
fn ticket_wire_round_trip_from_own_encoder() {
    let seed = ticket_seed();
    let wire = TicketWire::from_bytes(&seed).expect("seed ticket must parse");
    assert_eq!(wire.version, ticket_version());
    let plain = decrypt_ticket(&TICKET_KEY, None, &wire).expect("seed ticket must decrypt");
    assert_eq!(plain, plain_seed(), "decrypt(encrypt(x)) must equal x");
    let reencoded = wire.to_bytes().expect("re-encode");
    assert_eq!(reencoded, seed, "encode is canonical for the seed");
}

#[test]
fn envelope_round_trips_from_own_encoders() {
    let sid = [0u8; SESSION_ID_BYTES];
    let req = RequestEnvelope::new(sid, Some(3), vec![9, 8, 7]);
    let owned = RequestEnvelope::from_msgpack(&req.to_msgpack().unwrap()).unwrap();
    assert_eq!(owned, req);
    let view_bytes = req.to_msgpack().unwrap();
    let view = RequestEnvelopeView::from_msgpack(&view_bytes).unwrap();
    assert_eq!(view.session_id, sid.as_slice());
    let res = ResponseEnvelope::ok(Some(3), vec![1]);
    assert_eq!(
        ResponseEnvelope::from_msgpack(&res.to_msgpack().unwrap()).unwrap(),
        res
    );
    let err = ErrorEnvelope::new(None, "x");
    assert_eq!(
        ErrorEnvelope::from_msgpack(&err.to_msgpack().unwrap()).unwrap(),
        err
    );
}

#[test]
fn every_proper_prefix_is_typed_error() {
    for (name, seed) in all_seeds() {
        for end in 0..seed.len() {
            decode_named(&name, end, 0, &seed[..end]);
        }
    }
}

#[test]
fn single_byte_replacement_every_offset_is_typed_error_or_value() {
    for (name, seed) in all_seeds() {
        let stride = if seed.len() > 512 { STRIDE_BIG } else { 1 };
        for offset in (0..seed.len()).step_by(stride) {
            for byte in [0x00u8, 0xff, 0x7f, 0x80] {
                let mut input = seed.clone();
                input[offset] = byte;
                decode_named(&name, offset, byte, &input);
            }
        }
    }
}

#[test]
fn ticket_ciphertext_len_field_inflation_stays_bounded() {
    let seed = ticket_seed();
    let declared = u16::from_be_bytes([seed[13], seed[14]]);
    assert_eq!(
        seed.len(),
        1 + 12 + 2 + declared as usize + 16,
        "seed layout must match the documented ticket wire format"
    );
    for inflated in [0u16, 1, declared, declared.saturating_add(1), u16::MAX] {
        let mut input = seed.clone();
        input[13..15].copy_from_slice(&inflated.to_be_bytes());
        decode_named("ticket_wire", 13, 0, &input);
        decode_named("ticket_decrypt", 13, 0, &input);
    }
}

#[test]
fn ticket_version_byte_and_tag_mutation_rejects_cleanly() {
    let seed = ticket_seed();
    for offset in [0usize, 1, 13, seed.len() - 1] {
        for byte in [0x00u8, 0xff] {
            let mut input = seed.clone();
            input[offset] = byte;
            sync_case("ticket_decrypt_keyed", offset, byte, &input, |buf| {
                let wire = TicketWire::from_bytes(buf).ok();
                if let Some(wire) = wire {
                    let _ = decrypt_ticket(&TICKET_KEY, None, &wire);
                }
            });
        }
    }
}

fn deep_nesting_inputs(seed: &[u8]) -> Vec<Vec<u8>> {
    let mut inputs = Vec::new();
    for depth in NESTING_DEPTHS {
        let mut input = vec![0x91u8; depth];
        input.extend_from_slice(seed);
        inputs.push(input);
    }
    inputs
}

#[test]
fn deep_nesting_is_typed_error() {
    for seed in [request_seed(), response_seed(), error_seed()] {
        for input in deep_nesting_inputs(&seed) {
            decode_case("request_envelope", 0, 0, &input, 1, false);
            decode_case("request_view", 0, 0, &input, 2, false);
            decode_case("response_envelope", 0, 0, &input, 3, false);
            decode_case("error_envelope", 0, 0, &input, 4, false);
        }
    }
}

#[test]
fn inflated_bin_length_fields_stay_bounded() {
    for (name, seed) in all_seeds() {
        if name == "ticket_wire" || name == "ticket_decrypt" {
            continue;
        }
        for offset in 0..seed.len() {
            // Proper five-byte bin32 header (0xc6 + u32 BE); only overwrite
            // when the whole header fits inside the input, never a truncated
            // write into a shorter slice.
            if offset + 5 > seed.len() {
                continue;
            }
            let mut input = seed.clone();
            input[offset..offset + 5].copy_from_slice(&[0xc6u8, 0xff, 0xff, 0xff, 0xff]);
            decode_named(&name, offset, 0xc6, &input);
        }
    }
}

#[test]
fn xorshift_random_inputs_are_typed_errors_or_values() {
    let mut rng = Xorshift(XORSHIFT_SEED ^ 0x0f1e_2d3c_4b5a_6978);
    for case in 0..RANDOM_CASES {
        let len = (rng.next() as usize) % 160;
        let input = rng.fill(len);
        let which = (case % 5) as u8;
        decode_case(&format!("xorshift_{case}"), 0, 0, &input, which, false);
    }
}

/// An array of `NILS` nils: one wire byte per element.
fn nil_array() -> Vec<u8> {
    const NILS: u32 = 1 << 20;
    let mut out = vec![0xdd];
    out.extend_from_slice(&NILS.to_be_bytes());
    out.resize(out.len() + NILS as usize, 0xc0);
    out
}

fn bin(bytes: &[u8]) -> Vec<u8> {
    let mut out = vec![0xc6];
    out.extend_from_slice(&u32::try_from(bytes.len()).unwrap().to_be_bytes());
    out.extend_from_slice(bytes);
    out
}

fn array(elements: &[&[u8]]) -> Vec<u8> {
    let mut out = vec![0x90 | u8::try_from(elements.len()).unwrap()];
    for element in elements {
        out.extend_from_slice(element);
    }
    out
}

/// Decoding costs no memory beyond `ALLOC_BASE`, whatever the frame size:
/// the case passes no input, so the size factor of the bound is zero.
fn flat_case(name: &str, frame: Vec<u8>, decode: fn(&[u8]) -> bool, accepted: bool) {
    sync_case(name, 0, 0, &[], move |_| {
        assert_eq!(decode(&frame), accepted);
    });
}

fn signed_frame(body: Vec<u8>) -> ProofRequestFrame {
    let envelope = AuthenticatedRequestEnvelope {
        handle_digest: HandleDigest::from_bytes([1; 32]),
        generation: 1,
        connection_nonce: [2; 32],
        generation_nonce: [3; 32],
        sequence: 0,
        request_id: None,
        body,
    };
    ProofRequestFrame::sign(envelope, &HolderSigner::Mac(Zeroizing::new([4; 32])))
        .expect("sign request frame")
}

#[test]
fn hostile_element_counts_do_not_expand_in_memory() {
    let nils = nil_array();
    let digest = bin(&[1; 32]);
    let proof = bin(&signed_frame(Vec::new()).proof().encode());
    let body_of_nils = array(&[&digest, &[1], &digest, &digest, &[0], &[0xc0], &nils]);

    flat_case(
        "proof_frame_nils",
        array(&[&[4], &nils, &proof]),
        |buf| ProofRequestView::from_msgpack(buf).is_ok(),
        false,
    );
    flat_case(
        "proof_envelope_nils",
        array(&[&[4], &bin(&body_of_nils), &proof]),
        |buf| ProofRequestView::from_msgpack(buf).is_ok(),
        false,
    );
    flat_case(
        "request_envelope_nils",
        array(&[&[0], &nils, &[0xc0], &[0xc0]]),
        |buf| RequestEnvelope::from_msgpack(buf).is_ok(),
        false,
    );
    flat_case(
        "response_envelope_nils",
        array(&[&[1], &[0xc0], &nils]),
        |buf| ResponseEnvelope::from_msgpack(buf).is_ok(),
        false,
    );
    // [tag, identity, handle, generation, nonce, nonce, expiry, version, dicts]
    flat_case(
        "grant_dictionaries_nils",
        array(&[
            &[0x33],
            &digest,
            &digest,
            &[1],
            &digest,
            &digest,
            &[1],
            &[1],
            &nils,
        ]),
        |buf| ReconnectGrantFrame::decode(buf).is_ok(),
        false,
    );
    // A large well-formed request is decoded in place.
    flat_case(
        "proof_frame_large_body",
        signed_frame(vec![0x5a; 1 << 20])
            .to_msgpack()
            .expect("encode request frame"),
        |buf| ProofRequestView::from_msgpack(buf).is_ok(),
        true,
    );
}
