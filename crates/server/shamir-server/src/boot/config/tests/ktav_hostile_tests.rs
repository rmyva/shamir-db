//! Hostile-input tests for untrusted `.ktav` server-config bytes
//! (inventory row `server src/boot/config.rs:454 Config::from_file`).
//!
//! Seeds come only from the crate's shipped fixtures
//! (`deploy/server.example.ktav`, `deploy/server.small.example.ktav`),
//! included verbatim; every mutation is derived from those bytes.
//!
//! Allocation (property 6): the lib test binary has no
//! `#[global_allocator]` (the crate's only ones are `src/main.rs:23`
//! and `benches/`), and adding a second is out of scope, so the
//! allocation oracle is the documented-cap form: `ktav::from_str`
//! pre-sizes its bump arena strictly from the input length
//! (`len / 4 * 24 + 4096`, ktav 0.8 `src/lib.rs:190-192`), so requested
//! bytes are bounded by the input, never by a declared length.
//! `Config::from_file` itself has NO project file-byte cap at load
//! (the inventory finding); every hostile file here stays under 32 KiB.
//!
//! Watchdog: each case runs on a 32 MiB-stack worker with a 30 s
//! deadline. A CPU loop that never awaits cannot be preempted by it —
//! expiry fails the test with the case name, but the worker leaks.

use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

use crate::config::{Config, ConfigError};

const EXAMPLE: &str = include_str!("../../../../../../../deploy/server.example.ktav");
const SMALL: &str = include_str!("../../../../../../../deploy/server.small.example.ktav");

const STACK: usize = 32 * 1024 * 1024;
const LIMIT: Duration = Duration::from_secs(30);
const HEX_HEAD: usize = 128;
const BOMB_DEPTH: usize = 10_000;
const BOMB_DEPTH_MAX: usize = 100_000;

/// Test-only xorshift64 PRNG, fixed seed (reproducible corpus).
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
}

fn hex_head(input: &[u8]) -> String {
    input
        .iter()
        .take(HEX_HEAD)
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn fail(name: &str, offset: usize, byte: u8, input: &[u8]) -> ! {
    panic!(
        "case {name}: offset {offset} byte {byte:#04x} input[hex,<=128]: {}",
        hex_head(input)
    );
}

/// Runs `f` on a big-stack worker; a 30 s deadline or a worker panic
/// fails with the case name and the input hex.
fn guarded<F, R>(name: &str, input: &[u8], f: F) -> R
where
    F: FnOnce() -> R + Send + 'static,
    R: Send + 'static,
{
    let (tx, rx) = mpsc::channel();
    let worker = std::thread::Builder::new()
        .name("ktav-config-hostile".into())
        .stack_size(STACK)
        .spawn(move || {
            let result = f();
            let _ = tx.send(result);
        })
        .expect("spawn decode worker");
    match rx.recv_timeout(LIMIT) {
        Ok(result) => {
            let _ = worker;
            result
        }
        Err(_) => {
            // Deadline expiry or worker panic: a CPU loop that never
            // awaits cannot be preempted, so the worker may leak here.
            fail(name, usize::MAX, 0, input)
        }
    }
}

fn temp_path(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("shamir-ktav-fuzz-{tag}.ktav"))
}

fn write_temp(tag: &str, bytes: &[u8]) -> PathBuf {
    let path = temp_path(tag);
    std::fs::write(&path, bytes).expect("write hostile fixture");
    path
}

/// True when the byte offset at `offset` belongs to a comment line
/// (ktav spec §3.4: a comment is a whole line; §5.9.2: comments are
/// never emitted, so a mutation there is documented-ignored).
fn in_comment_or_blank(text: &str, offset: usize) -> bool {
    let mut seen = 0usize;
    for line in text.lines() {
        let end = seen + line.len();
        if offset <= end {
            let trimmed = line.trim_start();
            return trimmed.is_empty() || trimmed.starts_with("##");
        }
        seen = end + 1;
    }
    true
}

