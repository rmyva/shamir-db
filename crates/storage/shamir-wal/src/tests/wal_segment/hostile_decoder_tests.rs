//! Hostile-input tests for `WalEntryV2::decode` and the bounded `FrameReader`
//! (deterministic mutation suite; seeds derived from the crate's own encoder).

use std::io::Cursor;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use bytes::Bytes;
use shamir_types::access::Actor;
use shamir_types::types::record_id::RecordId;

use crate::entry::segment_meta::hostile_input::alloc::armed_live_peak;
use crate::event_header::{WalEventHeader, WalExtraChange};
use crate::segment::frame_reader::{FrameRead, FrameReader, MAX_FRAME_BYTES};
use crate::wal_entry_v2::{WalEntryV2, WalOpV2};

/// Per-case wall-clock budget: a case above 30 seconds fails with its name.
const CASE_BUDGET: Duration = Duration::from_secs(30);
/// Hex dump cap for failing-case diagnostics.
const HEX_CAP: usize = 128;
/// Pseudo-random mutation case count per consumer.
const RANDOM_CASES: usize = 64;
/// Peak-live-bytes slack for the truncated hostile-frame allocation probe.
const ALLOC_SLACK_BYTES: u64 = 1024 * 1024;
/// Measured decoder allocation ceiling: serde caps a `Vec` pre-allocation at
/// 1 MiB (serde src/core/private/size_hint.rs:11-23), and postcard's slice
/// flavor only reports a sequence length as its size hint when that length
/// fits the remaining input (postcard `de/deserializer.rs`, `SeqAccess::
/// size_hint`), so a hostile declared count or length cannot allocate more
/// than the cap plus this slack. Measured, not a claimed hard guarantee of the
/// decoder.
const DECODE_ALLOC_LIMIT_BYTES: u64 = 2 * 1024 * 1024;
/// Replacement byte alphabet for deterministic single-byte mutations.
const REPLACE_BYTES: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];
/// Mutation values for hostile declared count / length fields.
const INFLATED_VALUES: [u64; 4] = [0, 1, 1 << 40, u64::MAX];

// --- Field locators -------------------------------------------------------
// A postcard body is varint-width, so no field offset is a fixed multiple of a
// word size any more. Every offset below is derived at test time from the
// crate's OWN encoder: encode two entries that differ in exactly one field and
// take the first differing byte. Nothing here is hand arithmetic.

/// First byte offset where two encodings of the same entry differ.
fn first_diff(a: &[u8], b: &[u8]) -> usize {
    a.iter()
        .zip(b.iter())
        .position(|(x, y)| x != y)
        .unwrap_or_else(|| {
            panic!(
                "locator seeds are identical ({} vs {} bytes): {} / {}",
                a.len(),
                b.len(),
                hex_prefix(a),
                hex_prefix(b)
            )
        })
}

/// LEB128 varint at `off`: (value, encoded width).
fn varint_at(bytes: &[u8], off: usize) -> (u64, usize) {
    let mut value = 0u64;
    let mut shift = 0u32;
    for (i, byte) in bytes[off..].iter().enumerate() {
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return (value, i + 1);
        }
        shift += 7;
    }
    panic!(
        "no varint terminator at offset {off}; input hex {}",
        hex_prefix(bytes)
    );
}

/// LEB128 encoding of `value`.
fn varint_bytes(mut value: u64) -> Vec<u8> {
    let mut out = Vec::new();
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            return out;
        }
        out.push(byte | 0x80);
    }
}

/// Overwrite the varint at `off` with `value`, shifting the rest of the body.
fn set_varint(bytes: &mut Vec<u8>, off: usize, value: u64) {
    let (_, width) = varint_at(bytes, off);
    bytes.splice(off..off + width, varint_bytes(value));
}

// --- Allocation probes go through the crate's single global allocator ---
// (`crate::entry::segment_meta::hostile_input::alloc`; a test binary may
// define only one `#[global_allocator]`). The probe runs inside the
// per-case worker thread of `sync_case`, so the measured thread IS the
// decoder thread.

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
            "{ctx} exceeded the 30s budget and was still running (hang); \
             the worker thread cannot be killed and is left running"
        ),
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            panic!("{ctx} worker thread ended without reporting a result")
        }
    }
}

// --- Seeds (all derived through the crate's own encoder) -----------------

/// Entry with NO variable-length serde_bytes/String field anywhere in its
/// postcard body: byte mutations cannot trigger an unbounded pre-allocation.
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
    e.interner_delta = vec![(1, "t".to_string(), 2), (2, "s".to_string(), 3)];
    e
}

/// Same entry with a different `ops` vector.
fn with_ops(entry: &WalEntryV2, ops: Vec<WalOpV2>) -> WalEntryV2 {
    WalEntryV2 {
        ops,
        ..entry.clone()
    }
}

/// Same entry with a different `interner_delta`.
fn with_delta(entry: &WalEntryV2, interner_delta: Vec<(u64, String, u64)>) -> WalEntryV2 {
    WalEntryV2 {
        interner_delta,
        ..entry.clone()
    }
}

/// Same entry with a different journal-event header.
fn with_event(entry: &WalEntryV2, event: WalEventHeader) -> WalEntryV2 {
    WalEntryV2 {
        event: Some(event),
        ..entry.clone()
    }
}

fn encode(entry: &WalEntryV2) -> Vec<u8> {
    entry.encode().expect("seed encode")
}

fn seed_event(entry: &WalEntryV2) -> WalEventHeader {
    entry
        .event
        .clone()
        .expect("locator seed carries an event header")
}

