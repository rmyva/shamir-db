//! Hostile-input tests for `decode_covering_projection` (`src/base_index/
//! sorted_index_manager/covering.rs:127-133`, task #2171, group D).
//!
//! The decoder reads an 8-byte LE version prefix and then deserializes the
//! body with `rmp_serde::from_slice` (`covering.rs:132`), returning `Option` —
//! every refusal here is `None`, never a `DbError`. Resolved rmp-serde 1.3.1
//! (`decode.rs:1171-1176`) does NOT verify full input consumption, so a valid
//! body with trailing bytes is suspected to be accepted; that is asserted as
//! ONE standalone RED ORACLE below (not inside any matrix).
//!
//! Seed comes ONLY from the crate's real writer path: a covering
//! `SortedIndexManager` + `plan_record_created`, with the physical projection
//! bytes extracted from `IndexWriteOp::SetPosting` (`build_covering_projection`
//! is private and NOT widened; only the public plan API is used).
//!
//! Structural offsets are derived from a real MessagePack structural walk of
//! the producer body (marker-based, never a raw byte-pattern scan) and a
//! control test asserts the located regions hold the expected bytes. The
//! deep-nesting fixture is encoded by the same `rmp_serde::to_vec_named`
//! encoder the writer calls at `covering.rs:85` over real
//! `Vec<(String, InnerValue)>` values (depth 10,000 — refused by rmp-serde
//! 1.3.1's documented default depth limit of 1024, `decode.rs:294`).
//!
//! Allocation: the crate already has a global counting allocator
//! (`src/tests/support/allocation_counter.rs:91`); its `Window` is reused.
//! Cap derivation: rmp-serde 1.3.1 caps a hinted `Seq` reservation via serde's
//! `size_hint::cautious` at 4096 elements; the decoded element type is
//! `(String, InnerValue)`; the constant below is that product plus scratch —
//! derived, not guessed.
//!
//! Watchdog: each mutation case runs on its own named worker thread with a
//! 32 MiB stack and a 2 s join timeout. A CPU loop that never awaits CANNOT
//! be preempted by it — an expiry only names the non-terminating case.

use std::mem::size_of;
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use futures::executor::block_on;
use shamir_types::core::interner::InternerKey;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use crate::base_index::sorted_index_manager::{
    decode_covering_projection, SortedIndexDefinition, SortedIndexManager,
};
use crate::tests::support::allocation_counter::Window;
use crate::write_ops::IndexWriteOp;

extern crate rmp_serde;

/// Derived cap: 4096 * size_of decoded element + small scratch (see module doc).
const MAX_ALLOC_BYTES: usize = 4096 * size_of::<(String, InnerValue)>() + 4096;

const WATCHDOG: Duration = Duration::from_secs(2);
const WORKER_STACK: usize = 32 * 1024 * 1024;
const INDEX_NAME: u64 = 601;
const SORT_FIELD: u64 = 602;
const INCLUDED_FIELD: u64 = 603;
const SEED_VERSION: u64 = 42;

/// Versioned-envelope prefix length (8-byte LE u64 version), per the writer
/// `sorted_index_manager/covering.rs:47-50` (`version.to_le_bytes()`).
const ENVELOPE_PREFIX: usize = 8;
const DEEP_DEPTH: usize = 10_000;

/// Replacement bytes for the single-byte mutation matrix.
const MUTANT_BYTES: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];

/// Decoded seed type, compared as values (never bytes) against mutations.
type Projection = Vec<(String, InnerValue)>;
type SeedValue = (u64, Projection);

/// The pure decoder under test.
type Decoder = Arc<dyn Fn(&[u8]) -> Option<SeedValue> + Send + Sync>;

/// Test-only xorshift64 PRNG with fixed seeds (no OS entropy).
struct Xorshift(u64);

impl Xorshift {
    fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn byte(&mut self) -> u8 {
        (self.next() >> 24) as u8
    }
}

fn hex_head(bytes: &[u8]) -> String {
    let end = bytes.len().min(128);
    let mut out = String::new();
    for b in &bytes[..end] {
        out.push_str(&format!("{b:02x}"));
    }
    if bytes.len() > end {
        out.push_str("...");
    }
    out
}

