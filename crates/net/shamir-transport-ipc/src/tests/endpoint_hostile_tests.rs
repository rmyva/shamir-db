//! Hostile-input tests for `validate_endpoint` (`src/endpoint.rs`).
//!
//! Every validator case executes on a dedicated worker thread under a
//! 30-second watchdog. The watchdog can *detect* a stuck worker but cannot
//! *preempt* a CPU loop that never awaits; it only fails the test after the
//! timeout expires.
//!
//! Scope notes: `validate_endpoint` is a `&str -> io::Result<()>` validator —
//! codec-style round-trip, declared-length decoding, raw non-UTF-8 validator
//! input, and parser-allocation requirements do not apply. Inputs mutated to
//! invalid UTF-8 are asserted via `String::from_utf8` and never reach the
//! validator. The crate has no `#[global_allocator]`; the validator performs
//! no input-sized production allocation (caps at endpoint.rs:40 and
//! endpoint.rs:73) and uses fixed-size error messages, so oversized inputs
//! are refused without echoing the value into the error.

use std::any::Any;
use std::io;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc;
use std::time::Duration;

use crate::validate_endpoint;

const WATCHDOG: Duration = Duration::from_secs(30);
const DIAG_HEAD: usize = 128;
const ONE_MIB: usize = 1024 * 1024;

/// Fixed-seed xorshift generator (std-only) for the deterministic corpus.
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

    fn bounded(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }
}

/// Deterministic modest corpus of valid ASCII strings.
fn ascii_corpus() -> Vec<String> {
    const ALPHABET: &[u8] = b"abcXYZ/._-0189";
    let mut rng = Xorshift(0x2545_F491_4F6C_DD1D);
    (0..64)
        .map(|_| {
            let len = 1 + rng.bounded(24) as usize;
            (0..len)
                .map(|_| ALPHABET[rng.bounded(ALPHABET.len() as u64) as usize] as char)
                .collect::<String>()
        })
        .collect()
}

/// Hex of the first 128 *raw* bytes (works for invalid-UTF-8 mutants too).
fn hex_bytes(bytes: &[u8]) -> String {
    bytes
        .iter()
        .take(DIAG_HEAD)
        .map(|byte| format!("{byte:02x}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn hex_head(input: &str) -> String {
    hex_bytes(input.as_bytes())
}

fn panic_message(payload: &(dyn Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_string()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "opaque panic payload".to_string()
    }
}

/// Run a validator case on a worker thread (32 MiB stack) under a 30-second
/// watchdog. `input` is the original or mutated raw input bytes, echoed in
/// bounded hex on every failure. Worker panics are caught in the thread and
/// sent back as a failure result; a channel disconnect means the worker
/// thread itself died; only a real `recv_timeout` expiry is a watchdog hit.
fn run_guarded(case: String, input: Vec<u8>, body: impl FnOnce() + Send + 'static) {
    let (result_tx, result_rx) = mpsc::channel::<Result<(), String>>();
    let worker_case = case.clone();
    let worker = std::thread::Builder::new()
        .name("validate-endpoint-hostile".to_string())
        .stack_size(32 * 1024 * 1024)
        .spawn(move || {
            let outcome = match catch_unwind(AssertUnwindSafe(body)) {
                Ok(()) => Ok(()),
                Err(payload) => Err(format!("worker panicked: {}", panic_message(&payload))),
            };
            let _ = result_tx.send(outcome);
        })
        .expect("spawn validator worker thread");
    let diagnostic = format!("case `{worker_case}` [input head: {}]", hex_bytes(&input));
    match result_rx.recv_timeout(WATCHDOG) {
        Ok(Ok(())) => {}
        Ok(Err(message)) => panic!("{diagnostic}: {message}"),
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            panic!("{diagnostic}: worker thread died before reporting a result")
        }
        Err(mpsc::RecvTimeoutError::Timeout) => panic!(
            "{diagnostic}: watchdog expired after 30s (a watchdog can detect but \
             cannot preempt a CPU loop that never awaits)"
        ),
    }
    worker.join().expect("worker thread exited cleanly");
}

/// Assert a refusal is `ErrorKind::InvalidInput`, with a bounded input-hex
/// diagnostic (hex is capped at 128 bytes by `hex_head`, never echoing a
/// 1 MiB input in full).
fn assert_invalid(error: &io::Error, case: &str, input: &str) {
    assert_eq!(
        error.kind(),
        io::ErrorKind::InvalidInput,
        "case `{case}`: expected ErrorKind::InvalidInput, got {:?} ({error}) [input head: {}]",
        error.kind(),
        hex_head(input),
    );
}

/// Assert a validator result is `Ok`, inspecting the result exactly once so
/// the error value is not consumed twice, with kind/text diagnostics.
fn assert_accepted(result: io::Result<()>, case: &str, input: &str) {
    if let Err(error) = result {
        panic!(
            "case `{case}`: expected acceptance, got kind {:?} ({error}) [input head: {}]",
            error.kind(),
            hex_head(input),
        );
    }
}

/// Replacement bytes for the mutation matrix. `ff`/`80` are not valid as
/// standalone UTF-8; `00` (NUL) and `7f` (DEL) are valid UTF-8 characters.
const REPLACEMENTS: [u8; 4] = [0x00, 0x7f, 0xff, 0x80];

fn replacement_is_utf8(byte: u8) -> bool {
    byte == 0x00 || byte == 0x7f
}

// ---------------------------------------------------------------------------
// Unix: absolute-path validator with SUN_PATH_LEN byte cap
// ---------------------------------------------------------------------------

#[cfg(unix)]
fn unix_limit() -> usize {
    if cfg!(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    )) {
        104
    } else {
        108
    }
}

