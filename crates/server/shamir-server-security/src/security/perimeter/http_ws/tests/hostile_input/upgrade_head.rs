//! Hostile `validate_head` header-matrix tests.
//!
//! Notes on oracles:
//! - RED ORACLES: the committed brief requires wrong-case `Upgrade`/`Connection`
//!   tokens to be refused, but the production parser (`http_ws/upgrade.rs:38`
//!   and `:58`) uses `eq_ignore_ascii_case`, so they are currently ACCEPTED.
//!   The `wrong_case_tokens_are_red_oracles` test therefore asserts the desired
//!   refusal (`Err(StatusCode::BAD_REQUEST)`) and is intentionally red until
//!   production is tightened. Production behavior is NOT changed here.
//! - `validate_head` is synchronous: a 2-second watchdog cannot preempt a CPU
//!   loop that never awaits, so each case runs on a worker thread and the
//!   watchdog is a `recv_timeout` deadline that reports a hang; it cannot
//!   forcibly cancel the loop.

use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use super::super::super::upgrade::validate_head;
use shamir_transport_http::server::routes::ws::{UpgradeHead, WsRoute};
use tokio_tungstenite::tungstenite::handshake::client::{generate_key, Request};
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::http::{
    header::{CONNECTION, HOST},
    HeaderMap, HeaderName, HeaderValue, Method, StatusCode,
};

/// Bounded diagnostic: case name plus at most 128 input bytes as hex.
fn diagnostic(name: &str, bytes: &[u8]) -> String {
    let shown = bytes.iter().take(128);
    let hex = shown.map(|byte| format!("{byte:02x}")).collect::<String>();
    format!("{name}, input[0..128]={hex}")
}

fn valid_key() -> String {
    base64::Engine::encode(&base64::engine::general_purpose::STANDARD, [7_u8; 16])
}

/// The valid seed head is produced by the REAL tungstenite client request
/// builder (`handshake::client::Request`) with the REAL key producer
/// (`handshake::client::generate_key`), converted into the `HeaderMap` shape
/// the HTTP stack hands to `validate_head`.
fn headers() -> HeaderMap {
    let request = Request::builder()
        .method(Method::GET)
        .uri("wss://localhost/shamir/v1/ws/browser")
        .header("host", "localhost")
        .header("upgrade", "websocket")
        .header("connection", "keep-alive, Upgrade")
        .header("sec-websocket-key", generate_key())
        .header("sec-websocket-version", "13")
        .header("sec-websocket-protocol", "shamir-v1")
        .header("origin", "https://app.example")
        .body(())
        .expect("producer request");
    let (parts, ()) = request.into_parts();
    parts.headers
}

/// Accepted-head outcome: the derived `Sec-WebSocket-Accept` bytes are kept so
/// positive cases can compare them against `derive_accept_key` of the ACTUAL
/// key value from the mutated header set (not a fixed seed key).
#[derive(Debug, PartialEq, Eq)]
struct Accepted {
    accept: Vec<u8>,
}

/// Runs `validate_head` on a worker thread with a 2-second watchdog and
/// returns the typed outcome (derived accept bytes or status). Asserts every
/// result.
fn outcome(name: &'static str, headers: &HeaderMap) -> Result<Accepted, StatusCode> {
    let headers = headers.clone();
    let (sender, receiver) = mpsc::channel();
    let origins = vec!["https://app.example".to_owned()];
    let hosts = vec!["localhost".to_owned()];
    thread::spawn(move || {
        // NOTE: cannot time out from here if validate_head spins forever; the
        // parent-side recv_timeout below is the only watchdog.
        let head = UpgradeHead {
            path: "/shamir/v1/ws/browser",
            method: &Method::GET,
            headers: &headers,
        };
        let result = validate_head(WsRoute::Browser, head, false, &origins, &hosts)
            .map(|head_ok| Accepted {
                accept: head_ok.state.accept.as_bytes().to_vec(),
            })
            .map_err(|reject| reject.status);
        let _ = sender.send(result);
    });
    match receiver.recv_timeout(Duration::from_secs(2)) {
        Ok(result) => result,
        Err(_) => panic!("watchdog: validate_head did not finish in 2s ({name})"),
    }
}

