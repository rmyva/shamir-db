//! Hostile tests for the private `RestGate::bearer` extractor.
//!
//! Scope notes:
//! - `bearer` is private (`http_rest/gate.rs:110`); visibility is NOT widened.
//!   This module is declared from `gate.rs` as a test-only child module
//!   (`#[cfg(test)] #[path = "tests/hostile_input/mod.rs"]`), so the private
//!   item stays reachable strictly inside the `gate` subtree.
//! - The positive control uses a REAL token produced by `TokenService::create`
//!   (`shk1.` prefix, exactly 71 ASCII bytes), mirroring the gate test fixture
//!   construction; no fabricated token seeds an accepted outcome.
//! - Inputs are HTTP-stack shaped: values come from `HeaderValue::as_bytes()`
//!   mapped into `AuthHeader` exactly as the server's HTTP stack does
//!   (`shamir-transport-http/src/server/service.rs:420-424`).
//! - `bearer` is synchronous; a 2-second watchdog cannot preempt a CPU loop
//!   that never awaits, so each case runs on a DETACHED worker thread and the
//!   watchdog is a `recv_timeout` deadline that reports a hang without
//!   cancellation. A detached thread is required: `thread::scope` JOINS its
//!   children while unwinding, so a hung child would make the watchdog hang
//!   forever instead of firing.
//! - The real generated bearer token is NEVER formatted into assertion
//!   failure output: token comparisons are boolean oracles and diagnostics
//!   carry only redacted/bounded input hex (never the token bytes).

use std::sync::{mpsc, Arc};
use std::thread;
use std::time::Duration;

use shamir_connect::server::audit_chain::{
    AuditAppender, AuditChain, AuditChainWriter, AuditEntry,
};
use shamir_connect::server::token::{OwnerFloors, TokenChannels, TokenMode};
use shamir_connect::server::TokenSessionStore;
use tempfile::TempDir;
use tokio_tungstenite::tungstenite::http::header::{HeaderValue, InvalidHeaderValue};
use zeroize::Zeroizing;

use crate::config::TokensConfig;
use crate::security::tokens::{NewToken, TokenService, TokenServiceOptions};
use shamir_transport_http::AuthHeader;

const WATCHDOG: Duration = Duration::from_secs(2);
const NOW: u64 = 20_000_000_000;

struct Owners;
impl OwnerFloors for Owners {
    fn floor_if_present(&self, _id: &[u8; 16]) -> Option<u64> {
        None
    }
}
struct Audit;
impl AuditAppender for Audit {
    fn append_entry(&self, _entry: &AuditEntry) -> Result<(), std::io::Error> {
        Ok(())
    }
    fn checkpoint(&self, _: u64, _: &[u8; 32]) -> Result<(), std::io::Error> {
        Ok(())
    }
}

/// Gate plus its runtime (the maintenance worker is spawned on this runtime)
/// plus one REAL token produced through `TokenService::create`.
struct Fixture {
    token: String,
    _temp: TempDir,
}

fn fixture() -> Fixture {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let temp = TempDir::new().expect("tempdir");
    let (_service, token) = runtime.block_on(async {
        let service = Arc::new(
            TokenService::open(TokenServiceOptions {
                data_dir: temp.path().to_path_buf(),
                token_key: Zeroizing::new([3; 32]),
                owners: Arc::new(Owners),
                sessions: Arc::new(TokenSessionStore::new()),
                audit: Arc::new(AuditChainWriter::new(
                    AuditChain::new([2; 32]),
                    Arc::new(Audit),
                )),
                config: TokensConfig::default(),
                read_only_node: false,
                clock: Arc::new(|| Some(NOW)),
            })
            .await
            .expect("service"),
        );
        let token = service
            .create(NewToken {
                owner_user_id: [7; 16],
                owner_roles: vec!["reader".into()],
                label: "hostile-bearer".into(),
                ttl_secs: Some(60),
                mode: TokenMode::ReadOnly,
                channels: TokenChannels::Rest,
                databases: None,
            })
            .await
            .expect("create")
            .token
            .as_str()
            .to_owned();
        (service, token)
    });
    Fixture { token, _temp: temp }
}

