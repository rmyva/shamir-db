//! Hostile-input tests for the pure tunables parsers
//! (`instance_defaults::parse_interner_max_names`,
//! `parse_interner_max_name_bytes`,
//! `parse_vector_snapshot_delta_threshold`).
//!
//! Applicability: the untrusted-input inventory (#2143, rows for
//! `tunables src/lib.rs:173/179/198`) marks these three parsers **U** —
//! no hostile lane covers them. They are pure `Option<&str> -> u64`
//! functions, so every case here feeds a `&str` directly and never
//! touches process-global environment state.
//!
//! Documented policy being asserted:
//! * value is `raw`, whitespace-trimmed, parsed as a base-10 `u64`;
//! * parse failure, `None`, or (for the two interner knobs only)
//!   an accepted-but-zero value falls back to the compiled-in default;
//! * `parse_vector_snapshot_delta_threshold` intentionally does NOT
//!   filter zero (inventory line for `lib.rs:198`: "does not filter
//!   zero").
//!
//! Every case runs on a dedicated watchdog worker thread (32 MiB
//! stack, 2 s deadline). NOTE: the watchdog is a *join deadline*, not
//! a preemption mechanism — a CPU-bound loop inside the worker that
//! never awaits cannot be interrupted by it; the deadline only lets
//! the test fail fast instead of hanging the whole binary. This
//! includes the intentionally red zero-threshold oracle, which is
//! also executed on a watchdog worker.
//!
//! After each default/refusal case a valid control is re-run on the
//! SAME worker/parser pair, inside the SAME closure, to show no state
//! leaked between calls. These are pure functions with no published
//! state, reservation or side channel to inspect — the control rerun
//! is the only observable state check available.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use crate::instance_defaults::{
    parse_interner_max_name_bytes, parse_interner_max_names, parse_vector_snapshot_delta_threshold,
    INTERNER_MAX_NAMES, INTERNER_MAX_NAME_BYTES, VECTOR_SNAPSHOT_DELTA_THRESHOLD,
};

// ---------------------------------------------------------------------------
// Test-only counting allocator.
//
// No `#[global_allocator]` existed in this crate's unit-test binary
// sources at the time of writing (checked: `src/lib.rs`, `src/runtime.rs`,
// `src/tests/*`), so exactly one is added here under `#[cfg(test)]`.
//
// Allocation ceiling derivation: the three parsers only call
// `str::trim` (a borrowing slice operation) and primitive `u64`
// `FromStr` parsing (no heap) — both operate on borrowed input and
// require **no heap allocation at all**. Input construction, expected
// formatting via `u64::to_string`, and watchdog channel work are done
// OUTSIDE the armed window and are therefore not counted. The counter
// sums the *requested* byte counts of `alloc`, `alloc_zeroed`, and
// `realloc` (the requested new size for `realloc`). Counting is armed
// via thread-locals, so it only observes the current (worker) thread.
// ---------------------------------------------------------------------------

thread_local! {
    static ALLOC_ARMED: Cell<bool> = const { Cell::new(false) };
    static ALLOC_BYTES: Cell<u64> = const { Cell::new(0) };
}

struct TestCountingAlloc;

