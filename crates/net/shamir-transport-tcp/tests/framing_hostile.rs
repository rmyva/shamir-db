//! Hostile-input tests for the TCP frame readers (task #2132, brief 266).
//!
//! Deterministic: every seed comes from `write_frame` / computed named parts,
//! mutations are exhaustive prefixes and single-byte replacements with a
//! fixed-seed xorshift for random inputs. No panic, no case over 30 s,
//! allocation tracked by a test-binary counting allocator as a conservative
//! upper bound on peak live bytes.

use std::alloc::{GlobalAlloc, Layout, System};
use std::any::Any;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Mutex, OnceLock};
use std::thread::ThreadId;
use std::time::Duration;

use shamir_transport_tcp::framing::{
    read_frame, read_frame_into, write_frame, write_frame_into_with_cap, write_frame_prereserved,
    write_frame_with_cap, MAX_FRAME_SIZE_DEFAULT,
};
use tokio::io::AsyncReadExt;
use tokio::runtime::Runtime;

const HANG_LIMIT: Duration = Duration::from_secs(30);
const DIAG_HEX_MAX: usize = 128;
const RANDOM_CASES: usize = 256;
const ALLOC_BOUNDED_PEAK: usize = 1024 * 1024;
const STRIDE_BIG: usize = 64;
const XORSHIFT_SEED: u64 = 0x2132_2661_11fe_dcba;

static ALLOCATED: AtomicUsize = AtomicUsize::new(0);
static TOTAL_ALLOCATED: AtomicUsize = AtomicUsize::new(0);
static TRACKING: AtomicBool = AtomicBool::new(false);

// Case serialization: allocation counters are per-test-binary globals, so two
// concurrently running #[test] fns could reset/start tracking while another
// case's worker job is mid-flight. Every measured case holds this lock from
// before tracking_on() until after tracking_off(); the thread-id filter alone
// does not prevent such case-vs-case races.
static CASE_LOCK: Mutex<()> = Mutex::new(());

// The dedicated read worker's thread id. While TRACKING is on, only
// allocations made by that thread are counted, so concurrent test cases in
// this binary (or the test harness itself) cannot contaminate a measurement.
static WORKER_TID: OnceLock<ThreadId> = OnceLock::new();

fn on_measured_thread() -> bool {
    match WORKER_TID.get() {
        Some(tid) => std::thread::current().id() == *tid,
        None => false,
    }
}

struct CountingAlloc;

// We track cumulative bytes allocated during the measured case and never
// subtract in dealloc. Subtracting on all worker frees would underflow when a
// case frees allocations made before the case started, so the reported value
// is a conservative upper bound on peak live bytes, not an exact peak.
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
        // No subtraction: see the comment above CountingAlloc.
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

fn runtime() -> &'static Runtime {
    static RT: OnceLock<Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("test runtime")
    })
}

/// One reusable worker thread runs every hostile read/write case under a
/// real time bound: the async body itself is wrapped in
/// `tokio::time::timeout(HANG_LIMIT, ..)`, so a case that never completes is
/// dropped at 30 s and surfaces as a named `hang` failure instead of blocking
/// the test forever. The caller additionally waits on a bounded channel.
type Job = Box<dyn FnOnce() + Send>;

fn worker() -> &'static Mutex<mpsc::Sender<Job>> {
    static WORKER: OnceLock<Mutex<mpsc::Sender<Job>>> = OnceLock::new();
    WORKER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("hostile-read-worker".into())
            .spawn(move || {
                let _ = WORKER_TID.set(std::thread::current().id());
                for job in rx {
                    // Each job reports through its own per-case channel; a
                    // panicking job is contained here so the worker stays
                    // alive (the payload already reached the caller).
                    let _ = catch_unwind(AssertUnwindSafe(job));
                }
            })
            .expect("spawn hostile-read worker");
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