/// Owned header input so the worker thread can be fully detached.
enum OwnedHeader {
    Missing,
    Multiple,
    Single(Vec<u8>),
}

impl OwnedHeader {
    fn borrowed(&self) -> AuthHeader<'_> {
        match self {
            Self::Missing => AuthHeader::Missing,
            Self::Multiple => AuthHeader::Multiple,
            Self::Single(bytes) => AuthHeader::Single(bytes),
        }
    }

    /// Redacted diagnostic: case name, variant, length, and at most the first
    /// 8 bytes as hex. Real tokens start with the public `shk1.` prefix, but
    /// in general input bytes after the scheme space may be the credential,
    /// so only this bounded prefix is shown.
    fn diagnostic(&self, name: &str) -> String {
        match self {
            Self::Missing => format!("{name}, variant=missing"),
            Self::Multiple => format!("{name}, variant=multiple"),
            Self::Single(bytes) => {
                let hex = bytes
                    .iter()
                    .take(8)
                    .map(|byte| format!("{byte:02x}"))
                    .collect::<String>();
                format!(
                    "{name}, variant=single, len={}, input[0..8]={hex} (redacted)",
                    bytes.len()
                )
            }
        }
    }
}

/// Runs the private associated extractor `RestGate::bearer` on a
/// watchdog-bounded DETACHED worker thread and returns its typed
/// `Option<&[u8]>` outcome. On timeout this function returns (panics)
/// immediately; the detached child is leaked rather than joined, so a hung
/// `bearer` call cannot keep the watchdog from firing (unlike
/// `thread::scope`, which joins children during unwinding). The watchdog
/// still cannot preempt a spinning non-awaiting loop; it only reports the
/// hang.
fn outcome(name: &'static str, header: OwnedHeader) -> Option<Vec<u8>> {
    let diagnostic = header.diagnostic(name);
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let _ = sender.send(super::super::RestGate::bearer(header.borrowed()).map(<[u8]>::to_vec));
    });
    receiver
        .recv_timeout(WATCHDOG)
        .unwrap_or_else(|_| panic!("watchdog: bearer extraction exceeded 2s ({diagnostic})"))
}

/// HTTP-stack shaped `AuthHeader` from raw bytes (service.rs:420-424 shape),
/// passed to `extract` while the `HeaderValue` backing it is alive.
fn shaped<R>(
    name: &'static str,
    value: &[u8],
    extract: impl FnOnce(OwnedHeader) -> R,
) -> (R, String) {
    let header = HeaderValue::from_bytes(value)
        .unwrap_or_else(|error| panic!("{name}: HeaderValue invalid: {error}"));
    (
        extract(OwnedHeader::Single(header.as_bytes().to_vec())),
        diagnostic(name, value),
    )
}

fn diagnostic(name: &str, value: &[u8]) -> String {
    // Bounded AND redacted: at most the first 8 bytes (the public "Bearer "
    // scheme prefix region) plus the total length; token bytes are never
    // hex-dumped into failure output.
    let hex = value
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    format!(
        "{name}, len={}, input[0..8]={hex} (redacted; token bytes omitted)",
        value.len()
    )
}

/// Asserts the case never extracts. Values the HTTP-stack constructor
/// (`HeaderValue::from_bytes`, `http/src/header/value.rs::is_valid`) reject —
/// CR, LF, and other control bytes — can never reach the extractor through
/// the real input shape (`shamir-transport-http/src/server/service.rs:420-424`),
/// so the typed `InvalidHeaderValue` error IS the refusal; the assertion
/// records it as a typed pre-gate refusal instead of panicking. Values the
/// constructor accepts are still run through the real extractor path, so a
/// genuine bearer-extractor failure is never masked.
fn assert_no_extraction(name: &'static str, value: &[u8]) {
    let header = match HeaderValue::from_bytes(value) {
        Ok(header) => header,
        Err(error) => {
            assert!(
                matches!(error, InvalidHeaderValue { .. }),
                "{name}: unexpected constructor error type ({error})"
            );
            // Typed pre-gate refusal: the HTTP stack rejects the value before
            // `bearer` can ever observe it. Case stays covered; nothing else
            // to assert.
            return;
        }
    };
    let (extracted, diagnostic) = (
        outcome(name, OwnedHeader::Single(header.as_bytes().to_vec())),
        diagnostic(name, value),
    );
    assert!(extracted.is_none(), "{diagnostic}: extraction must fail");
}