/// The accept value the seed derives from THIS header set's actual key value.
fn expected_accept(headers: &HeaderMap) -> Vec<u8> {
    let key = headers
        .get("sec-websocket-key")
        .expect("seed key present")
        .as_bytes()
        .to_vec();
    derive_accept_key(&key).into_bytes()
}

fn assert_refused(name: &'static str, headers: &HeaderMap, status: StatusCode) {
    assert_eq!(
        outcome(name, headers),
        Err(status),
        "{}",
        diagnostic(name, format!("{headers:?}").as_bytes())
    );
}

// ---------------------------------------------------------------------------
// Deterministic test-only xorshift64 PRNG (fixed seeds, no global entropy).
// ---------------------------------------------------------------------------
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
}

const PRNG_SEEDS: [u64; 2] = [0x2545_F491_4F9C_93C8, 0x9E37_79B9_7F4A_7C15];
const PRNG_INPUTS_PER_SEED: usize = 128;

#[test]
fn header_attack_matrix_is_typed() {
    let good = headers();

    // Positive control against the producer-shaped header set: the derived
    // accept bytes must equal derive_accept_key of the actual key value.
    let control = outcome("control", &good).expect("control accepted");
    assert_eq!(
        control.accept,
        expected_accept(&good),
        "control accept mismatch: {}",
        diagnostic("control", format!("{good:?}").as_bytes())
    );

    // Missing Sec-WebSocket-Key entirely.
    let mut missing_key = headers();
    missing_key.remove("sec-websocket-key");
    assert_refused("missing key", &missing_key, StatusCode::BAD_REQUEST);

    // Duplicate Sec-WebSocket-Key.
    let mut duplicate_key = headers();
    duplicate_key.append(
        "sec-websocket-key",
        HeaderValue::from_str(&valid_key()).expect("encoded key"),
    );
    assert_refused("duplicate key", &duplicate_key, StatusCode::BAD_REQUEST);

    // Invalid base64 in the key.
    for bad in [
        "not-base64!",
        "////",
        "====",
        "YQ",
        "A".repeat(513).as_str(),
    ] {
        let mut invalid = headers();
        invalid.insert(
            "sec-websocket-key",
            HeaderValue::from_str(bad).expect("ascii value"),
        );
        assert_refused("invalid base64 key", &invalid, StatusCode::BAD_REQUEST);
    }

    // Wrong decoded key width: valid base64 but not 16 bytes.
    for width in [1_usize, 15, 17, 32] {
        let mut wrong_width = headers();
        wrong_width.insert(
            "sec-websocket-key",
            HeaderValue::from_str(&base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                vec![0_u8; width],
            ))
            .expect("encoded key"),
        );
        assert_refused("wrong key width", &wrong_width, StatusCode::BAD_REQUEST);
    }

    // Wrong version, duplicate version.
    let mut wrong_version = headers();
    wrong_version.insert("sec-websocket-version", HeaderValue::from_static("12"));
    assert_refused("wrong version", &wrong_version, StatusCode::BAD_REQUEST);
    let mut duplicate_version = headers();
    duplicate_version.append("sec-websocket-version", HeaderValue::from_static("13"));
    assert_refused(
        "duplicate version",
        &duplicate_version,
        StatusCode::BAD_REQUEST,
    );

    // Missing Upgrade header.
    let mut missing_upgrade = headers();
    missing_upgrade.remove("upgrade");
    assert_refused("missing upgrade", &missing_upgrade, StatusCode::BAD_REQUEST);
    // Upgrade value that is not websocket (including trailing whitespace).
    for value in ["keep-alive", "websocket ", " websocket", "http/2"] {
        let mut wrong_upgrade = headers();
        wrong_upgrade.insert(
            "upgrade",
            HeaderValue::from_str(value).expect("ascii value"),
        );
        assert_refused("wrong upgrade", &wrong_upgrade, StatusCode::BAD_REQUEST);
    }

    // Missing Connection header and missing Upgrade token inside Connection.
    let mut missing_connection = headers();
    missing_connection.remove(CONNECTION);
    assert_refused(
        "missing connection",
        &missing_connection,
        StatusCode::BAD_REQUEST,
    );
    let mut tokenless_connection = headers();
    tokenless_connection.insert(CONNECTION, HeaderValue::from_static("keep-alive"));
    assert_refused(
        "connection without Upgrade token",
        &tokenless_connection,
        StatusCode::BAD_REQUEST,
    );

    // Duplicate protocol header.
    let mut duplicate_protocol = headers();
    duplicate_protocol.append(
        "sec-websocket-protocol",
        HeaderValue::from_static("shamir-v1"),
    );
    assert_refused(
        "duplicate protocol",
        &duplicate_protocol,
        StatusCode::BAD_REQUEST,
    );

    // Oversized values.
    let mut huge_protocol = headers();
    huge_protocol.insert(
        "sec-websocket-protocol",
        HeaderValue::from_str(&"x".repeat(65_536)).expect("ascii value"),
    );
    assert_refused(
        "oversized protocol",
        &huge_protocol,
        StatusCode::BAD_REQUEST,
    );
    let mut huge_connection = headers();
    huge_connection.insert(
        CONNECTION,
        HeaderValue::from_str(&format!("keep-alive, {}", "y".repeat(65_536))).expect("ascii value"),
    );
    assert_refused(
        "oversized connection",
        &huge_connection,
        StatusCode::BAD_REQUEST,
    );
}

