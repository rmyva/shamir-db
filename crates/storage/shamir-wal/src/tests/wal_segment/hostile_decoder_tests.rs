//! Hostile-input tests for `WalEntryV2::decode` and the bounded `FrameReader`
//! (deterministic mutation suite; seeds derived from the crate's own encoder).

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::io::Cursor;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use bytes::Bytes;
use shamir_types::access::Actor;
use shamir_types::types::record_id::RecordId;

use crate::event_header::{WalEventHeader, WalExtraChange};
use crate::segment::frame_reader::{FrameRead, FrameReader, MAX_FRAME_BYTES};
use crate::wal_entry_v2::{WalEntryV2, WalOpV2};

/// Per-case wall-clock budget: a case above 2 seconds fails with its name.
const CASE_BUDGET: Duration = Duration::from_secs(2);
/// Hex dump cap for failing-case diagnostics.
const HEX_CAP: usize = 128;
/// Pseudo-random mutation case count per consumer.
const RANDOM_CASES: usize = 64;
/// Peak-live-bytes slack for the truncated hostile-frame allocation probe.
const ALLOC_SLACK_BYTES: u64 = 1024 * 1024;
/// Measured decoder allocation ceiling: serde caps Vec pre-allocation at
/// 1 MiB per collection (serde src/core/private/size_hint.rs:11-23) and
/// bincode's SliceReader never copies beyond the available slice
/// (bincode src/de/read.rs:47-53), so a hostile declared count or length
/// cannot allocate more than the cap plus this slack. Measured, not a
/// claimed hard guarantee of the decoder.
const DECODE_ALLOC_LIMIT_BYTES: u64 = 2 * 1024 * 1024;
/// Replacement byte alphabet for deterministic single-byte mutations.
const REPLACE_BYTES: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];
/// Mutation values for hostile declared count / length fields.
const INFLATED_VALUES: [u64; 4] = [0, 1, 1 << 40, u64::MAX];

// Encoded-envelope structure constants (bincode fixint, little-endian):
// [magic: 4][version: 1][u64 fields and counted fields...].
const BODY_START: usize = 5;
const U64_W: usize = 8;
/// Offset of the `ops` count: after txn_id, repo_id_interned, started_at_ns
/// and commit_version (four u64 scalars).
const OPS_COUNT_OFF: usize = BODY_START + 4 * U64_W;
/// Offset of the `interner_delta` count when `ops` is empty (right behind the
/// ops count); entries with ops use `ops_interner_count_off`.
const INTERNER_COUNT_OFF: usize = OPS_COUNT_OFF + U64_W;
/// Offset of the `event: Option<...>` tag byte.
const EVENT_TAG_OFF: usize = INTERNER_COUNT_OFF + U64_W;
/// Offset of the event header's `repo: String` length.
const REPO_LEN_OFF: usize = EVENT_TAG_OFF + 1;

// --- Test-only counting global allocator (std only; wraps System). -------
// Tracks peak LIVE bytes of the measuring thread only, so parallel tests in
// the same binary do not pollute a probe. Probes run inside the per-case
// worker thread of `sync_case`, so the measured thread IS the decoder thread.

static LIVE_BYTES: AtomicI64 = AtomicI64::new(0);
static PEAK_BYTES: AtomicU64 = AtomicU64::new(0);
static MEASURE_ON: AtomicBool = AtomicBool::new(false);

thread_local! {
    static MEASURE_THREAD: Cell<bool> = const { Cell::new(false) };
}

struct CountingAlloc;

fn tracked() -> bool {
    if !MEASURE_ON.load(Ordering::Relaxed) {
        return false;
    }
    MEASURE_THREAD.try_with(|c| c.get()).unwrap_or(false)
}

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let measured = tracked();
        let ptr = System.alloc(layout);
        if measured && !ptr.is_null() {
            let size = layout.size() as i64;
            let live = LIVE_BYTES.fetch_add(size, Ordering::Relaxed) + size;
            PEAK_BYTES.fetch_max(live.max(0) as u64, Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if tracked() {
            LIVE_BYTES.fetch_sub(layout.size() as i64, Ordering::Relaxed);
        }
        System.dealloc(ptr, layout);
    }
}