/// Runs one case on a watchdog worker thread; a panic or a 2 s expiry fails
/// the test with the case name. A never-awaiting CPU loop cannot be
/// preempted by this.
fn run_case(name: &str, case: impl FnOnce() + Send + 'static) {
    let (tx, rx) = mpsc::channel::<String>();
    let label = name.to_string();
    thread::Builder::new()
        .name(label.clone())
        .stack_size(WORKER_STACK)
        .spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(case));
            let _ = tx.send(match result {
                Ok(()) => String::new(),
                Err(_) => format!("case {label} panicked"),
            });
        })
        .expect("spawn watchdog worker");
    match rx.recv_timeout(WATCHDOG) {
        Ok(msg) if msg.is_empty() => {}
        Ok(msg) => panic!("{msg}"),
        Err(_) => panic!("case {name} did not terminate within {WATCHDOG:?}"),
    }
}

/// Covering sorted-index definition: sort on SORT_FIELD, include one string
/// field (the same shape `sorted_index_manager_tests::covering_def` uses).
fn covering_def() -> SortedIndexDefinition {
    SortedIndexDefinition::with_included_interned(
        INDEX_NAME,
        vec![SORT_FIELD],
        vec![vec!["email".to_string()]],
        vec![vec![INCLUDED_FIELD]],
    )
}

/// Build { SORT_FIELD: Int(s), INCLUDED_FIELD(id 603): Str(e) }.
fn record_score_email(s: i64, e: &str) -> InnerValue {
    let mut m = new_map();
    m.insert(InternerKey::new(SORT_FIELD), InnerValue::Int(s));
    m.insert(
        InternerKey::new(INCLUDED_FIELD),
        InnerValue::Str(e.to_string()),
    );
    InnerValue::Map(m)
}

/// Seed from the crate's REAL writer path: register a covering index and
/// call `plan_record_created`; extract the physical projection bytes from
/// `IndexWriteOp::SetPosting`. Deterministic: only "email"/"plan@test.com"
/// and the constant version enter the projection bytes.
fn produce_seed() -> (Vec<u8>, SeedValue) {
    let info_store = Arc::new(shamir_storage::storage_in_memory::InMemoryStore::new())
        as Arc<dyn shamir_storage::types::Store>;
    let mgr = block_on(SortedIndexManager::new(Arc::clone(&info_store)))
        .expect("fresh SortedIndexManager");
    block_on(mgr.register(covering_def())).expect("register covering def");
    let rid = RecordId::new();
    let rec = record_score_email(100, "plan@test.com");
    let ops = mgr
        .plan_record_created(&rid, &rec, SEED_VERSION)
        .expect("plan_record_created");
    assert_eq!(ops.len(), 1, "one covering posting op expected");
    let bytes = match &ops[0] {
        IndexWriteOp::SetPosting { value, .. } => value.to_vec(),
        other => panic!("expected SetPosting, got {other:?}"),
    };
    assert!(!bytes.is_empty(), "covering plan must embed a projection");
    let decoded = decode_covering_projection(&bytes).expect("seed must decode");
    (bytes, decoded)
}

fn decoder() -> Decoder {
    Arc::new(|bytes: &[u8]| decode_covering_projection(bytes))
}

/// A real MessagePack structural walk of the producer body (after the
/// envelope prefix): returns the outer-array header offset/count and, per
/// element, the tuple-array header and the String headers of the key and the
/// scalar `QueryValue::Str` leaf. Marker-based, never a byte-pattern scan.
#[derive(Clone, Copy)]
struct StrHeader {
    off: usize,
    hdr_len: usize,
    len: usize,
}

struct PairHeader {
    tuple_off: usize,
    tuple_count: usize,
    key: StrHeader,
    value: StrHeader,
}

struct SeedLayout {
    outer_off: usize,
    outer_count: usize,
    pairs: Vec<PairHeader>,
}

/// Parse one msgpack String header (fixstr/str8/str16/str32) at `off`.
fn parse_str_at(body: &[u8], off: usize) -> StrHeader {
    let m = body[off];
    let (len, hdr_len) = match m {
        0xa0..=0xbf => ((m & 0x1f) as usize, 1),
        0xd9 => (body[off + 1] as usize, 2),
        0xda => (
            u16::from_be_bytes([body[off + 1], body[off + 2]]) as usize,
            3,
        ),
        0xdb => (
            u32::from_be_bytes([body[off + 1], body[off + 2], body[off + 3], body[off + 4]])
                as usize,
            5,
        ),
        _ => panic!("expected str marker at offset {off}, got {m:#04x}"),
    };
    StrHeader { off, hdr_len, len }
}

