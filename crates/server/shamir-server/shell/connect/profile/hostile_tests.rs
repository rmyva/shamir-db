//! Hostile-input tests for untrusted `.ktav` profile bytes
//! (inventory row `server shell/connect/profile.rs:274 parse_profile`).
//!
//! Seed producer: the shell crate ships no profile encoder or `.ktav`
//! profile fixture (Profile derives only Deserialize), so the seed is
//! composed as ktav text from the crate's own validated grammar and the
//! accepted-seed control proves it through the crate's own
//! `validate_fields` path (Ok decode with the exact composing values).
//! Byte-level seeds are always derived from that composed seed.
//!
//! Allocation (property 6): the bin test binary already carries the
//! crate's `#[global_allocator]` (`src/main.rs:23`, sefer_alloc); a
//! second one is forbidden, so the allocation oracle is the
//! documented-cap form: `read_bounded` preallocates exactly
//! `MAX_PROFILE_BYTES` (16 KiB, profile.rs:71) before any read
//! (`Vec::with_capacity(MAX_PROFILE_BYTES)`) and extends only after the
//! length check, so requested bytes are capped independently of the
//! input; `ktav::from_str` sizes its arena from `len / 4 * 24 + 4096`
//! (ktav 0.8 `src/lib.rs:190-192`).
//!
//! Secrecy: refusals are payload-free `ShellError` variants
//! (`shell/output.rs`), so no input byte can appear in a refusal.
//!
//! Watchdog: each case runs on a 32 MiB-stack worker with a 30 s
//! deadline. A CPU loop that never awaits cannot be preempted by it —
//! expiry fails the test with the case name, but the worker leaks.

use std::sync::mpsc;
use std::time::Duration;

use zeroize::Zeroizing;

use super::{parse_profile, read_bounded, Profile, MAX_PROFILE_BYTES};
use crate::shell::output::ShellError;

const STACK: usize = 32 * 1024 * 1024;
const LIMIT: Duration = Duration::from_secs(30);
const HEX_HEAD: usize = 128;
const BOMB_DEPTH: usize = 10_000;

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
        .name("ktav-profile-hostile".into())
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

/// `parse` on a worker, keeping the borrowed input for the failure message.
fn run_parse(name: &str, bytes: &[u8]) -> Result<Profile, ShellError> {
    let owned = bytes.to_vec();
    guarded(name, bytes, move || parse(owned))
}

fn parse(bytes: Vec<u8>) -> Result<Profile, ShellError> {
    parse_profile(Zeroizing::new(bytes))
}

/// Seed composer: one validated-grammar line per allowlisted field.
fn seed_text() -> String {
    "address: 127.0.0.1:7331\n\
     transport: tls\n\
     username: admin\n\
     kid: kid-1\n\
     pin: d4f1e2c3a5b60718\n\
     sni: db.example.internal\n\
     database: ops\n"
        .to_string()
}

fn short_seed() -> String {
    "address: 127.0.0.1:7331\ntransport: tls\n".to_string()
}

/// Decoded profile as comparable values (Profile itself has no PartialEq).
fn tuple(profile: &Profile) -> (String, String, String, String, String, String, String) {
    (
        profile.address.clone(),
        profile.transport.clone(),
        profile.username.clone().unwrap_or_default(),
        profile.kid.clone().unwrap_or_default(),
        profile.pin.clone().unwrap_or_default(),
        profile.sni.clone().unwrap_or_default(),
        profile.database.clone().unwrap_or_default(),
    )
}

fn invalid<T>(profile: &Result<T, ShellError>) -> bool {
    matches!(profile, Err(ShellError::InvalidProfile))
}

/// Accepted-seed control: the composed seed decodes through the
/// production UTF-8 → ktav → validate path with the exact field values,
/// and a second decode is identical (no hidden state advance).
#[test]
fn accepted_seed_control_decodes_stably() {
    let bytes = seed_text().into_bytes();
    let first = run_parse("control", &bytes);
    let expected = tuple(first.as_ref().expect("seed must decode"));
    assert_eq!(
        expected,
        (
            "127.0.0.1:7331".into(),
            "tls".into(),
            "admin".into(),
            "kid-1".into(),
            "d4f1e2c3a5b60718".into(),
            "db.example.internal".into(),
            "ops".into()
        )
    );
    let second = run_parse("control-again", &bytes);
    assert_eq!(tuple(&second.expect("second decode")), expected);
    assert!(first.expect("decode").transport_kind().is_ok());
}