#[cfg(unix)]
fn unix_seed() -> String {
    "/tmp/seed.sock".to_string()
}

#[cfg(unix)]
fn unix_control() -> String {
    "/tmp/control.sock".to_string()
}

/// Test-side mirror of the documented Unix rules, used only to compute the
/// expected outcome for generated corpus entries.
#[cfg(unix)]
fn unix_expected_ok(input: &str) -> bool {
    if !input.starts_with('/') || input.contains('\0') || input.len() >= unix_limit() {
        return false;
    }
    !input.split('/').any(|component| component == "..")
}

#[cfg(unix)]
fn unix_accept_case(case: &'static str, input: String) -> impl FnOnce() + Send + 'static {
    move || {
        assert_accepted(validate_endpoint(&input), case, &input);
        assert!(
            validate_endpoint(&input).is_ok(),
            "case `{case}`: revalidation must be stable [input head: {}]",
            hex_head(&input)
        );
    }
}

#[cfg(unix)]
fn unix_refusal_case(
    case: &'static str,
    input: String,
    wording: Option<&'static str>,
) -> impl FnOnce() + Send + 'static {
    let control = unix_control();
    move || {
        let error = match validate_endpoint(&input) {
            Ok(()) => panic!(
                "case `{case}`: expected refusal, got Ok [input head: {}]",
                hex_head(&input)
            ),
            Err(error) => error,
        };
        assert_invalid(&error, case, &input);
        if let Some(wording) = wording {
            assert!(
                error.to_string().contains(wording),
                "case `{case}`: error wording must mention `{wording}`: {error} [input head: {}]",
                hex_head(&input)
            );
        }
        // The validator is stateless; there is no stateful reservation or
        // publication to inspect, so prove the worker is still healthy by
        // running a valid control endpoint in the same closure.
        assert!(
            validate_endpoint(&control).is_ok(),
            "case `{case}`: control endpoint must be accepted on the same worker"
        );
    }
}