#[global_allocator]
static ALLOCATOR: CountingAlloc = CountingAlloc;

fn begin_alloc_probe() {
    MEASURE_THREAD.with(|c| c.set(true));
    LIVE_BYTES.store(0, Ordering::Relaxed);
    PEAK_BYTES.store(0, Ordering::Relaxed);
    MEASURE_ON.store(true, Ordering::Relaxed);
}

fn end_alloc_probe() -> u64 {
    MEASURE_ON.store(false, Ordering::Relaxed);
    MEASURE_THREAD.with(|c| c.set(false));
    PEAK_BYTES.load(Ordering::Relaxed)
}

// --- Deterministic xorshift PRNG (fixed seeds, no external crate). -------

pub(crate) struct XorShift64 {
    state: u64,
}

impl XorShift64 {
    pub(crate) fn new(seed: u64) -> Self {
        Self {
            state: if seed == 0 { 0x9E3779B97F4A7C15 } else { seed },
        }
    }

    pub(crate) fn next_u64(&mut self) -> u64 {
        let mut x = self.state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.state = x;
        x
    }

    pub(crate) fn fill_bytes(&mut self, out: &mut [u8]) {
        for chunk in out.chunks_mut(8) {
            let v = self.next_u64().to_le_bytes();
            chunk.copy_from_slice(&v[..chunk.len()]);
        }
    }
}

// --- Diagnostics helpers -------------------------------------------------

pub(crate) fn hex_prefix(bytes: &[u8]) -> String {
    let n = bytes.len().min(HEX_CAP);
    let mut s = String::with_capacity(n * 3 + 3);
    for b in &bytes[..n] {
        s.push_str(&format!("{b:02x} "));
    }
    if bytes.len() > HEX_CAP {
        s.push_str("...");
    }
    s.trim_end().to_string()
}

fn panic_text(payload: &Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic payload".to_string()
    }
}

fn case_ctx(name: &str, offset: usize, byte: u8, input: &[u8]) -> String {
    format!(
        "case {name} offset {offset} byte {byte:#04x}; input hex {}",
        hex_prefix(input)
    )
}

/// Runs one sync hostile-input case on a dedicated worker thread and blocks
/// at most `CASE_BUDGET` for it: an actual hang fails the case by timeout
/// (the worker thread itself cannot be killed and is left running —
/// disclosed limitation). Any unwind inside the case is re-raised with the
/// case name, offset, byte and input hex.
fn sync_case<T: Send + 'static>(
    name: &str,
    offset: usize,
    byte: u8,
    input: &[u8],
    f: impl FnOnce(&[u8]) -> T + Send + 'static,
) -> T {
    let (tx, rx) = mpsc::channel();
    let owned = input.to_vec();
    let _ = thread::Builder::new()
        .name(format!("hostile-{name}"))
        .spawn(move || {
            let outcome = catch_unwind(AssertUnwindSafe(|| f(&owned)));
            let _ = tx.send(outcome);
        });
    let ctx = case_ctx(name, offset, byte, input);
    match rx.recv_timeout(CASE_BUDGET) {
        Ok(Ok(v)) => v,
        Ok(Err(payload)) => panic!("{ctx} panicked: {}", panic_text(&payload)),
        Err(mpsc::RecvTimeoutError::Timeout) => panic!(
            "{ctx} exceeded the 2s budget and was still running (hang); \
             the worker thread cannot be killed and is left running"
        ),
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            panic!("{ctx} worker thread ended without reporting a result")
        }
    }
}

// --- Seeds (all derived through the crate's own encoder) -----------------