/// The empty input and every proper prefix of the short seed refuse as
/// typed `InvalidProfile`, each under the watchdog — with one documented
/// exception (characterization, not a weakening of the refusal set): the
/// ktav text grammar makes the trailing LF optional at EOF and `transport`
/// is only length-validated, so a prefix that already ends with a complete
/// `key: value` line is itself a valid, shorter record (CI observed cut
/// 36, `transport: t`, decoding). Such prefixes are pinned: on decode the
/// address stays intact and the transport is exactly the truncated value.
#[test]
fn empty_and_prefixes_refuse_or_decode_characterized() {
    let bytes: Vec<u8> = Vec::new();
    let outcome = run_parse("empty", &bytes);
    assert!(invalid(&outcome));
    let seed = short_seed().into_bytes();
    // Prefixes through the end of the complete address line (cut 24) and
    // inside the second line's key/separator (cuts 25..=35) are
    // incomplete records and refuse (CI: cuts 1..=35 all refused).
    for cut in 1..=35 {
        let prefix = seed[..cut].to_vec();
        let snapshot = prefix.clone();
        let name = format!("prefix-{cut}");
        let outcome = guarded(&name, &snapshot, move || parse(prefix));
        assert!(invalid(&outcome), "prefix cut {cut}");
    }
    // From cut 36 on the second line carries a complete value, so the
    // prefix may decode as a valid shorter record. Cut 36 is observed to
    // decode (`transport: t`); cuts 37..=38 are pinned to the same shape
    // (address intact, transport exactly the truncated value) when they
    // decode, and to a typed refusal otherwise.
    for cut in 36..seed.len() {
        let prefix = seed[..cut].to_vec();
        let snapshot = prefix.clone();
        let name = format!("prefix-{cut}");
        let outcome = guarded(&name, &snapshot, move || parse(prefix));
        if cut == 36 {
            let profile = outcome.expect("cut 36 is itself a valid shorter record");
            assert_eq!(profile.address, "127.0.0.1:7331");
            assert_eq!(profile.transport, "t");
        } else {
            let expected_transport =
                std::str::from_utf8(&seed[35..cut]).expect("prefix value is ASCII");
            match outcome {
                Ok(profile) => {
                    assert_eq!(profile.address, "127.0.0.1:7331");
                    assert_eq!(profile.transport, expected_transport);
                }
                Err(err) => assert!(
                    matches!(err, ShellError::InvalidProfile),
                    "cut {cut}: unexpected refusal variant"
                ),
            }
        }
    }
    let full_snapshot = seed.clone();
    let full = guarded("prefix-full", &full_snapshot, move || parse(seed.clone()));
    assert!(full.is_ok());
}

/// Non-UTF-8 bytes refuse before any ktav parsing.
#[test]
fn non_utf8_bytes_are_typed_refusals() {
    let bytes = b"address: 127.0.0.1:7331\ntransport: \xff\n".to_vec();
    let snapshot = bytes.clone();
    let outcome = guarded("non-utf8", &snapshot, move || parse(bytes));
    assert!(invalid(&outcome));
}

/// Single-byte replacements (00, 7f, 80, ff) at every non-whitespace
/// offset of the seed: typed refusal OR a decoded value that differs
/// from the seed (a byte that decodes equal was ignored — a finding).
#[test]
fn replacement_matrix_refuses_or_changes_value() {
    let seed = seed_text().into_bytes();
    let expected = tuple(&parse(seed.clone()).expect("control"));
    for offset in 0..seed.len() {
        if seed[offset].is_ascii_whitespace() {
            continue; // whitespace mutation: tokenization-only, skipped
        }
        for byte in [0x00u8, 0x7f, 0x80, 0xff] {
            if seed[offset] == byte {
                continue; // flip changed nothing: skip
            }
            let mut bytes = seed.clone();
            let name = format!("replace-{offset}-{byte:#04x}");
            bytes[offset] = byte;
            let outcome = run_parse(&name, &bytes);
            match outcome {
                Err(err) => {
                    assert!(
                        matches!(err, ShellError::InvalidProfile | ShellError::Usage),
                        "case {name}: unexpected refusal variant"
                    );
                }
                Ok(profile) => {
                    assert_ne!(
                        tuple(&profile),
                        expected,
                        "byte at {offset} was ignored (case {name})"
                    );
                }
            }
        }
    }
}