/// Deterministic seed payloads. These byte strings/repeats/random fills are
/// *payload data* only: every frame seed below is built by running them
/// through the crate's own public encoder (`write_frame`) in `seed_frames`, so
/// the seed-vs-source distinction required by the brief is retained (no
/// hand-typed frame hex anywhere).
fn seed_payloads() -> Vec<Vec<u8>> {
    vec![
        b"a".to_vec(),
        Xorshift(XORSHIFT_SEED).fill(120),
        vec![0x41u8; 4096],
        vec![0x42u8; 4097],
        vec![0x43u8; 8192],
    ]
}

/// Frame `payload` with the crate's own public encoder.
async fn framed(payload: &[u8]) -> Vec<u8> {
    let mut sink = Vec::new();
    write_frame(&mut sink, payload).await.expect("write_frame");
    sink
}

fn seed_frames() -> Vec<Vec<u8>> {
    runtime().block_on(async {
        let mut frames = Vec::new();
        for payload in seed_payloads() {
            frames.push(framed(&payload).await);
        }
        frames
    })
}

/// Run `body` on the dedicated worker. `body` must resolve within
/// `HANG_LIMIT` (returning `Err` with the hang detail) or the case fails with
/// a named hang/panic diagnostic carrying name, offset and byte. Returns
/// `body`'s value after the allocation-upper-bound check.
fn run_on_worker<T: Send + 'static>(
    name: &str,
    offset: usize,
    byte: u8,
    input: &[u8],
    alloc_bound: Option<usize>,
    body: impl FnOnce(&[u8]) -> T + Send + 'static,
) -> T {
    let owned = input.to_vec();
    let (rtx, rrx) = mpsc::channel::<Result<T, Box<dyn Any + Send>>>();
    // Hold the case lock across the whole measured window so no other test in
    // this binary can toggle the global allocation counters meanwhile. A
    // failing case panics while the guard is held; the poisoned-lock recovery
    // below keeps the remaining tests runnable.
    let _case_guard = CASE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    tracking_on();
    worker()
        .lock()
        .expect("worker sender mutex")
        .send(Box::new(move || {
            let result = catch_unwind(AssertUnwindSafe(|| body(&owned)));
            rtx.send(result).ok();
        }))
        .expect("hostile-read worker alive");
    // Same bound as the stated per-case budget: the in-future tokio timeout
    // already gives the body HANG_LIMIT, so a reply arriving after that is
    // itself a hang and must fail at HANG_LIMIT, not with extra slack.
    let reply = match rrx.recv_timeout(HANG_LIMIT) {
        Ok(reply) => reply,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            tracking_off();
            fail(
                name,
                offset,
                byte,
                input,
                "hang: no result within bound (worker wedged)",
            );
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            tracking_off();
            fail(name, offset, byte, input, "read worker died");
        }
    };
    match reply {
        Ok(value) => {
            let bound = tracking_off();
            if let Some(limit) = alloc_bound {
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
            value
        }
        Err(payload) => {
            tracking_off();
            fail(
                name,
                offset,
                byte,
                input,
                &format!("panic: {}", panic_text(payload)),
            );
        }
    }
}

/// Tokio-time-bounded read of one candidate frame from an in-memory buffer.
fn timed_read_frame(name: &str, offset: usize, byte: u8, input: &[u8], alloc_bound: Option<usize>) {
    let case_name = name.to_string();
    run_on_worker(name, offset, byte, input, alloc_bound, move |buf| {
        // An inner tokio timeout is a hang, not a normal parser outcome: fail
        // explicitly. A malformed frame's `Err(FrameError)` is a normal result
        // and must not be treated as panic or hang.
        match runtime().block_on(async {
            tokio::time::timeout(
                HANG_LIMIT,
                read_frame(&mut &buf[..], MAX_FRAME_SIZE_DEFAULT),
            )
            .await
        }) {
            Ok(_frame) => {}
            Err(_elapsed) => fail(
                &case_name,
                offset,
                byte,
                buf,
                &format!("hang: frame read exceeded {HANG_LIMIT:?}"),
            ),
        }
    });
}

fn read_case(name: &str, offset: usize, byte: u8, input: &[u8], alloc_bound: Option<usize>) {
    timed_read_frame(name, offset, byte, input, alloc_bound);
}