#[cfg(unix)]
fn unix_mutation_case(
    case: String,
    offset: usize,
    byte: u8,
    bytes: Vec<u8>,
) -> impl FnOnce() + Send + 'static {
    let control = unix_control();
    move || {
        let diagnostic = format!("case `{case}` offset {offset} byte {byte:#04x}");
        if replacement_is_utf8(byte) {
            let input = String::from_utf8(bytes).expect("replacement must be valid UTF-8");
            // Compute the expectation from the test-side rule mirror: a
            // `7f` (DEL) replacement at the leading `/` makes the path
            // relative, so acceptance is not unconditional.
            let expected = unix_expected_ok(&input);
            let result = validate_endpoint(&input);
            assert_eq!(
                result.is_ok(),
                expected,
                "{diagnostic}: outcome must match the documented rules [input head: {}]",
                hex_head(&input)
            );
            match result {
                Ok(()) => assert!(
                    validate_endpoint(&input).is_ok(),
                    "{diagnostic}: revalidation must be stable [input head: {}]",
                    hex_head(&input)
                ),
                Err(error) => assert_invalid(&error, &case, &input),
            }
        } else {
            // Standalone `ff`/`80` cannot reach this `&str` API: the value is
            // not valid UTF-8, so assert the decode refusal instead of
            // calling the validator.
            let input_head = hex_bytes(&bytes);
            assert!(
                String::from_utf8(bytes).is_err(),
                "{diagnostic}: invalid UTF-8 must be refused by String::from_utf8 [input head: {input_head}]"
            );
        }
        assert!(
            validate_endpoint(&control).is_ok(),
            "{diagnostic}: control endpoint must be accepted on the same worker"
        );
    }
}

#[test]
#[cfg(unix)]
fn rv_transport_ipc_9c4e2a51_unix_hostile_endpoint_battery() {
    let seed = unix_seed();
    run_guarded(
        "seed-control".to_string(),
        seed.as_bytes().to_vec(),
        unix_accept_case("seed-control", seed),
    );

    let cases: Vec<(&'static str, String, bool, Option<&'static str>)> = vec![
        ("empty", String::new(), false, Some("absolute")),
        ("nul", "/tmp/a\0b".to_string(), false, Some("NUL")),
        (
            "parent",
            "/tmp/../seed".to_string(),
            false,
            Some("parent-directory"),
        ),
        ("relative", "tmp/seed".to_string(), false, Some("absolute")),
        (
            "leading-whitespace",
            " /tmp/seed".to_string(),
            false,
            Some("absolute"),
        ),
        // Accepted by the current code: absolute, no ParentDir component,
        // no NUL, short enough. separators are not refused.
        ("trailing-separator", "/tmp/seed/".to_string(), true, None),
        ("repeated-separators", "//tmp//seed".to_string(), true, None),
        ("trailing-whitespace", "/tmp/seed ".to_string(), true, None),
        ("non-ascii", "/tmp/ünï✓".to_string(), true, None),
    ];
    for (name, input, accept, wording) in cases {
        if accept {
            run_guarded(
                name.to_string(),
                input.as_bytes().to_vec(),
                unix_accept_case(name, input),
            );
        } else {
            run_guarded(
                name.to_string(),
                input.as_bytes().to_vec(),
                unix_refusal_case(name, input, wording),
            );
        }
    }
}

#[test]
#[cfg(unix)]
fn rv_transport_ipc_9c4e2a51_unix_endpoint_byte_limits() {
    let max = unix_limit();
    let below = format!("/{}", "x".repeat(max - 2)); // total max - 1 bytes
    let at = format!("/{}", "x".repeat(max - 1)); // total exactly max bytes
    let above = format!("/{}", "x".repeat(max)); // total max + 1 bytes

    run_guarded(
        "limit-below".to_string(),
        below.as_bytes().to_vec(),
        unix_accept_case("limit-below", below),
    );
    run_guarded(
        "limit-at".to_string(),
        at.as_bytes().to_vec(),
        unix_refusal_case("limit-at", at, Some("SUN_PATH_LEN")),
    );
    run_guarded(
        "limit-above".to_string(),
        above.as_bytes().to_vec(),
        unix_refusal_case("limit-above", above, Some("SUN_PATH_LEN")),
    );
}