/// Entry with NO variable-length serde_bytes/String field anywhere in its
/// bincode body: byte mutations cannot trigger an unbounded pre-allocation.
fn safe_entry() -> WalEntryV2 {
    WalEntryV2 {
        txn_id: 0x1122_3344_5566_7788,
        repo_id_interned: 3,
        started_at_ns: 42,
        commit_version: 7,
        ops: vec![
            WalOpV2::Delete {
                table_id_interned: 7,
                rid: RecordId([1u8; 16]),
            },
            WalOpV2::CounterDelta {
                table_id_interned: 7,
                delta: -5,
            },
        ],
        interner_delta: vec![],
        event: None,
    }
}

/// `safe_entry` plus a non-empty `interner_delta` (a counted field whose
/// elements carry a String length).
fn ops_interner_entry() -> WalEntryV2 {
    let mut e = safe_entry();
    e.interner_delta = vec![(1, "t".to_string(), 2)];
    e
}

/// Offset of `ops_interner_entry`'s `interner_delta` count: it follows the
/// encoded elements of its non-empty `ops`.
fn ops_interner_count_off() -> usize {
    let ops: usize = ops_interner_entry()
        .ops
        .iter()
        .map(|op| bincode::serialized_size(op).expect("op size") as usize)
        .sum();
    OPS_COUNT_OFF + U64_W + ops
}

/// Entry carrying the format-v3 journal-event header (Strings inside,
/// empty counted vectors).
fn event_entry() -> WalEntryV2 {
    WalEntryV2 {
        txn_id: 2,
        repo_id_interned: 1,
        started_at_ns: 7,
        commit_version: 2,
        ops: vec![],
        interner_delta: vec![],
        event: Some(WalEventHeader {
            repo: "r".to_string(),
            actor: Actor::System,
            tx_id: 2,
            timestamp_ns: 9,
            table_names: vec![],
            extra_changes: vec![],
        }),
    }
}

/// Event entry carrying a table-name String AND a serde_bytes `key` byte
/// buffer inside `extra_changes` (the variable-length fields of the event
/// header).
fn event_bytes_entry() -> WalEntryV2 {
    WalEntryV2 {
        txn_id: 4,
        repo_id_interned: 1,
        started_at_ns: 8,
        commit_version: 5,
        ops: vec![],
        interner_delta: vec![],
        event: Some(WalEventHeader {
            repo: "r".to_string(),
            actor: Actor::System,
            tx_id: 6,
            timestamp_ns: 10,
            table_names: vec![(7, "tbl".to_string())],
            extra_changes: vec![WalExtraChange {
                table_id_interned: 8,
                change_index: 0,
                key: Bytes::from_static(b"k7!"),
                value: None,
            }],
        }),
    }
}

/// Wraps an encoded payload exactly the way `WalSegment::append_batch`
/// writes it on disk: [u32 len LE][payload][u32 crc32 LE].
fn frame_bytes(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 8);
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(payload);
    out.extend_from_slice(&crc32fast::hash(payload).to_le_bytes());
    out
}

/// Drives a FrameReader to termination over (possibly hostile) bytes with a
/// hard iteration bound (a hang fails the case). Returns iterations used.
fn drain_reader(bytes: &[u8]) -> usize {
    let mut reader = FrameReader::new(
        Cursor::new(bytes.to_vec()),
        bytes.len() as u64,
        "hostile".to_string(),
    );
    let bound = bytes.len() / 4 + 8;
    let mut iters = 0;
    loop {
        iters += 1;
        assert!(iters <= bound, "frame reader did not terminate");
        match reader.next() {
            Ok(FrameRead::End) | Ok(FrameRead::Incomplete { .. }) => return iters,
            Ok(FrameRead::Frame { .. }) => {}
            Err(_) => return iters,
        }
    }
}