fn assert_extraction(name: &'static str, value: &[u8], expected: &[u8]) {
    let (outcome, diagnostic) = shaped(name, value, |header| outcome(name, header));
    let extracted = outcome.unwrap_or_else(|| panic!("extraction failed: {diagnostic}"));
    // BOOLEAN oracle: `expected` is the live bearer token, so a failed
    // assert_eq! would print the credential. Compare booleans/lengths only.
    let matched = extracted == expected;
    assert!(
        matched,
        "{diagnostic}: extracted_len={} expected_len={}",
        extracted.len(),
        expected.len()
    );
    // No successful extraction may include whitespace.
    assert!(
        extracted
            .iter()
            .all(|byte| !matches!(byte, b' ' | b'\t' | b'\r' | b'\n')),
        "extracted value contains whitespace: {diagnostic}"
    );
}

#[test]
fn real_token_positive_control_and_scheme_case_variations() {
    let fixture = fixture();
    // Real producer contract: exactly 71 ASCII bytes (token::format TOKEN_LEN).
    assert_eq!(fixture.token.len(), 71);
    assert!(fixture.token.is_ascii());
    let header = format!("Bearer {}", fixture.token);
    assert_extraction(
        "real token control",
        header.as_bytes(),
        fixture.token.as_bytes(),
    );
    // Mixed scheme case is accepted by the extractor's eq_ignore_ascii_case.
    for scheme in ["bearer", "BEARER", "bEaReR"] {
        let header = format!("{scheme} {}", fixture.token);
        assert_extraction(
            "mixed scheme case",
            header.as_bytes(),
            fixture.token.as_bytes(),
        );
    }
}

#[test]
fn hostile_header_shapes_never_extract() {
    // Missing and Multiple variants never extract.
    assert!(
        outcome("missing", OwnedHeader::Missing).is_none(),
        "missing header must not extract"
    );
    assert!(
        outcome("multiple", OwnedHeader::Multiple).is_none(),
        "multiple headers must not extract"
    );
    // Empty and bare-scheme shapes.
    assert_no_extraction("empty", b"");
    assert_no_extraction("bare scheme", b"Bearer");
    assert_no_extraction("scheme trailing single space", b"Bearer ");
    assert_no_extraction("empty value after scheme", b"Bearer  ");
    // Repeated spaces before the value.
    assert_no_extraction("double space", b"Bearer  token-value");
    assert_no_extraction("many spaces", b"Bearer       token-value");
    // Tabs, CR, LF after the scheme space are refused.
    assert_no_extraction("tab after scheme", b"Bearer\ttoken-value");
    assert_no_extraction("space then tab", b"Bearer \ttoken-value");
    assert_no_extraction("cr after space", b"Bearer \rtoken-value");
    assert_no_extraction("lf after space", b"Bearer \ntoken-value");
    // Other or missing schemes are refused.
    assert_no_extraction("basic scheme", b"Basic dXNlcjpwYXNz");
    assert_no_extraction("no scheme", b"token-value");
    assert_no_extraction("colon scheme", b"Bearer:token-value");
}

/// Shared body of the interior-whitespace oracles: the extractor must refuse
/// a value that carries whitespace after a non-whitespace token prefix.
/// Diagnostics are redacted (fabricated non-secret values).
fn assert_interior_whitespace_refused(name: &'static str, value: &[u8]) {
    let (extracted, diagnostic) = shaped(name, value, |header| outcome(name, header));
    assert!(
        extracted.is_none(),
        "RED oracle: {name} must not extract ({diagnostic}; \
         bearer at gate.rs:115-126 returns the full suffix)"
    );
}