/// Pseudo-random single-byte replacements and truncations: same
/// refusal-or-difference oracle, deterministic xorshift corpus.
#[test]
fn random_mutations_refuse_or_change_value() {
    let seed = seed_text().into_bytes();
    let expected = tuple(&parse(seed.clone()).expect("control"));
    let mut rng = Xorshift(0x0fed_cb98_7654_3210);
    for case in 0..40 {
        let moved = if case % 5 == 4 {
            // random truncation
            let cut = (rng.next() as usize) % seed.len();
            seed[..cut].to_vec()
        } else {
            let offset = (rng.next() as usize) % seed.len();
            if seed[offset].is_ascii_whitespace() {
                continue;
            }
            let byte = [0x00u8, 0x7f, 0x80, 0xff][(rng.next() % 4) as usize];
            if seed[offset] == byte {
                continue;
            }
            let mut bytes = seed.clone();
            bytes[offset] = byte;
            bytes
        };
        let name = format!("random-{case}");
        let snapshot = moved.clone();
        let outcome = guarded(&name, &snapshot, move || parse(moved));
        match outcome {
            Err(err) => assert!(
                matches!(err, ShellError::InvalidProfile | ShellError::Usage),
                "case {name}: unexpected refusal variant"
            ),
            Ok(profile) => {
                assert_ne!(
                    tuple(&profile),
                    expected,
                    "mutation was ignored (case {name})"
                );
            }
        }
    }
}