#[test]
#[cfg(unix)]
fn rv_transport_ipc_9c4e2a51_unix_endpoint_oversize_input() {
    let input = format!("/{}", "a".repeat(ONE_MIB));
    run_guarded(
        "one-mib".to_string(),
        input.as_bytes().to_vec(),
        move || {
            let head = hex_head(&input);
            let error = match validate_endpoint(&input) {
                Ok(()) => panic!(
                    "case `one-mib`: 1 MiB endpoint must be refused by the byte limit \
                 [input head: {head}]"
                ),
                Err(error) => error,
            };
            assert_invalid(&error, "one-mib", &input);
            let message = error.to_string();
            assert!(
                message.contains("SUN_PATH_LEN"),
                "limit wording must be present: {message} [input head: {head}]"
            );
            assert!(
                message.contains(&unix_limit().to_string()),
                "byte limit number must be present: {message} [input head: {head}]"
            );
            assert!(
                message.len() < 256,
                "error must not embed the oversized input (len {}) [input head: {head}]",
                message.len()
            );
            let control = unix_control();
            assert!(
                validate_endpoint(&control).is_ok(),
                "control endpoint must be accepted on the same worker"
            );
        },
    );
}

#[test]
#[cfg(unix)]
fn rv_transport_ipc_9c4e2a51_unix_endpoint_byte_replacement_matrix() {
    let seed = unix_seed();
    for offset in 0..seed.len() {
        for &byte in &REPLACEMENTS {
            if seed.as_bytes()[offset] == byte {
                continue; // replacement does not change the byte
            }
            let mut bytes = seed.as_bytes().to_vec();
            bytes[offset] = byte;
            let case = format!("replace@{offset}/{byte:#04x}");
            run_guarded(
                case.clone(),
                bytes.clone(),
                unix_mutation_case(case, offset, byte, bytes),
            );
        }
    }
}

#[test]
#[cfg(unix)]
fn rv_transport_ipc_9c4e2a51_unix_endpoint_prefixes_of_seed() {
    let seed = unix_seed();
    for end in 0..seed.len() {
        let prefix = seed[..end].to_string();
        // Every non-empty prefix of an absolute seed path is itself an
        // absolute path without `..` or NUL and short enough; the empty
        // prefix is not absolute.
        let expected = !prefix.is_empty();
        let case = format!("prefix[..{end}]");
        if expected {
            run_guarded(
                case,
                prefix.as_bytes().to_vec(),
                unix_accept_case("prefix", prefix),
            );
        } else {
            run_guarded(
                case,
                prefix.as_bytes().to_vec(),
                unix_refusal_case("prefix-empty", prefix, Some("absolute")),
            );
        }
    }
}

#[test]
#[cfg(unix)]
fn rv_transport_ipc_9c4e2a51_unix_endpoint_generated_corpus() {
    for (index, fragment) in ascii_corpus().into_iter().enumerate() {
        let input = format!("/tmp/{fragment}");
        let expected = unix_expected_ok(&input);
        let case = format!("corpus[{index}]");
        run_guarded(case.clone(), input.as_bytes().to_vec(), move || {
            let first = validate_endpoint(&input);
            let second = validate_endpoint(&input);
            assert_eq!(
                first.is_ok(),
                expected,
                "case `{case}`: outcome must match the documented rules [head: {}]",
                hex_head(&input)
            );
            assert_eq!(
                first.is_ok(),
                second.is_ok(),
                "case `{case}`: revalidation must be stable"
            );
            if let Err(error) = first {
                assert_invalid(&error, &case, &input);
                let control = unix_control();
                assert!(
                    validate_endpoint(&control).is_ok(),
                    "case `{case}`: control endpoint must be accepted on the same worker"
                );
            }
        });
    }
}

// ---------------------------------------------------------------------------
// Windows: \\.\pipe\ prefix validator with 256 UTF-16 unit cap
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn windows_prefix() -> &'static str {
    r"\\.\pipe\"
}

#[cfg(windows)]
fn windows_seed() -> String {
    format!(r"\\.\pipe\{}", "seed.sock")
}

#[cfg(windows)]
fn windows_control() -> String {
    format!(r"\\.\pipe\{}", "control.sock")
}