/// Candidate replacement offsets: non-comment, non-whitespace bytes of
/// `text`, taken every `stride` bytes.
fn candidate_offsets(text: &str, stride: usize) -> Vec<usize> {
    let mut out = Vec::new();
    for (offset, ch) in text.char_indices() {
        if ch.is_whitespace() || in_comment_or_blank(text, offset) {
            continue;
        }
        if out.is_empty() || offset - out[out.len() - 1] >= stride {
            out.push(offset);
        }
    }
    out
}

fn parse_outcome(tag: &str, bytes: &[u8]) -> Result<Config, ConfigError> {
    let path = write_temp(tag, bytes);
    Config::from_file(&path)
}

fn is_typed_refusal(error: &ConfigError) -> bool {
    matches!(error, ConfigError::Parse(_) | ConfigError::Validation(_))
}

/// Accepted-seed control: the shipped fixture parses and validates, the
/// decoded `data_dir` equals the producer line, and a second decode is
/// identical (no hidden state advance).
#[test]
fn accepted_seed_control_decodes_stably() {
    let absent = Config::from_file(&temp_path("seed-missing"));
    assert!(matches!(absent, Err(ConfigError::Parse(_))));
    let path = write_temp("seed", EXAMPLE.as_bytes());
    let cfg = Config::from_file(&path).expect("fixture must parse");
    cfg.validate().expect("fixture must validate");
    let expected = EXAMPLE
        .lines()
        .find_map(|l| l.strip_prefix("data_dir: "))
        .expect("producer carries data_dir");
    assert_eq!(cfg.data_dir.to_string_lossy(), expected);
    let again = Config::from_file(&path).expect("second decode");
    assert_eq!(again.data_dir, cfg.data_dir);
    let _ = std::fs::remove_file(&path);
}

/// `from_file` on a missing path and on non-UTF-8 bytes ends in the
/// documented typed `Parse` variant (config.rs:455-459 flattens every
/// ktav error, including io/UTF-8, into `Parse`; `Io` is reserved for
/// later local io).
#[test]
fn missing_file_and_non_utf8_are_typed_parse_refusals() {
    let missing = Config::from_file(&temp_path("no-such-file"));
    assert!(matches!(missing, Err(ConfigError::Parse(_))));
    let bytes: &[u8] = b"data_dir: \xff\xfe\n";
    let path = write_temp("badutf8", bytes);
    let err = Config::from_file(&path).expect_err("non-UTF-8 must refuse");
    assert!(matches!(err, ConfigError::Parse(_)));
    let _ = std::fs::remove_file(&path);
}

/// The empty document (and the empty file) refuses with a typed error.
#[test]
fn empty_input_is_typed_refusal() {
    let bytes: &[u8] = b"";
    let outcome = guarded("empty", bytes, move || parse_outcome("empty", bytes));
    assert!(is_typed_refusal(
        outcome
            .as_ref()
            .err()
            .unwrap_or_else(|| panic!("must refuse"))
    ));
}

/// Every proper prefix of the producer's first content line refuses
/// (truncated document), each under the watchdog.
#[test]
fn every_proper_prefix_of_seed_header_refuses() {
    let start = SMALL
        .find("data_dir: ")
        .expect("producer carries data_dir line");
    let end = start + SMALL[start..].find('\n').expect("data_dir line terminated");
    let header = &SMALL[start..=end];
    let bytes = header.as_bytes();
    for cut in 0..bytes.len() {
        let prefix = &bytes[..cut];
        let tag = format!("prefix-{cut}");
        let case = tag.clone();
        let outcome = guarded(&tag, prefix, move || parse_outcome(&case, prefix));
        assert!(
            is_typed_refusal(
                outcome
                    .as_ref()
                    .err()
                    .unwrap_or_else(|| panic!("prefix must refuse"))
            ),
            "prefix cut {cut}"
        );
    }
    // Control: the complete shipped document decodes (the header line alone
    // is not a complete config, so it cannot be the control).
    let full = EXAMPLE.as_bytes();
    let outcome = guarded("prefix-full", full, move || {
        parse_outcome("prefix-full", full)
    });
    assert!(outcome.is_ok(), "complete producer document must decode");
}