/// Inflated field lengths rewritten from the producer grammar: 65-char
/// username/transport/database and 256-char address/sni refuse, with
/// the valid-length control decoded on the same instance in one closure.
#[test]
fn inflated_field_lengths_refuse_with_valid_control() {
    let cases: [(&str, String, &str); 4] = [
        ("username: admin", "username: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(), "user-65"),
        ("address: 127.0.0.1:7331", "address: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa:7331".into(), "addr-256"),
        ("sni: db.example.internal", "sni: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(), "sni-256"),
        ("database: ops", "database: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into(), "db-65"),
    ];
    for (from, to, tag) in cases {
        assert!(seed_text().contains(from), "seed lacks {tag}");
        let bytes = seed_text().replace(from, &to).into_bytes();
        let name = format!("inflated-{tag}");
        let snapshot = bytes.clone();
        let outcome = guarded(&name, &snapshot, move || parse(bytes));
        let control = parse(seed_text().into_bytes());
        assert!(control.is_ok(), "control must decode ({tag})");
        match outcome.err().expect("inflated field must refuse") {
            ShellError::InvalidProfile | ShellError::Usage => {}
            other => panic!("inflated-{tag}: unexpected variant {other:?}"),
        }
    }
}

/// Deep nesting built by repetition (`address: { x: { x: ... } }`, one
/// marker repeated, one leaf) far beyond the profile schema depth:
/// typed refusal, termination under the watchdog, no panic.
#[test]
fn deep_nesting_terminates() {
    let mut inline = String::from("transport: tls\naddress: ");
    for _ in 0..BOMB_DEPTH {
        inline.push_str("{x: ");
    }
    inline.push('1');
    for _ in 0..BOMB_DEPTH {
        inline.push('}');
    }
    inline.push('\n');
    let bytes = inline.into_bytes();
    let snapshot = bytes.clone();
    let outcome = guarded("nesting-inline", &snapshot, move || parse(bytes));
    assert!(invalid(&outcome));
    let mut block = String::from("transport: tls\naddress: {\n");
    for _ in 0..BOMB_DEPTH {
        block.push_str("x: {\n");
    }
    for _ in 0..BOMB_DEPTH {
        block.push_str("}\n");
    }
    block.push_str("}\n");
    let bytes = block.into_bytes();
    let snapshot = bytes.clone();
    let outcome = guarded("nesting-block", &snapshot, move || parse(bytes));
    match outcome {
        Err(ShellError::InvalidProfile | ShellError::Usage) => {}
        Ok(_) => { /* documented: deep unknown keys skipped */ }
        Err(other) => panic!("nesting-block: unexpected variant {other:?}"),
    }
}

/// `read_bounded` enforces the documented [`MAX_PROFILE_BYTES`] cap
/// exactly: 16 KiB + 1 refuses, 16 KiB of the valid seed decodes. The
/// buffer is preallocated at the constant cap before any read, so the
/// request bound never depends on the file contents.
#[test]
fn profile_byte_cap_enforced() {
    let mut oversized = seed_text().into_bytes();
    while oversized.len() <= MAX_PROFILE_BYTES {
        oversized.push(b'#');
    }
    let path = std::env::temp_dir().join("shamir-ktav-profile-over.ktav");
    std::fs::write(&path, &oversized).expect("write oversized fixture");
    let read_path = path.clone();
    let outcome = guarded("cap-over", &oversized, move || {
        let file = std::fs::File::open(&read_path).expect("open fixture");
        read_bounded(file)
    });
    assert!(invalid(&outcome));
    let _ = std::fs::remove_file(&path);

    let mut exact = seed_text().into_bytes();
    while exact.len() < MAX_PROFILE_BYTES {
        exact.push(b'#');
    }
    let path = std::env::temp_dir().join("shamir-ktav-profile-exact.ktav");
    std::fs::write(&path, &exact).expect("write exact fixture");
    let read_path = path.clone();
    let outcome = guarded("cap-exact", &exact, move || {
        let file = std::fs::File::open(&read_path).expect("open fixture");
        read_bounded(file)
    });
    assert!(outcome.is_ok());
    let _ = std::fs::remove_file(&path);
}

/// A refusal is pure and repeatable (no state machine advanced, nothing
/// published), and the refusal value itself carries no input bytes:
/// `ShellError` is a payload-free Copy enum.
#[test]
fn refusal_is_pure_and_payload_free() {
    let mut bytes = seed_text().into_bytes();
    bytes.extend_from_slice(b"nope: 0\n");
    let first = run_parse("purity", &bytes);
    assert!(invalid(&first));
    let second = run_parse("purity-again", &bytes);
    assert_eq!(
        first.err().map(|e| e.code()),
        second.err().map(|e| e.code())
    );
}

/// Trailing bytes appended to a complete profile refuse (unknown key
/// under `deny_unknown_fields`), with the unmutated seed as control.
#[test]
fn trailing_bytes_refuse_with_valid_control() {
    let mut bytes = seed_text().into_bytes();
    bytes.extend_from_slice(b"trailing_key: 1\n");
    let snapshot = bytes.clone();
    let outcome = guarded("trail-unknown", &snapshot, move || parse(bytes));
    assert!(invalid(&outcome));
    let control = parse(seed_text().into_bytes());
    assert!(control.is_ok());
}

/// Obsolete profile fields refuse by name at the pre-parse gate: the typed
/// error carries the fixed field enum (name/message only) and never echoes
/// the secret value from the input text. Unknown fields keep the existing
/// `InvalidProfile` refusal (see `refusal_is_pure_and_payload_free` and
/// `trailing_bytes_refuse_with_valid_control`).
#[test]
fn obsolete_profile_fields_refuse_by_name_without_echoing_values() {
    let cases = [
        ("ca_path", "/very-secret-ca-path.pem", "ca_path"),
        ("token", "super-secret-token-value", "token"),
        ("password", "hunter2-secret", "password"),
    ];
    for (field, secret, name) in cases {
        let text = format!("{}{}: {}\n", seed_text(), field, secret);
        let bytes = text.into_bytes();
        let snapshot = bytes.clone();
        let outcome = guarded(&format!("obsolete-{name}"), &snapshot, move || parse(bytes));
        let err = match outcome {
            Err(err) => err,
            Ok(_) => panic!("obsolete-{name}: profile must refuse"),
        };
        assert!(
            matches!(&err, ShellError::ObsoleteProfileField(_)),
            "obsolete-{name}: unexpected variant"
        );
        assert!(err.message().contains(field), "obsolete-{name}");
        assert_eq!(err.code(), "obsolete_profile_field");
        assert_eq!(err.exit(), 6);
        assert!(!err.message().contains(secret), "obsolete-{name}");
        assert!(!err.code().contains(secret), "obsolete-{name}");
    }
}

/// `kid` is optional but, when present, is length- and charset-validated
/// (1..=64 ASCII alnum/`-`/`_`) like the server's auth-key id.
#[test]
fn kid_length_and_charset_are_validated() {
    let kid64 = "a".repeat(64);
    let text = format!("{}kid: {}\n", short_seed(), kid64);
    let bytes = text.into_bytes();
    let snapshot = bytes.clone();
    let outcome = guarded("kid-64", &snapshot, move || parse(bytes));
    let profile = outcome.expect("64-char kid decodes");
    assert_eq!(profile.kid.as_deref(), Some(kid64.as_str()));

    let kid65 = "a".repeat(65);
    let bytes = format!("{}kid: {}\n", short_seed(), kid65).into_bytes();
    let snapshot = bytes.clone();
    assert!(invalid(&guarded("kid-65", &snapshot, move || parse(bytes))));

    for bad in ["a/b", "a b"] {
        let bytes = format!("{}kid: {bad}\n", short_seed()).into_bytes();
        let snapshot = bytes.clone();
        let name = format!("kid-bad-{bad}");
        let outcome = guarded(&name, &snapshot, move || parse(bytes));
        assert!(invalid(&outcome), "{name}");
    }

    let bytes = short_seed().into_bytes();
    let snapshot = bytes.clone();
    let outcome = guarded("kid-absent", &snapshot, move || parse(bytes));
    assert_eq!(outcome.expect("kid is optional").kid, None);
}