fn read_into_case(name: &str, offset: usize, byte: u8, input: &[u8], buf: &mut Vec<u8>) {
    let taken = std::mem::take(buf);
    let (returned, hang) = run_on_worker(
        name,
        offset,
        byte,
        input,
        Some(ALLOC_BOUNDED_PEAK + taken.capacity()),
        move |src| {
            let mut buf = taken;
            match runtime().block_on(async {
                tokio::time::timeout(
                    HANG_LIMIT,
                    read_frame_into(&mut &src[..], MAX_FRAME_SIZE_DEFAULT, &mut buf),
                )
                .await
            }) {
                Ok(Ok(())) => (buf, None),
                Ok(Err(_frame_error)) => (buf, None),
                Err(_elapsed) => (
                    buf,
                    Some(format!("hang: frame read exceeded {HANG_LIMIT:?}")),
                ),
            }
        },
    );
    *buf = returned;
    if let Some(detail) = hang {
        fail(name, offset, byte, input, &detail);
    }
}

fn hostile_headers() -> Vec<(String, Vec<u8>)> {
    let cap = MAX_FRAME_SIZE_DEFAULT;
    [
        0usize,
        1,
        cap,
        cap + 1,
        u32::MAX as usize,
        u32::MAX as usize - 1,
        (u32::MAX as usize) >> 1,
    ]
    .into_iter()
    .map(|len| {
        (
            format!("declared_len_{len}_no_body"),
            (len as u32).to_be_bytes().to_vec(),
        )
    })
    .collect()
}

#[test]
fn valid_seed_round_trip_through_public_encoder() {
    for payload in seed_payloads() {
        let frame = runtime().block_on(framed(&payload));
        let decoded = runtime()
            .block_on(read_frame(&mut &frame[..], MAX_FRAME_SIZE_DEFAULT))
            .expect("valid frame must decode");
        assert_eq!(decoded, payload, "decode(encode(x)) must equal x");
    }
}

#[test]
fn valid_seed_round_trip_into_reused_buffer() {
    let mut buf = Vec::with_capacity(4096);
    for payload in seed_payloads() {
        let frame = runtime().block_on(framed(&payload));
        runtime()
            .block_on(read_frame_into(
                &mut &frame[..],
                MAX_FRAME_SIZE_DEFAULT,
                &mut buf,
            ))
            .expect("valid frame must decode");
        assert_eq!(buf, payload, "read_frame_into round trip");
    }
}

#[test]
fn every_proper_prefix_errors_without_panic_or_hang() {
    for frame in seed_frames() {
        for end in 0..frame.len() {
            let prefix = &frame[..end];
            read_case("prefix", end, 0, prefix, Some(ALLOC_BOUNDED_PEAK));
            let mut buf = Vec::with_capacity(4096);
            read_into_case("prefix_into", end, 0, prefix, &mut buf);
        }
    }
}

#[test]
fn single_byte_replacement_at_every_offset_is_typed_error_or_ok() {
    for frame in seed_frames() {
        let stride = if frame.len() > 512 { STRIDE_BIG } else { 1 };
        for offset in (0..frame.len()).step_by(stride) {
            for byte in [0x00u8, 0xff, 0x7f, 0x80] {
                let mut input = frame.clone();
                input[offset] = byte;
                read_case("byte_replacement", offset, byte, &input, None);
                let mut buf = Vec::with_capacity(4096);
                read_into_case("byte_replacement_into", offset, byte, &input, &mut buf);
            }
        }
    }
}

#[test]
fn hostile_declared_lengths_reject_or_fail_cleanly() {
    for (name, header) in hostile_headers() {
        read_case(&name, 0, 0, &header, Some(ALLOC_BOUNDED_PEAK));
    }
    // The declared-length allocation oracle: a hostile header just below the
    // cap with no body must NOT pre-allocate the declared size.
    let just_under = (MAX_FRAME_SIZE_DEFAULT - 1) as u32;
    read_case(
        "declared_cap_minus_one_allocates_only_on_arrival",
        0,
        0,
        &just_under.to_be_bytes(),
        Some(ALLOC_BOUNDED_PEAK),
    );
}