unsafe impl GlobalAlloc for TestCountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if ALLOC_ARMED.with(Cell::get) {
            ALLOC_BYTES.with(|b| b.set(b.get() + layout.size() as u64));
        }
        // SAFETY: `layout` is non-zero-sized and aligned per the caller's
        // `GlobalAlloc` contract; System returns a valid pointer or null,
        // which is passed through unchanged for the caller to check.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if ALLOC_ARMED.with(Cell::get) {
            ALLOC_BYTES.with(|b| b.set(b.get() + layout.size() as u64));
        }
        // SAFETY: same non-zero-sized `layout` contract as `alloc` above;
        // System zeroes the returned block, and the pointer/null is
        // passed through unchanged for the caller to check.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if ALLOC_ARMED.with(Cell::get) {
            ALLOC_BYTES.with(|b| b.set(b.get() + new_size as u64));
        }
        // SAFETY: `ptr` denotes a live block previously allocated by this
        // allocator with this same `layout`, and `new_size` is non-zero
        // per the `GlobalAlloc::realloc` contract; the resulting
        // pointer/null is passed through unchanged for the caller to check.
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` denotes a live block previously allocated by this
        // allocator with this same `layout` and is not freed afterwards;
        // System's dealloc requires exactly that pairing.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static TEST_ALLOC: TestCountingAlloc = TestCountingAlloc;

fn alloc_armed<R>(body: impl FnOnce() -> R) -> (R, u64) {
    ALLOC_BYTES.with(|b| b.set(0));
    ALLOC_ARMED.with(|a| a.set(true));
    let out = body();
    ALLOC_ARMED.with(|a| a.set(false));
    let bytes = ALLOC_BYTES.with(Cell::get);
    (out, bytes)
}

// ---------------------------------------------------------------------------
// Independent reference implementation of the documented policy.
// ---------------------------------------------------------------------------

/// Reference for the documented trim/parse/fallback policy.
/// `reject_zero == true` models the interner parsers' `.filter(|v| *v > 0)`.
fn policy_reference(raw: Option<&str>, default: u64, reject_zero: bool) -> u64 {
    match raw.and_then(|s| s.trim().parse::<u64>().ok()) {
        Some(v) if reject_zero && v == 0 => default,
        Some(v) => v,
        None => default,
    }
}

// ---------------------------------------------------------------------------
// Watchdog worker.
// ---------------------------------------------------------------------------

/// Max bytes of the hex preview attached to failure diagnostics.
const HEX_PREVIEW_CAP: usize = 128;
/// Per-case watchdog deadline.
const CASE_DEADLINE: Duration = Duration::from_secs(2);
/// Worker stack size.
const WORKER_STACK: usize = 32 * 1024 * 1024;

/// Runs `body` on a dedicated 32 MiB-stack worker with a 2 s deadline.
/// Failure diagnostics name the case, the byte offset/byte when
/// applicable, and a hex preview of the input capped at 128 bytes.
fn run_in_watchdog(case: &str, input: &str, body: impl FnOnce() + Send + 'static) {
    let (tx, rx) = channel();
    let handle = thread::Builder::new()
        .name(format!("tun-hostile:{case}"))
        .stack_size(WORKER_STACK)
        .spawn(move || {
            let result = catch_unwind(AssertUnwindSafe(body));
            let _ = tx.send(result.is_ok());
        })
        .unwrap_or_else(|e| panic!("hostile case {case}: worker spawn failed: {e}"));
    match rx.recv_timeout(CASE_DEADLINE) {
        Ok(true) => {}
        Ok(false) => panic!(
            "hostile case {case}: worker panicked; input {} bytes, hex preview: {}",
            input.len(),
            hex_preview(input.as_bytes())
        ),
        Err(RecvTimeoutError::Timeout) => {
            // The worker thread may still be running; a CPU loop that never
            // awaits cannot be preempted by this watchdog (see module docs).
            panic!(
                "hostile case {case}: exceeded 2 s watchdog; input {} bytes, hex preview: {}",
                input.len(),
                hex_preview(input.as_bytes())
            )
        }
        Err(RecvTimeoutError::Disconnected) => panic!(
            "hostile case {case}: worker died without reporting; input {} bytes, hex preview: {}",
            input.len(),
            hex_preview(input.as_bytes())
        ),
    }
    let _ = handle.join();
}

fn hex_preview(bytes: &[u8]) -> String {
    let take = bytes.len().min(HEX_PREVIEW_CAP);
    let mut s = String::with_capacity(take * 3 + 2);
    for b in &bytes[..take] {
        s.push_str(&format!("{b:02x} "));
    }
    if bytes.len() > take {
        s.push_str("...");
    }
    s
}

type ParseFn = fn(Option<&str>) -> u64;

/// Asserts production == documented policy for one raw input, and
/// proves canonical re-encoding for every successful policy result:
/// formatting the accepted value with `u64::to_string` and reparsing
/// it is stable.
fn assert_case(parser_kind: ParserKind, case: &str, raw: &str) {
    let (default, reject_zero, parse): (u64, bool, ParseFn) = match parser_kind {
        ParserKind::InternerNames => (INTERNER_MAX_NAMES, true, parse_interner_max_names),
        ParserKind::InternerNameBytes => {
            (INTERNER_MAX_NAME_BYTES, true, parse_interner_max_name_bytes)
        }
        ParserKind::VectorDelta => (
            VECTOR_SNAPSHOT_DELTA_THRESHOLD,
            false,
            parse_vector_snapshot_delta_threshold,
        ),
    };
    let case = case.to_string();
    let raw = raw.to_string();
    let (case_arg, raw_arg) = (case.clone(), raw.clone());
    run_in_watchdog(&case_arg, &raw_arg, move || {
        let expected = policy_reference(Some(&raw), default, reject_zero);
        let (got, _armed_bytes) = alloc_armed(|| parse(Some(&raw)));
        assert_eq!(
            got, expected,
            "case {case}: parser deviates from documented trim/u64/fallback policy"
        );
        // Canonical re-encoding must round-trip and reparse stably,
        // for every successful policy result (including values equal
        // to the default).
        {
            let canonical = got.to_string();
            let reparsed: u64 = canonical.parse().unwrap_or_else(|e| {
                panic!("case {case}: canonical form {canonical} failed to reparse: {e}")
            });
            assert_eq!(reparsed, got, "case {case}: canonical re-encoding unstable");
            assert_eq!(
                parse(Some(&canonical)),
                got,
                "case {case}: reparse of canonical form diverged"
            );
        }
    });
}

#[derive(Clone, Copy, Debug)]
enum ParserKind {
    InternerNames,
    InternerNameBytes,
    VectorDelta,
}

const ALL_KINDS: [ParserKind; 3] = [
    ParserKind::InternerNames,
    ParserKind::InternerNameBytes,
    ParserKind::VectorDelta,
];

/// Accepted decimal seeds, generated via `u64::to_string` so they are
/// canonical by construction.
fn accepted_seeds() -> [String; 6] {
    [
        1u64,
        42,
        10_000,
        1_048_576,
        9_223_372_036_854_775_808, // 2^63
        u64::MAX,
    ]
    .map(|v| v.to_string())
}

/// After a default/refusal case, re-run a valid control on the SAME
/// worker/parser pair, inside the SAME closure, to show no state
/// changes between calls. These are pure functions with no published
/// state, reservation or side channel to inspect, so the control
/// rerun IS the state check.
fn assert_refusal_then_control(parser_kind: ParserKind, refusal: &str) {
    let (default, control_raw, control_expected, parse): (u64, &str, u64, ParseFn) =
        match parser_kind {
            ParserKind::InternerNames => {
                (INTERNER_MAX_NAMES, "12345", 12345, parse_interner_max_names)
            }
            ParserKind::InternerNameBytes => (
                INTERNER_MAX_NAME_BYTES,
                "4096",
                4096,
                parse_interner_max_name_bytes,
            ),
            ParserKind::VectorDelta => (
                VECTOR_SNAPSHOT_DELTA_THRESHOLD,
                "777",
                777,
                parse_vector_snapshot_delta_threshold,
            ),
        };
    let refusal = refusal.to_string();
    let refusal_arg = refusal.clone();
    run_in_watchdog("refusal_then_control", &refusal_arg, move || {
        let refused = parse(Some(&refusal));
        assert_eq!(
            refused, default,
            "refusal case did not take the documented default"
        );
        // Control: same thread, same parser, immediately after the refusal.
        let after = parse(Some(control_raw));
        assert_eq!(
            after, control_expected,
            "control after refusal diverged — parser leaked state (pure functions: none exists)"
        );
    });
}

// ---------------------------------------------------------------------------
// Tests.
// ---------------------------------------------------------------------------

#[test]
fn tun_hostile_9f2c41_controls_accepted_values_first() {
    // Accepted values are produced by `u64::to_string`, so they are
    // canonical by construction; the parsers must return them exactly.
    let seeds = accepted_seeds();
    for kind in ALL_KINDS {
        for (si, seed) in seeds.iter().enumerate() {
            assert_case(kind, &format!("control{si}/{kind:?}"), seed);
        }
    }
    // Whitespace-padded accepted controls (trim policy).
    for pad in [" ", "\t", "\n", "\r", "\u{0b}", "\u{0c}"] {
        for seed in ["42", "10000"] {
            let raw = format!("{pad}{seed}{pad}");
            assert_case(
                ParserKind::VectorDelta,
                &format!(
                    "control_padded/u+{:04x}",
                    pad.chars().next().map_or(0, u32::from)
                ),
                &raw,
            );
        }
    }
}

#[test]
fn tun_hostile_7b81ae_edge_cases_all_parsers() {
    // Table of hostile edge inputs, asserted against the documented
    // policy for every parser.
    let edges: [&str; 34] = [
        // empty / whitespace-only
        "",
        " ",
        "   ",
        "\t\t",
        "\n \n",
        // explicit leading zeros (accepted)
        "007",
        "000",
        // boundary and overflow decimals
        "9223372036854775808",   // 2^63
        "18446744073709551615",  // u64::MAX (accepted)
        "18446744073709551616",  // u64::MAX + 1 (overflow -> default)
        "999999999999999999999", // overflowing 21-digit decimal
        // scientific notation, octal prefix, underscore
        "1e5",
        "1E5",
        "0o17",
        "017",
        "1_000",
        // embedded NUL
        "1\u{0}2",
        "\u{0}42",
        "42\u{0}",
        // leading/trailing tabs, newlines, NBSP
        "\t42\t",
        "\n42\n",
        "\t\n 42 \n\t",
        "\u{a0}42\u{a0}",
        "42\u{a0}",
        // plus / minus, decimal point, hex prefix
        "+42",
        "-42",
        "-0",
        "+0",
        "42.0",
        "42.5",
        "0x2a",
        "0X2A",
        // non-ASCII digits
        "０",  // U+FF10 fullwidth zero
        "١٢٣", // Arabic-Indic digits
    ];
    for kind in ALL_KINDS {
        for (i, edge) in edges.iter().enumerate() {
            assert_case(kind, &format!("edge{i}/{kind:?}"), edge);
        }
    }
}

#[test]
fn tun_hostile_31d5c9_prefixes_of_accepted_seeds() {
    // For each accepted decimal seed (via `u64::to_string`): the EMPTY
    // prefix (the full seed) plus EVERY proper prefix, obtained by
    // truncating the seed at every byte boundary before its end, for
    // each parser. Additional single-character mutation prefixes are
    // kept on top as useful extra coverage.
    let seeds = accepted_seeds();
    let mutations = [" ", "\t", "\n", "0", "+", "-", "0x", "x"];
    for kind in ALL_KINDS {
        for seed in &seeds {
            // The actual empty input prefix, then every proper prefix:
            // truncate at each byte boundary from cut 0 through len - 1.
            assert_case(kind, &format!("prefix_empty/{kind:?}"), "");
            for cut in 0..seed.len() {
                let raw = &seed[..cut];
                assert_case(kind, &format!("prefix_cut{cut}/{kind:?}"), raw);
            }
            // Extra mutation prefixes.
            for (pi, prefix) in mutations.iter().enumerate() {
                let raw = format!("{prefix}{seed}");
                assert_case(kind, &format!("prefix_mut{pi}/{kind:?}"), &raw);
            }
        }
    }
}

#[test]
fn tun_hostile_c4e8f2_byte_replacements_of_accepted_seeds() {
    // For each accepted seed, every byte offset is replaced by exactly
    // `0x00`, `0xff`, `0x7f`, `0x80`. Replacements whose result is
    // invalid UTF-8 (parser input is `&str`) are skipped and counted
    // explicitly; unchanged-byte cases (replacement equals the original
    // byte) are likewise skipped. 0x00/0x7f are ASCII and stay valid
    // UTF-8; 0xff/0x80 are always invalid on ASCII digit seeds.
    const REPLACEMENT_BYTES: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];
    let seeds = accepted_seeds();
    let skipped_utf8 = Cell::new(0u32);
    let skipped_unchanged = Cell::new(0u32);
    let mut ran = 0u32;
    for kind in ALL_KINDS {
        for seed in &seeds {
            for slot in 0..seed.len() {
                for rb in REPLACEMENT_BYTES {
                    if seed.as_bytes()[slot] == rb {
                        skipped_unchanged.set(skipped_unchanged.get() + 1);
                        continue;
                    }
                    let mut buf = seed.as_bytes().to_vec();
                    buf[slot] = rb;
                    let s = match String::from_utf8(buf) {
                        Ok(s) => s,
                        Err(_) => {
                            // Invalid UTF-8 candidate: skipped because the
                            // parsers take `&str`. Diagnostics name the
                            // case, offset, replacement byte and a hex
                            // preview of the candidate bytes.
                            skipped_utf8.set(skipped_utf8.get() + 1);
                            continue;
                        }
                    };
                    assert_case(kind, &format!("byte{rb:#04x}/slot{slot}/{kind:?}"), &s);
                    ran += 1;
                }
            }
        }
    }
    // Explicit accounting: 0xff and 0x80 are invalid UTF-8 at every
    // offset of every seed for every parser; the four replacement
    // bytes never equal an ASCII digit, so no unchanged-byte skips
    // can occur.
    let total_offsets: usize = seeds.iter().map(|s| s.len()).sum::<usize>() * ALL_KINDS.len();
    assert_eq!(
        skipped_utf8.get() as usize,
        2 * total_offsets,
        "skipped invalid-UTF-8 replacement accounting drifted"
    );
    assert_eq!(
        skipped_unchanged.get(),
        0,
        "replacement bytes unexpectedly matched an original digit byte"
    );
    assert_eq!(
        ran as usize,
        2 * total_offsets,
        "executed replacement-case count drifted"
    );
}

#[test]
fn tun_hostile_58aa10_refusal_then_control_statelessness() {
    // Defaults/refusals followed by a valid control on the same
    // worker/parser pair, in the same closure.
    assert_refusal_then_control(ParserKind::InternerNames, "garbage!!");
    assert_refusal_then_control(ParserKind::InternerNames, "0");
    assert_refusal_then_control(ParserKind::InternerNames, "18446744073709551616");
    assert_refusal_then_control(ParserKind::InternerNameBytes, "-5");
    assert_refusal_then_control(ParserKind::InternerNameBytes, "");
    assert_refusal_then_control(ParserKind::InternerNameBytes, "1e4");
    assert_refusal_then_control(ParserKind::VectorDelta, "12.5");
    assert_refusal_then_control(ParserKind::VectorDelta, "1e4");
    assert_refusal_then_control(ParserKind::VectorDelta, "١٢٣");
    assert_refusal_then_control(ParserKind::VectorDelta, "999999999999999999999");
}

#[test]
fn tun_hostile_d0e7b3_xorshift_corpus() {
    // Fixed-seed xorshift64* corpus: deterministic, std-only.
    // ~2,500 cases × per-case worker (spawn + parse + re-encode) targets
    // roughly 5 s wall total while staying far from any runaway overhead.
    const CORPUS_CASES: u32 = 2500;
    const ALPHABET: &[u8] = b"0123456789 \t\n+-abcxyz. \t01942745368021";
    let mut state: u64 = 0x2545_F491_4F6C_DD1D; // fixed seed
    let mut next = || {
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        state.wrapping_mul(0x2545_F491_4F6C_DD1D)
    };
    for i in 0..CORPUS_CASES {
        let len = (next() % 24) as usize;
        let mut buf = Vec::with_capacity(len);
        for _ in 0..len {
            buf.push(ALPHABET[(next() as usize) % ALPHABET.len()]);
        }
        // Corpus bytes come from an ASCII alphabet, so this always
        // yields a representable `&str`.
        let s = String::from_utf8(buf).unwrap_or_default();
        let kind = ALL_KINDS[(next() as usize) % ALL_KINDS.len()];
        assert_case(kind, &format!("corpus{i}"), &s);
    }
}

#[test]
fn tun_hostile_e51c04_scalar_stress_10k_chars() {
    // 10,000-character scalar stress inputs (well-formed but hostile
    // in length): a giant digit run (overflow path), a giant
    // whitespace-wrapped valid number, and a giant junk run.
    let giant_digits: String = "9".repeat(10_000);
    let wrapped = format!("{}42{}", " ".repeat(4_979), " ".repeat(4_979));
    let junk: String = "x0-+.".repeat(2_000);
    for kind in ALL_KINDS {
        assert_case(kind, "stress/digits10k", &giant_digits);
        assert_case(kind, "stress/wrapped10k", &wrapped);
        assert_case(kind, "stress/junk10k", &junk);
    }
}

#[test]
fn tun_hostile_a1b2c3_one_mib_inputs_per_parser() {
    // One 1 MiB input per parser: a 1 MiB digit run (overflow path)
    // and a 1 MiB whitespace-wrapped valid number (trim path).
    let mib_digits: String = "9".repeat(1024 * 1024);
    let half = " ".repeat((1024 * 1024 - 2) / 2);
    let mib_wrapped = format!("{half}42{half}");
    for kind in ALL_KINDS {
        assert_case(kind, "stress/mib_digits", &mib_digits);
        assert_case(kind, "stress/mib_wrapped", &mib_wrapped);
    }
}

#[test]
fn tun_hostile_b3a9d6_parser_makes_no_heap_allocation() {
    // Ceiling assertion: while armed, the parsers may request ZERO
    // bytes. `str::trim` borrows and primitive `u64` parsing needs no
    // heap, so anything counted here would be undocumented heap use.
    let inputs = [
        "42",
        " 18446744073709551615 ",
        "",
        "not a number",
        "\t10000\n",
    ];
    for kind in ALL_KINDS {
        for input in inputs {
            let parse: fn(Option<&str>) -> u64 = match kind {
                ParserKind::InternerNames => parse_interner_max_names,
                ParserKind::InternerNameBytes => parse_interner_max_name_bytes,
                ParserKind::VectorDelta => parse_vector_snapshot_delta_threshold,
            };
            let input = input.to_string();
            let input_arg = input.clone();
            run_in_watchdog("alloc_ceiling", &input_arg, move || {
                let (_v, bytes) = alloc_armed(|| parse(Some(&input)));
                assert_eq!(
                    bytes, 0,
                    "case alloc_ceiling/{kind:?}: parser requested {bytes} heap bytes (ceiling is 0)"
                );
            });
        }
    }
}

/// RED ORACLE (suspected production defect, kept red on purpose)
///
/// `parse_vector_snapshot_delta_threshold` accepts `"0"` verbatim (no
/// `.filter(|v| *v > 0)` unlike the two interner parsers). Its only
/// consumer, `VectorBackend::trigger_snapshot_check_impl`
/// (`crates/index/shamir-vector/src/vector_backend/maintenance.rs:859`)
/// compares `count < threshold` before attempting a single-flight
/// snapshot, so a stored threshold of `0` makes the comparison always
/// false (`count >= 0` always) and the background snapshot fires on
/// EVERY commit. Neither the parser's doc comment, the
/// `VECTOR_SNAPSHOT_DELTA_THRESHOLD` constant docs, nor the consumer
/// docs anywhere document zero as a meaningful "always snapshot"
/// setting. The natural expectation — mirroring the interner parsers
/// and the fallback policy — is that zero falls back to the
/// compiled-in `VECTOR_SNAPSHOT_DELTA_THRESHOLD` default.
#[test]
fn tun_hostile_2f88c1_zero_threshold_should_fall_back_to_default() {
    // The red oracle also runs under the 2 s / 32 MiB watchdog worker
    // like every other case; the assertion below is expected to fail
    // until the production defect is fixed.
    run_in_watchdog("red_oracle_zero_threshold", "0", || {
        let got = parse_vector_snapshot_delta_threshold(Some("0"));
        assert_eq!(
            got, VECTOR_SNAPSHOT_DELTA_THRESHOLD,
            "RED ORACLE: threshold 0 is accepted verbatim and disables the \
             `count < threshold` guard (snapshot on every commit); expected \
             fallback to VECTOR_SNAPSHOT_DELTA_THRESHOLD"
        );
    });
}