/// Test-side mirror of the documented Windows rules, used only to compute the
/// expected outcome for generated corpus entries.
#[cfg(windows)]
fn windows_expected_ok(input: &str) -> bool {
    let prefix = windows_prefix();
    if !input.starts_with(prefix) {
        return false;
    }
    let rest = &input[prefix.len()..];
    if rest.is_empty() || rest.contains('\\') || input.contains('\0') {
        return false;
    }
    input.encode_utf16().count() <= 256
}

#[cfg(windows)]
fn windows_accept_case(case: &'static str, input: String) -> impl FnOnce() + Send + 'static {
    move || {
        assert_accepted(validate_endpoint(&input), case, &input);
        assert!(
            validate_endpoint(&input).is_ok(),
            "case `{case}`: revalidation must be stable [input head: {}]",
            hex_head(&input)
        );
    }
}

#[cfg(windows)]
fn windows_refusal_case(
    case: &'static str,
    input: String,
    wording: Option<&'static str>,
) -> impl FnOnce() + Send + 'static {
    let control = windows_control();
    move || {
        let error = match validate_endpoint(&input) {
            Ok(()) => panic!(
                "case `{case}`: expected refusal, got Ok [input head: {}]",
                hex_head(&input)
            ),
            Err(error) => error,
        };
        assert_invalid(&error, case, &input);
        if let Some(wording) = wording {
            assert!(
                error.to_string().contains(wording),
                "case `{case}`: error wording must mention `{wording}`: {error} [input head: {}]",
                hex_head(&input)
            );
        }
        // Stateless validator: prove the worker is still healthy with a valid
        // control endpoint on the same worker; no stateful reservation or
        // publication exists to inspect.
        assert!(
            validate_endpoint(&control).is_ok(),
            "case `{case}`: control endpoint must be accepted on the same worker"
        );
    }
}

#[cfg(windows)]
fn windows_mutation_case(
    case: String,
    offset: usize,
    byte: u8,
    bytes: Vec<u8>,
) -> impl FnOnce() + Send + 'static {
    let control = windows_control();
    move || {
        let diagnostic = format!("case `{case}` offset {offset} byte {byte:#04x}");
        if replacement_is_utf8(byte) {
            let input = String::from_utf8(bytes).expect("replacement must be valid UTF-8");
            // Compute the expectation from the test-side rule mirror: a
            // replacement inside the pipe prefix invalidates the prefix, so
            // acceptance is not unconditional.
            let expected = windows_expected_ok(&input);
            let result = validate_endpoint(&input);
            assert_eq!(
                result.is_ok(),
                expected,
                "{diagnostic}: outcome must match the documented rules [input head: {}]",
                hex_head(&input)
            );
            match result {
                Ok(()) => assert!(
                    validate_endpoint(&input).is_ok(),
                    "{diagnostic}: revalidation must be stable [input head: {}]",
                    hex_head(&input)
                ),
                Err(error) => assert_invalid(&error, &case, &input),
            }
        } else {
            // Standalone `ff`/`80` cannot reach this `&str` API: the value is
            // not valid UTF-8, so assert the decode refusal instead of
            // calling the validator.
            let input_head = hex_bytes(&bytes);
            assert!(
                String::from_utf8(bytes).is_err(),
                "{diagnostic}: invalid UTF-8 must be refused by String::from_utf8 [input head: {input_head}]"
            );
        }
        assert!(
            validate_endpoint(&control).is_ok(),
            "{diagnostic}: control endpoint must be accepted on the same worker"
        );
    }
}