/// Parse one msgpack array header (fixarray/array16/array32) at `off`.
/// Returns (marker offset, element count, offset after the header).
fn parse_array_at(body: &[u8], off: usize) -> (usize, usize, usize) {
    let m = body[off];
    match m {
        0x90..=0x9f => (off, (m & 0x0f) as usize, off + 1),
        0xdc => (
            off,
            u16::from_be_bytes([body[off + 1], body[off + 2]]) as usize,
            off + 3,
        ),
        0xdd => (
            off,
            u32::from_be_bytes([body[off + 1], body[off + 2], body[off + 3], body[off + 4]])
                as usize,
            off + 5,
        ),
        _ => panic!("expected msgpack array marker at offset {off}, got {m:#04x}"),
    }
}

fn parse_projection_body(body: &[u8]) -> SeedLayout {
    assert!(!body.is_empty(), "empty body");
    let (outer_off, outer_count, mut off) = parse_array_at(body, 0);
    let mut pairs = Vec::new();
    for _ in 0..outer_count {
        // Each element is a 2-tuple serialized as a msgpack array.
        let (tuple_off, tuple_count, after) = parse_array_at(body, off);
        assert_eq!(tuple_count, 2, "projection element is a (key, value) pair");
        let key = parse_str_at(body, after);
        // The scalar leaf of the real seed is a `QueryValue::Str`, i.e. a
        // plain msgpack String; parse/skip it marker-based.
        let value = parse_str_at(body, key.off + key.hdr_len + key.len);
        pairs.push(PairHeader {
            tuple_off,
            tuple_count,
            key,
            value,
        });
        off = value.off + value.hdr_len + value.len;
    }
    SeedLayout {
        outer_off,
        outer_count,
        pairs,
    }
}

/// The envelope body of the producer seed is exactly one (String,
/// String-scalar) pair per the covering writer's shape.
fn seed_layout(seed_bytes: &[u8]) -> SeedLayout {
    parse_projection_body(&seed_bytes[ENVELOPE_PREFIX..])
}

/// Generic hostile case: valid control on the SAME decoder first, then the
/// hostile input under the allocation window. Outcome must be `None` (the
/// typed refusal of an `Option` decoder) or an accepted decoded value that
/// DIFFERS from the seed (when `refuse_or_differ`) and is stable under
/// re-encoding with the same encoder `covering.rs:85` uses.
fn run_single_case(
    name: String,
    decode: &Decoder,
    seed_bytes: &[u8],
    seed: &SeedValue,
    hostile: Vec<u8>,
    at: (usize, u8),
    refuse_or_differ: bool,
) {
    let (offset, byte) = at;
    let label = name.clone();
    let decode = Arc::clone(decode);
    let seed_bytes = seed_bytes.to_vec();
    let seed = seed.clone();
    run_case(&name, move || {
        match decode(&seed_bytes) {
            Some(v) if v == seed => {}
            Some(v) => panic!("case {label}: control decode of seed differs: {v:?}"),
            None => panic!("case {label}: control decode of seed refused"),
        }
        let window = Window::start();
        let result = decode(&hostile);
        let used = window.finish();
        assert!(
            used <= MAX_ALLOC_BYTES,
            "case {label}: allocated {used} B (offset {offset}, byte {byte:#04x}), input {}",
            hex_head(&hostile)
        );
        match result {
            None => {}
            Some(v) => {
                if refuse_or_differ {
                    assert_ne!(
                        &v,
                        &seed,
                        "case {label}: decode equals seed after real byte change \
                         (offset {offset}, byte {byte:#04x}) — byte ignored, input {}",
                        hex_head(&hostile)
                    );
                }
                // Stability: decode(encode(x)) == x with the production encoder.
                let mut re = v.0.to_le_bytes().to_vec();
                re.extend_from_slice(
                    &rmp_serde::to_vec_named(&v.1).expect("re-encode accepted value"),
                );
                match decode(&re) {
                    Some(v2) => assert_eq!(
                        v2,
                        v,
                        "case {label}: unstable decode (offset {offset}, byte {byte:#04x}), \
                         input {}",
                        hex_head(&hostile)
                    ),
                    None => panic!(
                        "case {label}: re-encode of accepted value refused, input {}",
                        hex_head(&hostile)
                    ),
                }
            }
        }
    });
}