#[test]
fn wrong_case_tokens_are_red_oracles() {
    // RED ORACLE (intentionally failing): the brief requires wrong-case
    // Upgrade/Connection tokens to be REFUSED, but production uses
    // `eq_ignore_ascii_case` at `http_ws/upgrade.rs:38` (Upgrade) and `:58`
    // (Connection), so they are currently accepted. Production is NOT changed
    // here; this test flags the discrepancy until the parser is tightened.
    for (name, header, value) in [
        ("wrong-case upgrade", "upgrade", "WebSocket"),
        ("upper-case upgrade", "upgrade", "WEBSOCKET"),
        (
            "lower-case connection token",
            "connection",
            "keep-alive, upgrade",
        ),
        (
            "upper-case connection token",
            "connection",
            "keep-alive, UPGRADE",
        ),
    ] {
        let mut changed = headers();
        changed.insert(header, HeaderValue::from_static(value));
        assert_eq!(
            outcome(name, &changed),
            Err(StatusCode::BAD_REQUEST),
            "RED oracle: wrong-case token must be refused ({}; production at
             upgrade.rs:38/:58 uses eq_ignore_ascii_case)",
            diagnostic(name, value.as_bytes())
        );
    }
}

#[test]
fn non_ascii_header_values_cannot_be_shaped_by_the_http_stack() {
    // HTTP `HeaderValue` DOES accept obs-text: `http/src/header/value.rs`
    // (`is_valid`, http 1.4.1 line 559) allows any byte >= 32 except 127 plus
    // tab, so 0x80/0xff are shapable by the HTTP stack. The header-string
    // fields must still refuse such values with typed BAD_REQUEST.
    for (name, field, raw) in [
        ("obs-text key", "sec-websocket-key", &b"key\xffvalue"[..]),
        (
            "obs-text origin",
            "origin",
            &b"https://app.example/\x80"[..],
        ),
        ("obs-text host", "host", &b"localhost\xff"[..]),
    ] {
        let value = HeaderValue::from_bytes(raw).expect("obs-text is a valid HeaderValue");
        let mut changed = headers();
        changed.insert(field, value);
        assert_refused(name, &changed, StatusCode::BAD_REQUEST);
    }
    // An all-ASCII oversized Host (byte-level large) is still refused by host
    // policy, confirming oversized per-header bytes reach the parser.
    let mut huge_host = headers();
    huge_host.insert(
        HOST,
        HeaderValue::from_str(&"h".repeat(65_536)).expect("ascii value"),
    );
    assert_refused("oversized host", &huge_host, StatusCode::BAD_REQUEST);
}