#[test]
#[cfg(windows)]
fn rv_transport_ipc_9c4e2a51_windows_hostile_endpoint_battery() {
    let seed = windows_seed();
    run_guarded(
        "seed-control".to_string(),
        seed.as_bytes().to_vec(),
        windows_accept_case("seed-control", seed),
    );

    let cases: Vec<(&'static str, String, bool, Option<&'static str>)> = vec![
        ("empty", String::new(), false, Some("prefix")),
        (
            "empty-name",
            r"\\.\pipe\".to_string(),
            false,
            Some("single-component"),
        ),
        // Backslash nesting is refused by the single-component rule.
        (
            "backslash-nesting",
            r"\\.\pipe\a\b".to_string(),
            false,
            Some("single-component"),
        ),
        ("nul", "\\\\.\\pipe\\a\0b".to_string(), false, Some("NUL")),
        ("relative", r"pipe\name".to_string(), false, Some("prefix")),
        (
            "leading-whitespace",
            " \\\\.\\pipe\\name".to_string(),
            false,
            Some("prefix"),
        ),
        (
            "wrong-prefix",
            r"\\?\pipe\name".to_string(),
            false,
            Some("prefix"),
        ),
        // Separator cases matching the current implementation: only
        // backslash nesting is refused (`rest.contains('\\')`), so forward
        // slashes are accepted while trailing/repeated backslashes are not.
        (
            "slash-trailing-separator-accepted",
            r"\\.\pipe\name/".to_string(),
            true,
            None,
        ),
        (
            "slash-repeated-separators-accepted",
            r"\\.\pipe\a//b".to_string(),
            true,
            None,
        ),
        (
            "backslash-trailing-separator-refused",
            "\\\\.\\pipe\\name\\".to_string(),
            false,
            Some("single-component"),
        ),
        (
            "backslash-repeated-separators-refused",
            r"\\.\pipe\a\\b".to_string(),
            false,
            Some("single-component"),
        ),
        // Accepted by the current code: the Windows layer refuses nesting via
        // backslashes only, so a bare `..` component is not refused here.
        ("bare-parent-name", r"\\.\pipe\..".to_string(), true, None),
        (
            "whitespace-in-name",
            r"\\.\pipe\ name".to_string(),
            true,
            None,
        ),
        (
            "trailing-whitespace",
            r"\\.\pipe\name ".to_string(),
            true,
            None,
        ),
        ("non-ascii", r"\\.\pipe\ünï✓".to_string(), true, None),
    ];
    for (name, input, accept, wording) in cases {
        if accept {
            run_guarded(
                name.to_string(),
                input.as_bytes().to_vec(),
                windows_accept_case(name, input),
            );
        } else {
            run_guarded(
                name.to_string(),
                input.as_bytes().to_vec(),
                windows_refusal_case(name, input, wording),
            );
        }
    }
}

#[test]
#[cfg(windows)]
fn rv_transport_ipc_9c4e2a51_windows_endpoint_utf16_limits() {
    let prefix = windows_prefix();
    // Prefix contributes 9 ASCII units (one per code unit).
    let total_units = |name_units: usize| 9 + name_units;
    assert_eq!(total_units(246), 255);
    assert_eq!(total_units(247), 256);
    assert_eq!(total_units(248), 257);

    let utf16_255 = format!("{prefix}{}", "x".repeat(246));
    let utf16_256 = format!("{prefix}{}", "x".repeat(247));
    let utf16_257 = format!("{prefix}{}", "x".repeat(248));
    run_guarded(
        "utf16-255".to_string(),
        utf16_255.as_bytes().to_vec(),
        windows_accept_case("utf16-255", utf16_255),
    );
    run_guarded(
        "utf16-256".to_string(),
        utf16_256.as_bytes().to_vec(),
        windows_accept_case("utf16-256", utf16_256),
    );
    run_guarded(
        "utf16-257".to_string(),
        utf16_257.as_bytes().to_vec(),
        windows_refusal_case("utf16-257", utf16_257, Some("256 UTF-16")),
    );

    // Supplementary-plane characters (U+1D11E) count as two UTF-16 units:
    // 123 of them are 246 units (accepted at 255 total), while the same
    // string plus two ASCII units exceeds the cap.
    let note = '\u{1D11E}'.to_string().repeat(123);
    let sup_255 = format!("{prefix}{note}");
    let sup_256 = format!("{prefix}{note}x");
    let sup_257 = format!("{prefix}{note}xx");
    run_guarded(
        "utf16-supplementary-255".to_string(),
        sup_255.as_bytes().to_vec(),
        windows_accept_case("utf16-supplementary-255", sup_255),
    );
    run_guarded(
        "utf16-supplementary-256".to_string(),
        sup_256.as_bytes().to_vec(),
        windows_accept_case("utf16-supplementary-256", sup_256),
    );
    run_guarded(
        "utf16-supplementary-257".to_string(),
        sup_257.as_bytes().to_vec(),
        windows_refusal_case("utf16-supplementary-257", sup_257, Some("256 UTF-16")),
    );
}