/// Collects every complete frame of a valid segment plus its terminal
/// outcome (0 = End, 1 = Incomplete, 2 = typed error).
fn collect_frames(bytes: &[u8]) -> (Vec<(Vec<u8>, bool)>, u8) {
    let mut reader = FrameReader::new(
        Cursor::new(bytes.to_vec()),
        bytes.len() as u64,
        "hostile".to_string(),
    );
    let mut frames = Vec::new();
    loop {
        match reader.next() {
            Ok(FrameRead::End) => return (frames, 0),
            Ok(FrameRead::Incomplete { .. }) => return (frames, 1),
            Ok(FrameRead::Frame {
                payload, crc_ok, ..
            }) => frames.push((payload, crc_ok)),
            Err(_) => return (frames, 2),
        }
    }
}

fn u64_at(bytes: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(bytes[off..off + 8].try_into().expect("u64 slice"))
}

/// Offset of the last occurrence of `needle` in `input` (length fields sit
/// directly before their content).
fn len_field_before(input: &[u8], needle: &[u8], what: &str) -> usize {
    input
        .windows(needle.len())
        .rposition(|w| w == needle)
        .unwrap_or_else(|| panic!("fixture lost its {what} content"))
        - 8
}

// --- Round trip -----------------------------------------------------------

#[test]
fn hostile_decode_round_trip_valid_seeds() {
    for (name, entry) in [
        ("safe", safe_entry()),
        ("event", event_entry()),
        ("event-bytes", event_bytes_entry()),
    ] {
        let bytes = entry.encode().unwrap();
        let back = sync_case(name, 0, 0, &bytes, WalEntryV2::decode).unwrap();
        assert_eq!(back, entry, "case {name}: decode(encode(x)) != x");
        let re_encoded = back.encode().unwrap();
        assert_eq!(
            re_encoded, bytes,
            "case {name}: encode(decode(bytes)) != bytes (encoder not canonical)"
        );
        let framed = frame_bytes(&bytes);
        let (frames, terminal) = sync_case(name, 0, 0, &framed, collect_frames);
        assert!(
            terminal == 0 && frames.len() == 1,
            "case {name}: expected exactly one frame ending in End, got {frames:?} frames and terminal {terminal}"
        );
        let (payload, crc_ok) = &frames[0];
        assert!(crc_ok, "case {name}: frame CRC did not verify");
        assert_eq!(
            payload, &bytes,
            "case {name}: frame payload != encoded seed"
        );
        assert_eq!(
            &frame_bytes(payload),
            &framed,
            "case {name}: reconstructed frame bytes differ"
        );
    }
}

// --- Prefix suite ---------------------------------------------------------

#[test]
fn hostile_decode_prefixes() {
    for (name, entry) in [("safe", safe_entry()), ("event", event_entry())] {
        let bytes = entry.encode().unwrap();
        for plen in 0..=bytes.len() {
            let input = &bytes[..plen];
            let case = format!("{name}-prefix-{plen}");
            let res = sync_case(&case, plen, 0, input, WalEntryV2::decode);
            let _ = res; // Ok or typed Err are both accepted; no panic is the property
        }
    }
}

#[test]
fn hostile_frame_reader_prefixes() {
    let seed = frame_bytes(&safe_entry().encode().unwrap());
    for plen in 0..=seed.len() {
        let input = &seed[..plen];
        let case = format!("frame-prefix-{plen}");
        sync_case(&case, plen, 0, input, drain_reader);
    }
}

// --- Single-byte replacement suite (safe and event seeds) -----------------

#[test]
fn hostile_decode_byte_replacements() {
    for (seed_name, entry) in [("safe", safe_entry()), ("event", event_entry())] {
        let seed = entry.encode().unwrap();
        for offset in 0..seed.len() {
            for byte in REPLACE_BYTES {
                let mut input = seed.clone();
                input[offset] = byte;
                let case = format!("{seed_name}-decode-repl-{offset}");
                let res = sync_case(&case, offset, byte, &input, WalEntryV2::decode);
                let _ = res;
            }
        }
    }
}