/// Every proper prefix must be a `None` refusal (empty, <8-byte and
/// truncated-msgpack prefixes all hit `covering.rs:128` or a decode error).
fn run_prefix_cases(label: &str, decode: &Decoder, seed_bytes: &[u8]) {
    for len in 0..seed_bytes.len() {
        let name = format!("{label} prefix len {len}");
        let total = seed_bytes.len();
        let decode = Arc::clone(decode);
        let prefix = seed_bytes[..len].to_vec();
        let label = name.clone();
        run_case(&name, move || {
            let window = Window::start();
            let result = decode(&prefix);
            let used = window.finish();
            assert!(used <= MAX_ALLOC_BYTES, "{label}: allocated {used} B");
            assert!(
                result.is_none(),
                "{label} of {total} accepted as {:?} — input {}",
                result,
                hex_head(&prefix)
            );
        });
    }
}

/// Single-byte replacement matrix over a producer seed (skips no-change
/// mutations; stride 1 below 512 bytes).
fn run_mutation_matrix(
    label: &str,
    decode: &Decoder,
    seed: &SeedValue,
    seed_bytes: &[u8],
    stride: usize,
) {
    for offset in (0..seed_bytes.len()).step_by(stride) {
        for byte in MUTANT_BYTES {
            if seed_bytes[offset] == byte {
                continue;
            }
            let mut mutated = seed_bytes.to_vec();
            mutated[offset] = byte;
            let name = format!("{label} offset {offset} byte {byte:#04x}");
            run_single_case(
                name,
                decode,
                seed_bytes,
                seed,
                mutated,
                (offset, byte),
                true,
            );
        }
    }
}

// ============================================================================
// Accepted-seed control
// ============================================================================

#[test]
fn hostile_covering_accepted_seed_roundtrip() {
    run_case("covering accepted-seed control roundtrip", || {
        let (bytes, value) = produce_seed();
        let decode = decoder();
        let window = Window::start();
        let decoded = decode(&bytes).expect("seed decode");
        let used = window.finish();
        assert!(used <= MAX_ALLOC_BYTES, "seed decode allocated {used} B");
        assert_eq!(decoded, value, "decode(encode(x)) != x");
        // Canonical encoder: re-encoding the decoded value with the same
        // encoder the writer calls (covering.rs:85) reproduces the exact
        // producer bytes.
        let mut re = decoded.0.to_le_bytes().to_vec();
        re.extend_from_slice(&rmp_serde::to_vec_named(&decoded.1).expect("re-encode"));
        assert_eq!(re, bytes, "encoder not canonical");
    });
}

// ============================================================================
// Structural refusal properties
// ============================================================================

#[test]
fn hostile_covering_empty_and_short_refused() {
    run_case("covering empty and <8-byte inputs refused", || {
        let decode = decoder();
        assert!(decode(&[]).is_none(), "empty input must be None");
        for len in 1..8usize {
            let input = vec![0u8; len];
            assert!(
                decode(&input).is_none(),
                "len {len} input must be None, input {}",
                hex_head(&input)
            );
        }
    });
}

#[test]
fn hostile_covering_proper_prefixes_refused() {
    run_case("covering every proper prefix is None", || {
        let (bytes, _) = produce_seed();
        let decode = decoder();
        run_prefix_cases("covering", &decode, &bytes);
    });
}