#[test]
#[cfg(windows)]
fn rv_transport_ipc_9c4e2a51_windows_endpoint_oversize_input() {
    let input = format!("{}{}", windows_prefix(), "a".repeat(ONE_MIB));
    run_guarded(
        "one-mib".to_string(),
        input.as_bytes().to_vec(),
        move || {
            let head = hex_head(&input);
            let error = match validate_endpoint(&input) {
                Ok(()) => panic!(
                    "case `one-mib`: 1 MiB endpoint must be refused by the UTF-16 cap \
                 [input head: {head}]"
                ),
                Err(error) => error,
            };
            assert_invalid(&error, "one-mib", &input);
            let message = error.to_string();
            assert!(
                message.contains("256 UTF-16"),
                "limit wording must be present: {message} [input head: {head}]"
            );
            assert!(
                message.len() < 256,
                "error must not embed the oversized input (len {}) [input head: {head}]",
                message.len()
            );
            let control = windows_control();
            assert!(
                validate_endpoint(&control).is_ok(),
                "control endpoint must be accepted on the same worker"
            );
        },
    );
}

#[test]
#[cfg(windows)]
fn rv_transport_ipc_9c4e2a51_windows_endpoint_byte_replacement_matrix() {
    let seed = windows_seed();
    for offset in 0..seed.len() {
        for &byte in &REPLACEMENTS {
            if seed.as_bytes()[offset] == byte {
                continue; // replacement does not change the byte
            }
            let mut bytes = seed.as_bytes().to_vec();
            bytes[offset] = byte;
            let case = format!("replace@{offset}/{byte:#04x}");
            run_guarded(
                case.clone(),
                bytes.clone(),
                windows_mutation_case(case, offset, byte, bytes),
            );
        }
    }
}

#[test]
#[cfg(windows)]
fn rv_transport_ipc_9c4e2a51_windows_endpoint_prefixes_of_seed() {
    let seed = windows_seed();
    let prefix_len = windows_prefix().len();
    for end in 0..seed.len() {
        let prefix = seed[..end].to_string();
        // Only prefixes strictly past the pipe prefix with a non-empty
        // remainder are accepted; shorter prefixes lack the required prefix
        // and the exact prefix has an empty name.
        let expected = end > prefix_len;
        let case = format!("prefix[..{end}]");
        if expected {
            run_guarded(
                case,
                prefix.as_bytes().to_vec(),
                windows_accept_case("prefix", prefix),
            );
        } else {
            run_guarded(
                case,
                prefix.as_bytes().to_vec(),
                windows_refusal_case("prefix-short", prefix, None),
            );
        }
    }
}

#[test]
#[cfg(windows)]
fn rv_transport_ipc_9c4e2a51_windows_endpoint_generated_corpus() {
    let prefix = windows_prefix();
    for (index, fragment) in ascii_corpus().into_iter().enumerate() {
        let input = format!("{prefix}{fragment}");
        let expected = windows_expected_ok(&input);
        let case = format!("corpus[{index}]");
        run_guarded(case.clone(), input.as_bytes().to_vec(), move || {
            let first = validate_endpoint(&input);
            let second = validate_endpoint(&input);
            assert_eq!(
                first.is_ok(),
                expected,
                "case `{case}`: outcome must match the documented rules [head: {}]",
                hex_head(&input)
            );
            assert_eq!(
                first.is_ok(),
                second.is_ok(),
                "case `{case}`: revalidation must be stable"
            );
            if let Err(error) = first {
                assert_invalid(&error, &case, &input);
                let control = windows_control();
                assert!(
                    validate_endpoint(&control).is_ok(),
                    "case `{case}`: control endpoint must be accepted on the same worker"
                );
            }
        });
    }
}