#[test]
fn unknown_and_defensive_header_names_do_not_break_validation() {
    let mut extra = headers();
    extra.insert(
        HeaderName::from_bytes(b"x-dangerous").expect("valid name"),
        HeaderValue::from_static("1"),
    );
    let extra_ok = outcome("extra header", &extra).expect("extra header accepted");
    assert_eq!(
        extra_ok.accept,
        expected_accept(&extra),
        "extra-header accept mismatch: {}",
        diagnostic("extra header", format!("{extra:?}").as_bytes())
    );
    // NOTE: `HeaderName` is case-insensitive (`http/src/header/name.rs`):
    // `from_bytes(b"Sec-WebSocket-Key")` normalizes to the SAME standard
    // `sec-websocket-key` name. After removing the lower-case name, inserting
    // the mixed-case spelling therefore re-creates the REAL key header with
    // the valid key value, and `validate_head` correctly ACCEPTS it (derived
    // accept must equal derive_accept_key of THIS set's key value). This is
    // correct production behavior, not a defect.
    let mut decoy = headers();
    decoy.remove("sec-websocket-key");
    decoy.insert(
        HeaderName::from_bytes(b"Sec-WebSocket-Key").expect("valid name"),
        HeaderValue::from_str(&valid_key()).expect("encoded key"),
    );
    let decoy_ok = outcome("decoy key name", &decoy)
        .expect("case-insensitive HeaderName makes the mixed-case spelling the real key");
    assert_eq!(
        decoy_ok.accept,
        expected_accept(&decoy),
        "decoy key accept mismatch: {}",
        diagnostic("decoy key name", format!("{decoy:?}").as_bytes())
    );
}

#[test]
fn prng_header_mutations_are_typed() {
    let names = [
        "upgrade",
        "connection",
        "sec-websocket-version",
        "sec-websocket-key",
        "sec-websocket-protocol",
        "host",
        "origin",
    ];
    for seed in PRNG_SEEDS {
        let mut rng = Xorshift::new(seed);
        for index in 0..PRNG_INPUTS_PER_SEED {
            let mut changed = headers();
            let name_index = (rng.next() % names.len() as u64) as usize;
            let name = names[name_index];
            let length = (rng.next() % 48 + 1) as usize;
            let value: String = (0..length)
                .map(|_| {
                    let byte = (rng.next() % (0x7e - 0x20 + 1)) + 0x20;
                    byte as u8 as char
                })
                .collect();
            let value = HeaderValue::from_str(&value).expect("printable ascii");
            changed.insert(name, value);
            let status = outcome("prng mutation", &changed);
            // Diagnostics identify the exact mutation (seed/index/header) plus
            // bounded mutated-value bytes (printable ASCII, no secrets).
            let case = format!("prng mutation seed={seed:#x} index={index} header={name}");
            let mutated_bytes = changed
                .get(name)
                .map(|header| header.as_bytes().to_vec())
                .unwrap_or_default();
            match status {
                // Accepted mutation must derive accept from THIS set's key.
                Ok(accepted) => assert_eq!(
                    accepted.accept,
                    expected_accept(&changed),
                    "{}",
                    diagnostic(&case, &mutated_bytes)
                ),
                Err(StatusCode::BAD_REQUEST) | Err(StatusCode::FORBIDDEN) => {}
                other => panic!(
                    "unexpected outcome {other:?} ({})",
                    diagnostic(&case, &mutated_bytes)
                ),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Test-only thread-local counting allocator (armed per thread). Counts BYTES
// (not call counts): alloc and alloc_zeroed add layout.size(), realloc adds
// new_size, so growth via realloc is included. Counting is active ONLY between
// arm/disarm on the current thread, so parallel tests on other threads are
// unaffected. Counter overflow is saturating (never wraps). Used for the
// valid-head byte-budget case and one hostile oversized-key allocation case.
// ---------------------------------------------------------------------------
mod counting_alloc {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;

    thread_local! {
        static ARMED: Cell<Option<u64>> = const { Cell::new(None) };
    }

    fn bump(bytes: u64) {
        ARMED.with(|armed| {
            if let Some(count) = armed.get() {
                armed.set(Some(count.saturating_add(bytes)));
            }
        });
    }

    pub struct Counting;

    impl Counting {
        pub fn arm() {
            ARMED.with(|armed| armed.set(Some(0)));
        }
        pub fn disarm() -> u64 {
            ARMED.with(|armed| armed.take()).expect("allocator armed")
        }
    }

    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            bump(layout.size() as u64);
            unsafe { System.alloc(layout) }
        }
        unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
            unsafe { System.dealloc(pointer, layout) }
        }
        unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            bump(new_size as u64);
            unsafe { System.realloc(pointer, layout, new_size) }
        }
        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            bump(layout.size() as u64);
            unsafe { System.alloc_zeroed(layout) }
        }
    }
}