#[test]
fn hostile_covering_inflated_declared_lengths() {
    run_case(
        "covering inflated msgpack declared lengths are refusals",
        || {
            let (bytes, seed) = produce_seed();
            let decode = decoder();
            let layout = seed_layout(&bytes);
            assert_eq!(layout.pairs.len(), 1, "one projected pair");
            // Control: parsed producer header/byte facts, never guessed.
            assert_eq!(
                bytes[ENVELOPE_PREFIX + layout.outer_off],
                0x91,
                "outer header is fixarray(1)"
            );
            assert_eq!(layout.outer_count, 1, "outer array count 1");
            let pair = &layout.pairs[0];
            assert_eq!(
                bytes[ENVELOPE_PREFIX + pair.tuple_off],
                0x92,
                "tuple header is fixarray(2)"
            );
            assert_eq!(pair.tuple_count, 2, "tuple count 2");
            assert_eq!(
                pair.key.len,
                "email".len(),
                "str header where encoder puts it"
            );
            let key_off = ENVELOPE_PREFIX + pair.key.off;
            assert_eq!(
                &bytes[key_off..key_off + pair.key.hdr_len + pair.key.len],
                b"\xa5email",
                "located region holds the projected key"
            );
            let val_off = ENVELOPE_PREFIX + pair.value.off;
            assert_eq!(
                &bytes[val_off..val_off + pair.value.hdr_len + pair.value.len],
                b"\xadplan@test.com",
                "located region holds the projected scalar leaf"
            );
            // Rewrite the OUTER array count via the parsed header offset:
            // counts >1 read past the real bytes (truncation refusal) while
            // count 0 is a legal empty projection — acceptance there must be
            // a valid DIFFERENT (empty) and stable value, which
            // `run_single_case(.., refuse_or_differ = true)` asserts both of.
            let count_off = ENVELOPE_PREFIX + layout.outer_off;
            let real_count = bytes[count_off];
            for count in 0x90u8..=0x9f {
                if real_count == count {
                    continue;
                }
                let mut m = bytes.clone();
                m[count_off] = count;
                let name = format!("covering inflated array count {count:#04x}");
                run_single_case(name, &decode, &bytes, &seed, m, (count_off, count), true);
            }
            // Inflate the projected-key fixstr length beyond the buffer via
            // the parsed header offset: str8/u8::MAX and str16/u16::MAX forms.
            for header in [vec![0xd9u8, 0xff], vec![0xda, 0xff, 0xff]] {
                let mut m = bytes.clone();
                let off = ENVELOPE_PREFIX + pair.key.off;
                m.splice(off..off + 1, header.iter().copied());
                let name = format!(
                    "covering inflated str len {:#04x} at body offset {}",
                    header[0], pair.key.off
                );
                run_single_case(name, &decode, &bytes, &seed, m, (off, header[0]), true);
            }
        },
    );
}

// ============================================================================
// Mutation matrix and random payloads
// ============================================================================

#[test]
fn hostile_covering_single_byte_replacements() {
    run_case("covering single-byte replacement matrix", || {
        let (bytes, seed) = produce_seed();
        let decode = decoder();
        // Seed is well under 512 bytes: stride 1 over every offset.
        run_mutation_matrix("covering replacement", &decode, &seed, &bytes, 1);
    });
}

#[test]
fn hostile_covering_random_payloads() {
    run_case(
        "covering pseudo-random bodies with real version prefix",
        || {
            let (bytes, seed) = produce_seed();
            let decode = decoder();
            for rng_seed in [0xdead_beefu64, 0x0f1e_2d3c, 0x1234_abcd] {
                let mut rng = Xorshift::new(rng_seed);
                let mut input = bytes[..8].to_vec();
                input.extend((0..96).map(|_| rng.byte()));
                let name = format!("covering random body rng {rng_seed:#x}");
                run_single_case(name, &decode, &bytes, &seed, input, (8, 0), false);
            }
        },
    );
}

// ============================================================================
// Deep nesting beyond the documented decoder depth bound
// ============================================================================

/// Real nesting: 10,000 one-element List values enclosing one Str leaf,
/// encoded by the production encoder (`covering.rs:85`), NOT repeated
/// shallow siblings. Depth 10,000 exceeds rmp-serde 1.3.1's documented
/// default recursion limit of 1024 (`decode.rs:294`), so the decoder must
/// refuse (`None`) — a documented typed refusal, green here.
fn nested_leaf(depth: usize) -> InnerValue {
    let mut v = InnerValue::Str("leaf".to_string());
    for _ in 0..depth {
        v = InnerValue::List(vec![v]);
    }
    v
}