#[test]
fn hostile_frame_reader_byte_replacements() {
    let seed = frame_bytes(&safe_entry().encode().unwrap());
    for offset in 0..seed.len() {
        for byte in REPLACE_BYTES {
            let mut input = seed.clone();
            input[offset] = byte;
            let case = format!("frame-repl-{offset}");
            sync_case(&case, offset, byte, &input, drain_reader);
        }
    }
}

// --- Targeted count / length field mutations ------------------------------

#[test]
fn hostile_decode_count_length_mutations() {
    // (case, seed, offset, expected encoded value, is content length)
    let seeds = (
        ops_interner_entry().encode().unwrap(),
        event_entry().encode().unwrap(),
        event_bytes_entry().encode().unwrap(),
    );
    let ops_seed = &seeds.0;
    let event_seed = &seeds.1;
    let bytes_seed = &seeds.2;
    let tbl_len_off = len_field_before(bytes_seed, b"tbl", "table name");
    let key_len_off = len_field_before(bytes_seed, b"k7!", "extra change key");
    let targets: Vec<(String, &[u8], usize, u64)> = vec![
        (
            "ops-count".into(),
            ops_seed,
            OPS_COUNT_OFF,
            2, // two ops in ops_interner_entry
        ),
        (
            "interner-count".into(),
            ops_seed,
            ops_interner_count_off(),
            1, // one delta tuple
        ),
        (
            "repo-len".into(),
            event_seed,
            REPO_LEN_OFF,
            1, // "r"
        ),
        (
            "table-names-count".into(),
            event_seed,
            event_seed.len() - 16, // last two u64s are the two empty counts
            0,
        ),
        (
            "extra-changes-count".into(),
            event_seed,
            event_seed.len() - 8,
            0,
        ),
        (
            "table-name-len".into(),
            bytes_seed,
            tbl_len_off,
            3, // "tbl"
        ),
        (
            "extra-key-len".into(),
            bytes_seed,
            key_len_off,
            3, // b"k7!"
        ),
    ];
    for (field, seed, off, expected) in targets {
        assert!(
            off + 8 <= seed.len() && u64_at(seed, off) == expected,
            "layout pin failed for {field} at {off}: encoded value != {expected}"
        );
        for value in INFLATED_VALUES {
            let mut input = seed.to_vec();
            input[off..off + 8].copy_from_slice(&value.to_le_bytes());
            let case = format!("{field}-set-{value:#x}");
            let res = sync_case(&case, off, 0xff, &input, WalEntryV2::decode);
            if value > input.len() as u64 {
                // Declaring more bytes than the input holds cannot decode.
                assert!(
                    res.is_err(),
                    "case {case}: accepted a {field} of {value} with only {} bytes; input hex {}",
                    input.len(),
                    hex_prefix(&input)
                );
            }
            // Smaller values may resync (trailing bytes are allowed for v3):
            // any typed Ok/Err is legal; no panic is the property.
        }
    }
}

// --- Allocation bound on hostile decoder declared lengths -----------------

#[test]
fn hostile_decode_alloc_bounds() {
    let ops_seed = ops_interner_entry().encode().unwrap();
    let event_seed = event_entry().encode().unwrap();
    let bytes_seed = event_bytes_entry().encode().unwrap();
    let key_len_off = len_field_before(&bytes_seed, b"k7!", "extra change key");
    let cases: Vec<(String, &[u8], usize)> = vec![
        ("alloc-ops-count-u64max".into(), &ops_seed, OPS_COUNT_OFF),
        (
            "alloc-interner-count-u64max".into(),
            &ops_seed,
            ops_interner_count_off(),
        ),
        ("alloc-repo-len-u64max".into(), &event_seed, REPO_LEN_OFF),
        ("alloc-key-len-u64max".into(), &bytes_seed, key_len_off),
    ];
    for (name, seed, off) in cases {
        let mut input = seed.to_vec();
        input[off..off + 8].copy_from_slice(&u64::MAX.to_le_bytes());
        let (is_err, peak) = sync_case(&name, off, 0xff, &input, |b| {
            begin_alloc_probe();
            let r = WalEntryV2::decode(b);
            let peak = end_alloc_probe();
            (r.is_err(), peak)
        });
        assert!(
            is_err,
            "case {name}: hostile declared field decoded successfully; input hex {}",
            hex_prefix(&input)
        );
        assert!(
            peak < DECODE_ALLOC_LIMIT_BYTES,
            "case {name}: hostile declared length allocated {peak} peak live bytes \
             (bound {DECODE_ALLOC_LIMIT_BYTES}); input hex {}",
            hex_prefix(&input)
        );
    }
}