#[global_allocator]
static ALLOCATOR: counting_alloc::Counting = counting_alloc::Counting;

/// Runs `validate_head` with the counting allocator armed on the worker
/// thread; returns the typed status and the measured ALLOCATION BYTES.
fn counted_outcome(name: &'static str, headers: &HeaderMap) -> (Result<(), StatusCode>, u64) {
    let headers = headers.clone();
    let origins = vec!["https://app.example".to_owned()];
    let hosts = vec!["localhost".to_owned()];
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let head = UpgradeHead {
            path: "/shamir/v1/ws/browser",
            method: &Method::GET,
            headers: &headers,
        };
        counting_alloc::Counting::arm();
        let result = validate_head(WsRoute::Browser, head, false, &origins, &hosts)
            .map(|_| ())
            .map_err(|reject| reject.status);
        let bytes = counting_alloc::Counting::disarm();
        let _ = sender.send((result, bytes));
    });
    receiver
        .recv_timeout(Duration::from_secs(2))
        .unwrap_or_else(|_| panic!("watchdog: allocation case exceeded 2s ({name})"))
}

/// Documented byte budget for ONE fully valid browser head (arming works:
/// bytes > 0).
const VALID_HEAD_BYTE_BUDGET: u64 = 4_096;

#[test]
fn one_validate_head_call_has_bounded_allocations() {
    let headers = headers();
    let (accepted, bytes) = counted_outcome("valid head budget", &headers);
    assert!(accepted.is_ok(), "valid head must be accepted");
    assert!(
        bytes > 0,
        "counting allocator was not armed on the worker thread"
    );
    assert!(
        bytes <= VALID_HEAD_BYTE_BUDGET,
        "validate_head exceeded the documented byte budget ({VALID_HEAD_BYTE_BUDGET}): {bytes} bytes"
    );
}

#[test]
fn oversized_valid_base64_key_allocation_is_red_oracle() {
    // Hostile valid-base64 key from the REAL encoder: 64 KiB of raw material
    // encodes to ~87 KiB of valid base64 that decodes to far more than the
    // required 16 bytes. No secret bytes here (fixed pattern 0xa5).
    let huge = base64::Engine::encode(
        &base64::engine::general_purpose::STANDARD,
        vec![0xa5_u8; 65_536],
    );
    let mut changed = headers();
    changed.insert(
        "sec-websocket-key",
        HeaderValue::from_str(&huge).expect("ascii value"),
    );
    let (status, bytes) = counted_outcome("oversized key", &changed);
    assert_eq!(
        status,
        Err(StatusCode::BAD_REQUEST),
        "oversized key must be refused"
    );
    // RED ALLOCATION ORACLE (intentionally failing): the brief bounds per-head
    // allocation, but production `valid_key` (http_ws/upgrade.rs:106-109)
    // DECODES the attacker-sized base64 value before checking the 16-byte
    // decoded length, so this byte budget is exceeded until that order is
    // fixed. Production is NOT changed here.
    const BUDGET_BYTES: u64 = 8_192;
    assert!(
        bytes <= BUDGET_BYTES,
        "RED oracle: oversized key allocated {bytes} bytes (budget {BUDGET_BYTES}); \
         valid_key at upgrade.rs:106-109 decodes before the length check"
    );
}