/// Single-byte replacements (00, 7f, 80, ff) at every stride-512
/// non-comment offset: typed refusal OR a decoded value that differs
/// from the seed (a byte that decodes equal was ignored — a finding).
#[test]
fn replacement_matrix_refuses_or_changes_value() {
    let seed = ktav::parse(EXAMPLE).expect("control value");
    let offsets = candidate_offsets(EXAMPLE, 512);
    assert!(offsets.len() >= 8, "producer too small for stride");
    for offset in offsets {
        for byte in [0x00u8, 0x7f, 0x80, 0xff] {
            if EXAMPLE.as_bytes()[offset] == byte {
                continue; // flip changed nothing: skip
            }
            let mut bytes = EXAMPLE.as_bytes().to_vec();
            let name = format!("replace-{offset}-{byte:#04x}");
            bytes[offset] = byte;
            let moved = bytes.clone();
            let snapshot = moved.clone();
            let case = name.clone();
            let outcome = guarded(&name, &snapshot, move || parse_outcome(&case, &moved));
            match outcome {
                Err(err) => assert!(is_typed_refusal(&err)),
                Ok(cfg) => {
                    let text = std::str::from_utf8(&bytes).expect("Ok decode implies UTF-8");
                    let value = ktav::parse(text).expect("Ok config implies value");
                    assert_ne!(value, seed, "byte at {offset} was ignored (case {name})");
                    assert!(matches!(
                        cfg.validate(),
                        Ok(()) | Err(ConfigError::Validation(_))
                    ));
                }
            }
        }
    }
}

/// Pseudo-random single-byte replacements over the small fixture:
/// same refusal-or-difference oracle, deterministic xorshift corpus.
#[test]
fn random_replacements_refuse_or_change_value() {
    let seed_value = ktav::parse(SMALL).expect("control value");
    let offsets = candidate_offsets(SMALL, 1);
    let mut rng = Xorshift(0x1234_5678_9abc_def0);
    for case in 0..24 {
        let offset = offsets[(rng.next() as usize) % offsets.len()];
        let byte = [0x00u8, 0x7f, 0x80, 0xff][(rng.next() % 4) as usize];
        if SMALL.as_bytes()[offset] == byte {
            continue;
        }
        let mut bytes = SMALL.as_bytes().to_vec();
        bytes[offset] = byte;
        let name = format!("random-{case}");
        let moved = bytes.clone();
        let snapshot = moved.clone();
        let case = name.clone();
        let outcome = guarded(&name, &snapshot, move || parse_outcome(&case, &moved));
        match outcome {
            Err(err) => assert!(is_typed_refusal(&err)),
            Ok(cfg) => {
                let text = std::str::from_utf8(&bytes).expect("Ok implies UTF-8");
                let value = ktav::parse(text).expect("Ok config implies value");
                assert_ne!(value, seed_value, "byte at {offset} ignored ({name})");
                assert!(matches!(
                    cfg.validate(),
                    Ok(()) | Err(ConfigError::Validation(_))
                ));
            }
        }
    }
}

/// Inflated scalar fields rewritten from the producer lines: value
/// overflow refuses at parse (`Parse`), in-range values that violate
/// the floors refuse at validate (`Validation` naming the field).
#[test]
fn inflated_scalars_end_in_typed_refusals() {
    let cases: &[(&str, &str, bool)] = &[
        (
            "memory_kb: 131072",
            "memory_kb: 99999999999999999999",
            false,
        ),
        ("memory_kb: 131072", "memory_kb: 4294967296", false),
        (
            "argon2_concurrent_max: 6",
            "argon2_concurrent_max: 4294967295",
            true,
        ),
    ];
    for (idx, (from, to, valid_parse)) in cases.iter().enumerate() {
        assert!(EXAMPLE.contains(from), "producer lacks {}", from);
        // Textual: the overflowing number text is the subject, `ktav::edit` refuses it.
        let bytes = EXAMPLE.replace(from, to);
        let moved = bytes.clone().into_bytes();
        let snapshot = moved.clone();
        let name = format!("inflated-{idx}");
        let case = name.clone();
        let outcome = guarded(&name, &snapshot, move || parse_outcome(&case, &moved));
        match outcome {
            Err(ConfigError::Parse(_)) => assert!(!valid_parse),
            Err(ConfigError::Validation(msg)) => {
                let field = from.split(':').next().expect("field name");
                assert!(msg.contains(field), "validation must name {field}");
            }
            Err(ConfigError::Io(_)) => panic!("io variant leaked into load"),
            Ok(cfg) => {
                assert!(*valid_parse, "case {name}: overflow accepted at parse");
                let field = from.split(':').next().expect("field name");
                match cfg.validate() {
                    Err(ConfigError::Validation(msg)) => {
                        assert!(msg.contains(field), "validation must name {field}")
                    }
                    other => panic!(
                        "case {name}: floor violation accepted (validate ok: {})",
                        other.is_ok()
                    ),
                }
            }
        }
    }
}