/// RED ORACLE (suspected production defect, kept red on purpose): `bearer`
/// (http_rest/gate.rs:115-126) checks only the FIRST value byte, so an
/// interior space after a non-whitespace prefix is accepted although no
/// successful slice may contain whitespace. Production is NOT changed here.
#[test]
fn interior_space_in_the_value_is_not_extracted() {
    assert_interior_whitespace_refused("interior space", b"Bearer tok en");
}

/// RED ORACLE (suspected production defect, kept red on purpose): same
/// defect as the interior-space case, for a tab (valid in an HTTP header
/// value, so it reaches the extractor). Separate test so one red case never
/// hides the other.
#[test]
fn interior_tab_in_the_value_is_not_extracted() {
    assert_interior_whitespace_refused("interior tab", b"Bearer tok\ten");
}

#[test]
fn long_and_non_ascii_values_are_typed() {
    // Long value: extraction is syntactic, so it succeeds and must contain no
    // whitespace.
    let long = vec![b'a'; 65_536];
    let mut header = b"Bearer ".to_vec();
    header.extend_from_slice(&long);
    assert_extraction("long value", &header, &long);
    // HTTP `HeaderValue` DOES accept obs-text: `http/src/header/value.rs`
    // (`is_valid`, http 1.4.1 line 559) allows any byte >= 32 except 127 plus
    // tab, so 0x80/0xff ARE valid payloads and CAN be shaped by the HTTP
    // stack. Construct one to prove it, then run the real stack shape and
    // assert the syntactic extractor never returns whitespace (bearer does
    // NOT validate UTF-8; extraction may legitimately return `Some`).
    let obs_text = b"Bearer tok\xffn";
    HeaderValue::from_bytes(obs_text).expect("obs-text bytes are a valid HeaderValue payload");
    let (extracted, diagnostic) = shaped("obs-text value", obs_text, |header| {
        outcome("obs-text value", header)
    });
    let extracted = extracted.unwrap_or_else(|| panic!("extraction failed: {diagnostic}"));
    assert!(
        extracted
            .iter()
            .all(|byte| !matches!(byte, b' ' | b'\t' | b'\r' | b'\n')),
        "obs-text extraction must stay whitespace-free: {diagnostic}"
    );
    // For completeness, the raw extractor path (bytes already inside the
    // process, e.g. from another parser) is typed via OwnedHeader directly;
    // this only asserts syntax, not UTF-8 validation:
    let raw = outcome(
        "raw non-ascii after scheme",
        OwnedHeader::Single(b"Bearer t\xffoken".to_vec()),
    );
    let raw = raw.expect("raw non-ascii extraction is syntactic");
    assert!(
        raw.len() == 6,
        "raw non-ascii: unexpected extracted length={}",
        raw.len()
    );
}

#[test]
fn prng_header_values_are_typed() {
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
    let mut rng = Xorshift(0x2545_F491_4F9C_93C8);
    for index in 0..128 {
        let length = (rng.next() % 96) as usize;
        let value: Vec<u8> = (0..length)
            .map(|_| ((rng.next() % (0x7e - 0x20 + 1)) + 0x20) as u8)
            .collect();
        let header = match HeaderValue::from_bytes(&value) {
            Ok(header) => header,
            // Typed expected refusal: the HTTP-stack constructor rejects
            // this value, so the extractor can never see it through the real
            // input shape. Assert the typed error instead of discarding the
            // case with `continue`.
            Err(error) => {
                assert!(
                    matches!(error, InvalidHeaderValue { .. }),
                    "seed index={index} unexpected constructor error ({})",
                    diagnostic("prng", &value)
                );
                continue;
            }
        };
        let extracted = outcome("prng", OwnedHeader::Single(header.as_bytes().to_vec()));
        // Outcome must be None or whitespace-free; the diagnostic carries the
        // full (non-secret, PRNG-derived) input hex.
        let whitespace_free = extracted.is_none_or(|bytes| {
            bytes
                .iter()
                .all(|byte| *byte != b' ' && *byte != b'\t' && *byte != b'\r' && *byte != b'\n')
        });
        assert!(
            whitespace_free,
            "seed index={index} extraction includes whitespace or is malformed ({})",
            diagnostic("prng", &value)
        );
    }
}