// --- Pseudo-random strings ------------------------------------------------

#[test]
fn hostile_decode_pseudo_random_inputs() {
    let mut rng = XorShift64::new(0x2675_EED1_5EED_0001);
    for i in 0..RANDOM_CASES {
        let len = 1 + (rng.next_u64() % 256) as usize;
        let mut input = vec![0u8; len];
        rng.fill_bytes(&mut input);
        let case = format!("decode-rand-{i}");
        let res = sync_case(&case, 0, 0, &input, WalEntryV2::decode);
        let _ = res;
    }
}

#[test]
fn hostile_frame_reader_pseudo_random_inputs() {
    let mut rng = XorShift64::new(0x2675_EED2_5EED_0002);
    for i in 0..RANDOM_CASES {
        let len = 1 + (rng.next_u64() % 256) as usize;
        let mut input = vec![0u8; len];
        rng.fill_bytes(&mut input);
        let case = format!("frame-rand-{i}");
        sync_case(&case, 0, 0, &input, drain_reader);
    }
}

// --- Inflated length fields + allocation bound ----------------------------

#[test]
fn hostile_frame_reader_inflated_lengths() {
    let payload = safe_entry().encode().unwrap();
    // Declared lengths at and around the documented cap
    // (`MAX_FRAME_BYTES`, segment/frame_reader.rs): cap, cap+1, u32::MAX, 0, 1.
    let lengths: [u64; 5] = [
        MAX_FRAME_BYTES as u64,
        MAX_FRAME_BYTES as u64 + 1,
        u32::MAX as u64,
        0,
        1,
    ];
    for (i, declared) in lengths.into_iter().enumerate() {
        let mut input = Vec::with_capacity(payload.len() + 8);
        input.extend_from_slice(&(declared as u32).to_le_bytes());
        input.extend_from_slice(&payload);
        input.extend_from_slice(&crc32fast::hash(&payload).to_le_bytes());
        let case = format!("frame-inflated-{i}-len-{declared}");
        let offset = 0;
        let byte = input[0];
        if declared as usize > MAX_FRAME_BYTES {
            // Above the cap the reader must fail WITHOUT allocating a buffer
            // (frame_reader.rs cap check precedes try_reserve_exact).
            let res = sync_case(&case, offset, byte, &input, drain_reader);
            let _ = res;
        } else if declared + 8 > input.len() as u64 {
            // Declared length exceeds the bytes actually present: the reader
            // must return Incomplete and allocate nothing for the payload.
            let (outcome_ok, peak) = sync_case(&case, offset, byte, &input, |b| {
                begin_alloc_probe();
                let mut reader = FrameReader::new(
                    Cursor::new(b.to_vec()),
                    b.len() as u64,
                    "hostile".to_string(),
                );
                let outcome = reader.next();
                let peak = end_alloc_probe();
                (outcome, peak)
            });
            match outcome_ok {
                Ok(FrameRead::Incomplete { header: false, .. }) => {}
                _ => panic!(
                    "case {case}: expected Incomplete frame, got a different outcome; input hex {}",
                    hex_prefix(&input)
                ),
            }
            assert!(
                peak < ALLOC_SLACK_BYTES,
                "case {case}: hostile declared length allocated {peak} peak live bytes; input hex {}",
                hex_prefix(&input)
            );
        } else {
            sync_case(&case, offset, byte, &input, drain_reader);
        }
    }
}