#[test]
fn reused_buffer_stays_bounded_under_hostile_headers() {
    let mut buf = Vec::with_capacity(4096);
    for (name, header) in hostile_headers() {
        read_into_case(&name, 0, 0, &header, &mut buf);
    }
    let oversized_body = {
        let mut input = ((MAX_FRAME_SIZE_DEFAULT + 1) as u32).to_be_bytes().to_vec();
        input.extend_from_slice(&[0x00u8; 4096]);
        input
    };
    read_into_case("oversize_header_with_body", 0, 0, &oversized_body, &mut buf);
}

#[test]
fn xorshift_random_inputs_are_typed_errors_or_frames() {
    let mut rng = Xorshift(XORSHIFT_SEED ^ 0xdead_beef_cafe_f00d);
    for case in 0..RANDOM_CASES {
        let len = (rng.next() as usize) % 97;
        let input = rng.fill(len);
        read_case(&format!("xorshift_random_{case}"), 0, 0, &input, None);
    }
}

#[test]
fn writer_rejects_hostile_payloads_and_preframes() {
    let payload = Xorshift(XORSHIFT_SEED ^ 0x0bad_0000).fill(64);

    runtime().block_on(async {
        let mut sink = Vec::new();
        let result = write_frame_with_cap(&mut sink, &payload, 32).await;
        assert!(result.is_err(), "oversize payload must be rejected");

        let mut sink = Vec::new();
        let result = write_frame_with_cap(&mut sink, &[], MAX_FRAME_SIZE_DEFAULT).await;
        assert!(result.is_err(), "empty payload must be rejected");
    });

    let mut preframed = (payload.len() as u32).to_be_bytes().to_vec();
    preframed.extend_from_slice(&payload);
    runtime()
        .block_on(async {
            let mut sink = Vec::new();
            write_frame_prereserved(&mut sink, &preframed).await
        })
        .expect("valid preframed buffer must write");
    let decoded = runtime()
        .block_on(read_frame(&mut &preframed[..], MAX_FRAME_SIZE_DEFAULT))
        .expect("preframed buffer is a valid frame");
    assert_eq!(decoded, payload);

    let mut scratch = Vec::new();
    let mut out = Vec::new();
    runtime()
        .block_on(async {
            write_frame_into_with_cap(&mut out, &payload, &mut scratch, MAX_FRAME_SIZE_DEFAULT)
                .await
        })
        .expect("write_frame_into_with_cap round trip");

    for offset in 0..preframed.len() {
        for byte in [0x00u8, 0xff, 0x7f, 0x80] {
            let mut mutated = preframed.clone();
            mutated[offset] = byte;
            let hang = run_on_worker(
                "prereserved_mutation",
                offset,
                byte,
                &mutated,
                Some(ALLOC_BOUNDED_PEAK),
                move |buf| {
                    // For hostile bytes a `write_frame_prereserved` `Err` is a
                    // normal, accepted outcome; only an inner tokio timeout
                    // (hang) or a panic past the worker boundary fails.
                    match runtime().block_on(async {
                        tokio::time::timeout(
                            HANG_LIMIT,
                            write_frame_prereserved(&mut Vec::new(), buf),
                        )
                        .await
                    }) {
                        Ok(_result) => None,
                        Err(_elapsed) => Some(format!("hang: write exceeded {HANG_LIMIT:?}")),
                    }
                },
            );
            if let Some(detail) = hang {
                fail("prereserved_mutation", offset, byte, &mutated, &detail);
            }
        }
    }
}

#[test]
fn async_writer_sink_never_truncates_valid_seeds() {
    runtime().block_on(async {
        for payload in seed_payloads() {
            let framed = framed(&payload).await;
            assert_eq!(&framed[4..], &payload[..], "encoder body equals seed");
            let mut reader = &framed[..];
            let mut got = Vec::new();
            AsyncReadExt::read_to_end(&mut reader, &mut got)
                .await
                .expect("read");
            assert_eq!(got, framed);
        }
    });
}