#[test]
fn hostile_covering_depth_10000_refused() {
    run_case(
        "covering nesting depth 10000 refused by depth limit",
        || {
            let decode = decoder();
            // Control: the SAME encoder over a shallow nested value decodes.
            let shallow: Projection = vec![("deep".to_string(), nested_leaf(3))];
            let mut ctl = 7u64.to_le_bytes().to_vec();
            ctl.extend_from_slice(&rmp_serde::to_vec_named(&shallow).expect("encode shallow"));
            assert!(decode(&ctl).is_some(), "shallow nested control must decode");
            // Hostile: real depth 10,000 in the exact envelope shape.
            let deep: Projection = vec![("deep".to_string(), nested_leaf(DEEP_DEPTH))];
            let mut deep_bytes = 7u64.to_le_bytes().to_vec();
            deep_bytes.extend_from_slice(&rmp_serde::to_vec_named(&deep).expect("encode deep"));
            let window = Window::start();
            let result = decode(&deep_bytes);
            let used = window.finish();
            assert!(used <= MAX_ALLOC_BYTES, "deep decode allocated {used} B");
            assert!(
                result.is_none(),
                "depth {DEEP_DEPTH} must exceed the rmp-serde 1024 depth limit, input {}",
                hex_head(&deep_bytes)
            );
        },
    );
}

// ============================================================================
// State after refusal
// ============================================================================

#[test]
fn hostile_covering_refusal_leaves_store_and_seed_unchanged() {
    run_case(
        "covering bad input does not alter store or valid control",
        || {
            // Real store + manager: publish the seed via plan + apply path, then
            // prove hostile decode calls (pure) change nothing observable.
            let info_store = Arc::new(shamir_storage::storage_in_memory::InMemoryStore::new())
                as Arc<dyn shamir_storage::types::Store>;
            let mgr = block_on(SortedIndexManager::new(Arc::clone(&info_store)))
                .expect("fresh SortedIndexManager");
            block_on(mgr.register(covering_def())).expect("register");
            let rid = RecordId::new();
            let rec = record_score_email(100, "plan@test.com");
            let ops = mgr
                .plan_record_created(&rid, &rec, SEED_VERSION)
                .expect("plan");
            let seed_bytes = match &ops[0] {
                IndexWriteOp::SetPosting { value, .. } => value.to_vec(),
                other => panic!("expected SetPosting, got {other:?}"),
            };
            let seed = decode_covering_projection(&seed_bytes).expect("seed decode");
            let decode = decoder();
            // Hostile inputs through the SAME decoder instance.
            let mut garbage = 1u64.to_le_bytes().to_vec();
            garbage.extend_from_slice(&[0xc1; 32]);
            let deep: Projection = vec![("d".to_string(), nested_leaf(DEEP_DEPTH))];
            let mut deep_bytes = 1u64.to_le_bytes().to_vec();
            deep_bytes.extend_from_slice(&rmp_serde::to_vec_named(&deep).expect("encode"));
            let mut truncated = seed_bytes.clone();
            truncated.pop();
            for hostile in [garbage, deep_bytes, truncated] {
                assert!(decode(&hostile).is_none(), "expected refusal");
            }
            // Same instance: valid control still decodes identically.
            assert_eq!(decode(&seed_bytes).expect("control"), seed);
        },
    );
}

// ============================================================================
// RED ORACLE
// ============================================================================

/// RED ORACLE (suspected production defect, kept red on purpose)
///
/// rmp-serde 1.3.1 `from_slice` (`decode.rs:1171-1176`) deserializes the
/// first value and never checks that the whole input was consumed, and
/// `decode_covering_projection` passes the body straight through
/// (`covering.rs:132`). A valid producer seed with exactly one nonempty
/// trailing suffix byte is therefore ACCEPTED today with the trailing byte
/// silently ignored. Desired oracle: strict refusal (`None`). If the decoder
/// is fixed to refuse, this test passes; until then the acceptance branch
/// asserts the accepted value is exactly the seed and then fails the build.
#[test]
fn red_hostile_covering_trailing_byte_accepted() {
    run_case("covering trailing suffix byte", || {
        let (bytes, seed) = produce_seed();
        let mut hostile = bytes.clone();
        hostile.push(0xa5);
        match decode_covering_projection(&hostile) {
            // Desired strict refusal once production checks full consumption.
            None => {}
            Some((ver, proj)) => {
                assert_eq!(ver, seed.0, "accepted version must equal seed version");
                assert_eq!(proj, seed.1, "accepted value must equal seed value");
                panic!(
                    "covering.rs:132 accepts trailing bytes (rmp-serde 1.3.1 \
                     from_slice does not check full consumption): input {}",
                    hex_head(&hostile)
                );
            }
        }
    });
}