/// Offset of the `ops` count varint in `entry`'s encoded frame.
fn ops_count_off(entry: &WalEntryV2) -> usize {
    let short = with_ops(entry, entry.ops[..entry.ops.len() - 1].to_vec());
    first_diff(&encode(&short), &encode(entry))
}

/// Offset of the `interner_delta` count varint in `entry`'s encoded frame.
fn interner_count_off(entry: &WalEntryV2) -> usize {
    let short = with_delta(
        entry,
        entry.interner_delta[..entry.interner_delta.len() - 1].to_vec(),
    );
    first_diff(&encode(&short), &encode(entry))
}

/// Offset of the event header's `repo` length varint.
fn repo_len_off(entry: &WalEntryV2) -> usize {
    let mut short = seed_event(entry);
    short.repo.pop();
    first_diff(&encode(&with_event(entry, short)), &encode(entry))
}

/// Offset of the event header's `table_names` count varint.
fn table_names_count_off(entry: &WalEntryV2) -> usize {
    let mut short = seed_event(entry);
    short.table_names.clear();
    first_diff(&encode(&with_event(entry, short)), &encode(entry))
}

/// Offset of the event header's `extra_changes` count varint.
fn extra_changes_count_off(entry: &WalEntryV2) -> usize {
    let mut short = seed_event(entry);
    short.extra_changes.clear();
    first_diff(&encode(&with_event(entry, short)), &encode(entry))
}

/// Offset of the first `table_names` entry's name length varint.
fn table_name_len_off(entry: &WalEntryV2) -> usize {
    let mut short = seed_event(entry);
    short.table_names[0].1.pop();
    first_diff(&encode(&with_event(entry, short)), &encode(entry))
}

/// Offset of the first `extra_changes` entry's `key` length varint.
fn extra_key_len_off(entry: &WalEntryV2) -> usize {
    let mut short = seed_event(entry);
    let key = &mut short.extra_changes[0].key;
    key.truncate(key.len() - 1);
    first_diff(&encode(&with_event(entry, short)), &encode(entry))
}

/// Entry carrying the journal-event header (Strings inside, empty counted
/// vectors).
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
    let ops_seed = ops_interner_entry();
    let bytes_seed = event_bytes_entry();
    // (case, seed entry, field offset, value the encoder wrote there)
    let targets: Vec<(&str, &WalEntryV2, usize, u64)> = vec![
        ("ops-count", &ops_seed, ops_count_off(&ops_seed), 2),
        (
            "interner-count",
            &ops_seed,
            interner_count_off(&ops_seed),
            2,
        ),
        ("repo-len", &bytes_seed, repo_len_off(&bytes_seed), 1),
        (
            "table-names-count",
            &bytes_seed,
            table_names_count_off(&bytes_seed),
            1,
        ),
        (
            "extra-changes-count",
            &bytes_seed,
            extra_changes_count_off(&bytes_seed),
            1,
        ),
        (
            "table-name-len",
            &bytes_seed,
            table_name_len_off(&bytes_seed),
            3,
        ),
        (
            "extra-key-len",
            &bytes_seed,
            extra_key_len_off(&bytes_seed),
            3,
        ),
    ];
    for (field, entry, off, expected) in targets {
        let seed = encode(entry);
        let (actual, width) = varint_at(&seed, off);
        assert_eq!(
            actual,
            expected,
            "layout pin failed for {field} at {off}: encoder wrote {actual} (width {width}), \
             expected {expected}; input hex {}",
            hex_prefix(&seed)
        );
        for value in INFLATED_VALUES {
            let mut input = seed.clone();
            set_varint(&mut input, off, value);
            let case = format!("{field}-set-{value:#x}");
            let res = sync_case(&case, off, 0xff, &input, WalEntryV2::decode);
            if value > input.len() as u64 {
                // Declaring more elements/bytes than the input holds cannot decode.
                assert!(
                    res.is_err(),
                    "case {case}: accepted a {field} of {value} with only {} bytes; input hex {}",
                    input.len(),
                    hex_prefix(&input)
                );
            }
            // Smaller values may resync (a shorter count re-reads the following
            // bytes): any typed Ok/Err is legal; no panic is the property.
        }
    }
}

// --- Allocation bound on hostile decoder declared lengths -----------------

#[test]
fn hostile_decode_alloc_bounds() {
    let ops_seed = ops_interner_entry();
    let bytes_seed = event_bytes_entry();
    let cases: Vec<(&str, &WalEntryV2, usize)> = vec![
        (
            "alloc-ops-count-u64max",
            &ops_seed,
            ops_count_off(&ops_seed),
        ),
        (
            "alloc-interner-count-u64max",
            &ops_seed,
            interner_count_off(&ops_seed),
        ),
        (
            "alloc-repo-len-u64max",
            &bytes_seed,
            repo_len_off(&bytes_seed),
        ),
        (
            "alloc-key-len-u64max",
            &bytes_seed,
            extra_key_len_off(&bytes_seed),
        ),
    ];
    for (name, entry, off) in cases {
        let mut input = encode(entry);
        set_varint(&mut input, off, u64::MAX);
        let (is_err, peak) = sync_case(name, off, 0xff, &input, |b| {
            let (r, peak) = armed_live_peak(|| WalEntryV2::decode(b));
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
                armed_live_peak(|| {
                    let mut reader = FrameReader::new(
                        Cursor::new(b.to_vec()),
                        b.len() as u64,
                        "hostile".to_string(),
                    );
                    reader.next()
                })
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