/// Trailing bytes appended to a complete document refuse (unknown
/// top-level key under `deny_unknown_fields`, structural garbage), and
/// the unmutated producer is the valid control on the same instance.
#[test]
fn trailing_bytes_refuse_with_valid_control() {
    let control = guarded("trail-control", EXAMPLE.as_bytes(), move || {
        parse_outcome("trail-control", EXAMPLE.as_bytes())
    });
    assert!(control.is_ok() && control.unwrap().validate().is_ok());
    let mut bytes = EXAMPLE.as_bytes().to_vec();
    bytes.extend_from_slice(b"\nunknown_trailing_key: 1\n");
    let name = "trail-unknown";
    let moved = bytes.clone();
    let snapshot = moved.clone();
    let outcome = guarded(name, &snapshot, move || parse_outcome(name, &moved));
    assert!(is_typed_refusal(
        outcome
            .as_ref()
            .err()
            .unwrap_or_else(|| panic!("must refuse"))
    ));
    let mut bytes = EXAMPLE.as_bytes().to_vec();
    bytes.extend_from_slice(b"\n]]]\n");
    let name = "trail-brackets";
    let moved = bytes.clone();
    let snapshot = moved.clone();
    let outcome = guarded(name, &snapshot, move || parse_outcome(name, &moved));
    assert!(is_typed_refusal(
        outcome
            .as_ref()
            .err()
            .unwrap_or_else(|| panic!("must refuse"))
    ));
}

/// Nesting built by repetition (block objects) far beyond any schema
/// depth: `logging: { x: { x: ... } }`. Unknown keys inside the
/// logging block are skipped iteratively (ktav has no recursion in the
/// event path), so the documented outcome is a typed refusal or an Ok
/// whose unknown payload was skipped — the point is termination.
#[test]
fn deep_nesting_terminates() {
    for depth in [BOMB_DEPTH, BOMB_DEPTH_MAX] {
        let mut bomb = String::from("logging: {\n");
        for _ in 0..depth {
            bomb.push_str("x: {\n");
        }
        for _ in 0..depth {
            bomb.push_str("}\n");
        }
        bomb.push_str("}\n");
        let bytes = bomb.into_bytes();
        let name = format!("nesting-{depth}");
        let moved = bytes.clone();
        let snapshot = moved.clone();
        let case = name.clone();
        let outcome = guarded(&name, &snapshot, move || parse_outcome(&case, &moved));
        match outcome {
            Ok(_) => { /* documented: unknown keys skipped */ }
            Err(err) => assert!(is_typed_refusal(&err)),
        }
    }
}

/// A hostile refusal advances no state: the same hostile bytes decode
/// to the same typed refusal again, and the valid producer decodes
/// afterwards on the same path.
#[test]
fn refusal_is_pure_and_repeatable() {
    let mut bytes = EXAMPLE.as_bytes().to_vec();
    bytes.extend_from_slice(b"\nnope: 0\n");
    let name = "purity";
    let moved = bytes.clone();
    let snapshot = moved.clone();
    let first = guarded(name, &snapshot, move || parse_outcome(name, &moved));
    let moved = bytes.clone();
    let snapshot = moved.clone();
    let second = guarded(name, &snapshot, move || parse_outcome(name, &moved));
    assert!(is_typed_refusal(
        first.as_ref().err().unwrap_or_else(|| panic!("refuse"))
    ));
    assert_eq!(
        first.err().map(|e| e.to_string()),
        second.err().map(|e| e.to_string())
    );
    let path = write_temp("purity-ok", EXAMPLE.as_bytes());
    assert!(Config::from_file(&path).is_ok());
    let _ = std::fs::remove_file(&path);
}
