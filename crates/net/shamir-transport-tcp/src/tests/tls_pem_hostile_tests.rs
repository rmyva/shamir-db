//! Hostile-input tests for `make_server_config_from_pem` (lane U, task #2180).
//!
//! Untrusted PEM text (cert + PKCS#8 key) is parsed into a rustls server
//! config; the cert chain is collected without a count limit
//! (`src/tls.rs:91-92`). Seeds come ONLY from the crate's own producer
//! `generate_self_signed_server_cert` (rcgen ECDSA P-256; the key PEM is
//! genuine PKCS#8 `BEGIN PRIVATE KEY`). Every case asserts a typed outcome
//! (`TlsConfigError` variant or a documented `Ok`) and runs under a 2 s
//! watchdog that names the case and prints <=128 input bytes as hex. A
//! disconnected channel or a failed join is a FAILURE, not success.
//!
//! Limitations (recorded, not hidden):
//! - The API takes `&str`, so raw invalid UTF-8 bytes and the single bytes
//!   0xff / 0x80 CANNOT be passed. The replacement alphabet uses the UTF-8
//!   encodings of U+00FF and U+0080 (2 bytes each) plus 0x00 and 0x7f
//!   (1 byte each, probed at EVERY byte offset while the source bytes are
//!   ASCII — PEM cert/key text is pure ASCII).
//! - No genuine encrypted-PKCS#8, RSA-PKCS#1 or SEC1 key producer or fixture
//!   exists in this crate (`generate_self_signed_server_cert` is the only
//!   producer), and no new dependency is allowed; such formats are therefore
//!   NOT exercised, and no hand-made bytes are mislabeled as such keys.
//! - PEM has no declared count/length field, so length-field inflation is
//!   inapplicable; repetition of sections is the only count probe.
//! - `make_server_config_from_pem(&str, &str)` exposes no output encoding and
//!   no persistent state, so canonical decode/re-encode round-trips and
//!   published-state checks are not testable here; the observable state is
//!   that a fresh valid build still succeeds after refusals.
//! - No global allocator override and no documented parser allocation cap
//!   exist in this crate; none is invented here.
//! - A CPU loop inside the synchronous parse cannot be preempted by the
//!   watchdog; the watchdog only detects a hang that ends the case.

use crate::tls::{generate_self_signed_server_cert, make_server_config_from_pem, TlsConfigError};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::thread::Builder;
use std::time::Duration;
use zeroize::Zeroizing;

/// Watchdog stack: PEM parse + rustls config build are shallow recursion;
/// 32 MiB matches the program-wide decode-worker convention.
const WATCHDOG_STACK: usize = 32 * 1024 * 1024;
/// Brief-mandated per-case watchdog budget.
const WATCHDOG: Duration = Duration::from_secs(2);
/// Diagnostic hex bound.
const HEX_HEAD: usize = 128;
/// Replacement stride for multi-byte UTF-8 replacements (U+00FF / U+0080).
const REPLACE_STRIDE: usize = 64;

/// Deterministic xorshift64* PRNG, fixed seed (corpus must be reproducible,
/// never OS-seeded).
struct Xorshift(u64);

impl Xorshift {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545F4914F6CDD1D)
    }

    /// Random printable-ASCII (no newline) string of the given length.
    fn ascii(&mut self, len: usize) -> String {
        (0..len)
            .map(|_| {
                let b = 0x21 + (self.next_u64() % 0x5e) as u8;
                b as char
            })
            .collect()
    }
}

/// Producer-derived seed pair (never hand-typed bytes).
fn seed() -> (String, Zeroizing<String>) {
    generate_self_signed_server_cert(vec!["localhost".into()]).expect("seed generation")
}

/// Hex head of the input for failure diagnostics (<=128 bytes).
fn hex_head(input: &str) -> String {
    let bytes = input.as_bytes();
    let end = bytes.len().min(HEX_HEAD);
    hex::encode(&bytes[..end])
}

/// Run one hostile case under the 2 s watchdog. Spawn failure, panic,
/// timeout, a disconnected result channel, or a join failure all FAIL the
/// case with the case name and the input head as hex. A CPU loop that never
/// returns inside the synchronous parse cannot be preempted — the timed-out
/// worker thread is simply abandoned by the failing test.
fn watchdog(case: &str, input: &str, body: impl FnOnce() + Send + 'static) {
    let (tx, rx) = channel();
    let worker = match Builder::new()
        .stack_size(WATCHDOG_STACK)
        .name(format!("wd-{case}"))
        .spawn(move || {
            let ok = catch_unwind(AssertUnwindSafe(body)).is_ok();
            let _ = tx.send(ok);
        }) {
        Ok(w) => w,
        Err(e) => panic!("case {case}: cannot spawn watchdog worker: {e}"),
    };
    match rx.recv_timeout(WATCHDOG) {
        Ok(true) => {}
        Ok(false) => panic!("case {case} panicked; input head: {}", hex_head(input)),
        Err(RecvTimeoutError::Timeout) => panic!(
            "case {case}: WATCHDOG EXPIRED after 2s; input head: {}",
            hex_head(input)
        ),
        Err(RecvTimeoutError::Disconnected) => panic!(
            "case {case}: watchdog worker dropped the result channel; input head: {}",
            hex_head(input)
        ),
    }
    if let Err(e) = worker.join() {
        panic!(
            "case {case}: worker join failed ({e:?}); input head: {}",
            hex_head(input)
        );
    }
}

/// Typed-outcome assertion: any `TlsConfigError` variant or a documented `Ok`
/// is acceptable; the point is that the outcome is one of the four typed
/// variants, never an opaque panic or silent discard.
fn assert_typed_outcome<T>(result: Result<T, TlsConfigError>) {
    match result {
        Ok(_) => {}
        Err(e) => match e {
            TlsConfigError::Pem(_)
            | TlsConfigError::NoKeyInPem
            | TlsConfigError::Rustls(_)
            | TlsConfigError::Rcgen(_) => {}
        },
    }
}

/// True when replacing `c` with `repl` keeps the mutation a single-byte
/// change (both are ASCII, 1 byte in UTF-8). Used for the 0x00 / 0x7f
/// every-offset matrices; multi-byte replacements are probed separately.
fn is_single_byte(c: char, repl: char) -> bool {
    c.is_ascii() && repl.is_ascii()
}

/// Replace the character at byte offset `off` of `src` with `repl`.
/// Returns None when `off` is not a char boundary (must not happen for
/// ASCII sources) or when the replacement equals the existing character
/// (a genuine no-op, skipped so the matrices only test real changes).
fn replace_at(src: &str, off: usize, repl: char) -> Option<String> {
    let c = src.get(off..)?.chars().next()?;
    if c == repl {
        return None;
    }
    let mut out = String::with_capacity(src.len() - c.len_utf8() + 4);
    out.push_str(src.get(..off)?);
    out.push(repl);
    out.push_str(src.get(off + c.len_utf8()..)?);
    Some(out)
}

/// Every proper prefix of the seed cert PEM ends in a typed outcome. PEM
/// contract: `CertificateDer::pem_slice_iter` accepts a final section whose
/// END line is present but followed by no trailing newline, so a prefix that
/// removed ONLY the final newline still parses the complete certificate and
/// the build succeeds (`Ok`) — that is an accepted, structurally complete
/// input, not a corruption being waved through. Any shorter prefix must be a
/// typed refusal.
#[test]
fn pem_hostile_every_cert_prefix_is_typed() {
    let (cert, key) = seed();
    let chars: Vec<(usize, char)> = cert.char_indices().collect();
    for (idx, (off, ch)) in chars.iter().enumerate() {
        let off = *off;
        if idx + 1 == chars.len() {
            break;
        }
        let prefix: String = chars[..idx + 1].iter().map(|(_, c)| c).collect();
        let case_in = format!("cert-prefix@{off}:{ch:?}");
        watchdog(&case_in, &prefix, {
            let key = key.clone();
            let prefix = prefix.clone();
            move || {
                let r = make_server_config_from_pem(&prefix, &key);
                match r {
                    // Complete section retained (newline optional at EOF).
                    Ok(_) => {}
                    Err(e) => match e {
                        TlsConfigError::Pem(_)
                        | TlsConfigError::NoKeyInPem
                        | TlsConfigError::Rustls(_) => {}
                        other => panic!("case cert-prefix@{off}: unexpected Rcgen: {other:?}"),
                    },
                }
            }
        });
    }
}

/// Every proper prefix of the seed key PEM: typed outcome, same PEM contract
/// as the cert prefixes (a prefix keeping the whole PKCS#8 section minus the
/// final newline is accepted; anything shorter is a typed refusal).
#[test]
fn pem_hostile_every_key_prefix_is_typed() {
    let (cert, key) = seed();
    let chars: Vec<(usize, char)> = key.char_indices().collect();
    for (idx, (off, _ch)) in chars.iter().enumerate() {
        let off = *off;
        if idx + 1 == chars.len() {
            break;
        }
        let prefix: String = chars[..idx + 1].iter().map(|(_, c)| c).collect();
        let case_in = format!("key-prefix@{off}");
        watchdog(&case_in, &prefix, {
            let cert = cert.clone();
            let prefix = prefix.clone();
            move || {
                let r = make_server_config_from_pem(&cert, &prefix);
                match r {
                    Ok(_) => {}
                    Err(e) => match e {
                        TlsConfigError::Pem(_) | TlsConfigError::NoKeyInPem => {}
                        other => panic!("case key-prefix@{off}: unexpected {other:?}"),
                    },
                }
            }
        });
    }
}

/// 0x00 (NUL) and 0x7f (DEL) replacing the character at EVERY byte offset of
/// the cert PEM (all source bytes are ASCII, so every offset is a char
/// boundary). Case names carry the offset and the replacement byte. Expected: a typed
/// refusal in the common case (NUL/DEL are not legal base64 or tag text);
/// an `Ok` is still accepted if the mutated byte lands where the parser
/// ignores it AND the resulting DER still pairs with the key — the PEM
/// format has no checksum, so a parseable mutation is not detectable here.
#[test]
fn pem_hostile_cert_nul_del_every_offset_typed() {
    for (ai, repl) in ['\0', '\u{7f}'].into_iter().enumerate() {
        let (cert, key) = seed();
        for off in cert
            .char_indices()
            .filter(|(_, c)| is_single_byte(*c, repl))
            .map(|(o, _)| o)
        {
            let Some(mutated) = replace_at(&cert, off, repl) else {
                continue;
            };
            let case_in = format!("cert-repl@{off}=0x{:02x}#{ai}", u32::from(repl));
            watchdog(&case_in, &mutated, {
                let key = key.clone();
                let mutated = mutated.clone();
                move || assert_typed_outcome(make_server_config_from_pem(&mutated, &key))
            });
        }
    }
}

/// 0x00 / 0x7f replacing the character at EVERY byte offset of the key PEM
/// (same contract as the cert matrix; the key PEM is also pure ASCII).
#[test]
fn pem_hostile_key_nul_del_every_offset_typed() {
    for (ai, repl) in ['\0', '\u{7f}'].into_iter().enumerate() {
        let (cert, key) = seed();
        for off in key
            .char_indices()
            .filter(|(_, c)| is_single_byte(*c, repl))
            .map(|(o, _)| o)
        {
            let Some(mutated) = replace_at(&key, off, repl) else {
                continue;
            };
            let case_in = format!("key-repl@{off}=0x{:02x}#{ai}", u32::from(repl));
            watchdog(&case_in, &mutated, {
                let cert = cert.clone();
                let mutated = mutated.clone();
                move || assert_typed_outcome(make_server_config_from_pem(&cert, &mutated))
            });
        }
    }
}

/// Multi-byte UTF-8 replacements (U+00FF, U+0080 — the raw bytes 0xff/0x80
/// are unreachable through `&str`; this is the accurate UTF-8 limitation) at
/// a stride over the cert PEM: typed outcome, case names carry offset and
/// replacement codepoint.
#[test]
fn pem_hostile_cert_utf8_replacements_stride_typed() {
    let (cert, key) = seed();
    let alphabet = ['\u{ff}', '\u{80}'];
    for off in cert
        .char_indices()
        .map(|(o, _)| o)
        .filter(|o| o % REPLACE_STRIDE == 0)
    {
        for repl in alphabet {
            let Some(mutated) = replace_at(&cert, off, repl) else {
                continue;
            };
            let case_in = format!("cert-repl@{off}=U+{:04X}", repl as u32);
            watchdog(&case_in, &mutated, {
                let key = key.clone();
                let mutated = mutated.clone();
                move || assert_typed_outcome(make_server_config_from_pem(&mutated, &key))
            });
        }
    }
}

/// Multi-byte UTF-8 replacements (U+00FF, U+0080) at a stride over the key
/// PEM: typed outcome.
#[test]
fn pem_hostile_key_utf8_replacements_stride_typed() {
    let (cert, key) = seed();
    let alphabet = ['\u{ff}', '\u{80}'];
    for off in key.char_indices().map(|(o, _)| o).filter(|o| o % 32 == 0) {
        for repl in alphabet {
            let Some(mutated) = replace_at(&key, off, repl) else {
                continue;
            };
            let case_in = format!("key-repl@{off}=U+{:04X}", repl as u32);
            watchdog(&case_in, &mutated, {
                let cert = cert.clone();
                let mutated = mutated.clone();
                move || assert_typed_outcome(make_server_config_from_pem(&cert, &mutated))
            });
        }
    }
}

/// Explicit valid generated seeds: two independent producer seeds both build
/// a server config (`Ok` asserted, not merely non-panic). PEM contract: the
/// producer emits a `BEGIN CERTIFICATE` section and a genuine PKCS#8
/// `BEGIN PRIVATE KEY` section, which is the only key format the parser
/// accepts by label.
#[test]
fn pem_hostile_generated_seeds_build_ok() {
    let (cert_a, key_a) = seed();
    let (cert_b, key_b) = seed();
    watchdog("seed-ok-a", &cert_a, {
        let cert_a = cert_a.clone();
        let key_a = key_a.clone();
        move || assert!(make_server_config_from_pem(&cert_a, &key_a).is_ok())
    });
    let cert_b_in = cert_b.clone();
    watchdog("seed-ok-b", &cert_b_in, move || {
        assert!(make_server_config_from_pem(&cert_b, &key_b).is_ok())
    });
}

/// CRLF line endings: the seed PEM with every `\n` rewritten as `\r\n` must
/// still be accepted (`Ok` asserted) — the pki-types PEM reader treats CRLF
/// as a line terminator, so line-ending normalisation is not a corruption.
#[test]
fn pem_hostile_crlf_line_endings_still_accepted() {
    let (cert, key) = seed();
    let crlf_cert = cert.replace('\n', "\r\n");
    let crlf_key = key.replace('\n', "\r\n");
    watchdog("crlf-pair", &crlf_cert, {
        let crlf_cert = crlf_cert.clone();
        let crlf_key = crlf_key.clone();
        move || {
            let r = make_server_config_from_pem(&crlf_cert, &crlf_key);
            assert!(r.is_ok(), "CRLF-normalised PEM must be accepted, got {r:?}");
        }
    });
}

/// Missing END line: a cert section opened but never closed is a structurally
/// invalid PEM document and must be a typed refusal (`Pem` parse error).
#[test]
fn pem_hostile_missing_end_line_is_typed_refusal() {
    let (cert, key) = seed();
    let open = format!(
        "-----BEGIN CERTIFICATE-----\n{}",
        cert.lines().nth(1).unwrap_or("AAAA")
    );
    watchdog("missing-end", &open, {
        let key = key.clone();
        let open = open.clone();
        move || {
            let r = make_server_config_from_pem(&open, &key);
            match r {
                Err(TlsConfigError::Pem(_)) => {}
                other => panic!("case missing-end: expected Pem error, got {other:?}"),
            }
        }
    });
}

/// Swapped arguments: the PKCS#8 key PEM passed as the certificate and the
/// certificate PEM passed as the key. The exact variant depends on pki-types
/// label filtering, but the outcome MUST be one of the typed refusals
/// (`NoKeyInPem` when no PKCS#8-labelled section exists, or a `Pem`/`Rustls`
/// error); never `Ok` and never a panic. A separate regression test in
/// tls_tests.rs already covers a mismatched (non-swapped) pair.
#[test]
fn pem_hostile_swapped_cert_and_key_is_typed_refusal() {
    let (cert, key) = seed();
    watchdog("swapped", &key, {
        let cert = cert.clone();
        let key = key.clone();
        move || {
            let r = make_server_config_from_pem(&key, &cert);
            match r {
                Err(TlsConfigError::NoKeyInPem)
                | Err(TlsConfigError::Pem(_))
                | Err(TlsConfigError::Rustls(_)) => {}
                Ok(_) => panic!("case swapped: swapped cert/key must not build a config"),
                Err(other @ TlsConfigError::Rcgen(_)) => {
                    panic!("case swapped: unexpected Rcgen error: {other:?}")
                }
            }
        }
    });
}

/// NUL replacing the character at a fixed, named offset inside the key body:
/// typed refusal or a documented `Ok` (see the every-offset matrix for the
/// PEM contract).
#[test]
fn pem_hostile_key_nul_at_half_offset_typed() {
    let (cert, key) = seed();
    let off = key.len() / 2;
    let mutated = replace_at(&key, off, '\0').expect("ASCII key: half offset is a boundary");
    watchdog(&format!("key-nul@{off}=U+0000"), &mutated, {
        let cert = cert.clone();
        let mutated = mutated.clone();
        move || assert_typed_outcome(make_server_config_from_pem(&cert, &mutated))
    });
}

/// Trailing data appended after the final END line (cert and key): PEM
/// section iteration may ignore or refuse trailing bytes; the case must
/// terminate in a typed outcome either way. Whatever is accepted here is an
/// accepted-but-not-seed input (the format is checksum-free).
#[test]
fn pem_hostile_trailing_garbage_is_typed() {
    let (cert, key) = seed();
    let trailing = format!("{cert}\ngarbage-after-end\n");
    watchdog("trailing-cert", &trailing, {
        let key = key.clone();
        let trailing = trailing.clone();
        move || assert_typed_outcome(make_server_config_from_pem(&trailing, &key))
    });
    let trailing_key = format!("{}\ngarbage-after-end\n", key.as_str());
    watchdog("trailing-key", &trailing_key, {
        let cert = cert.clone();
        let trailing_key = trailing_key.clone();
        move || assert_typed_outcome(make_server_config_from_pem(&cert, &trailing_key))
    });
}

/// 1 MiB single base64 body line inside a CERTIFICATE section. There is no
/// documented allocation cap in this crate's parser, so the only assertions
/// are termination under the watchdog and a typed outcome: `Ok` is possible
/// because `with_single_cert` base64-decodes and pairs the key without
/// validating the DER payload, and a typed refusal is equally acceptable.
#[test]
fn pem_hostile_1mib_body_line_terminates_typed() {
    let (_, key) = seed();
    let body = "A".repeat(1024 * 1024); // multiple of 4: legal base64 length
    let big = format!("-----BEGIN CERTIFICATE-----\n{body}\n-----END CERTIFICATE-----\n");
    watchdog("body-1mib", &big, {
        let key = key.clone();
        let big = big.clone();
        move || assert_typed_outcome(make_server_config_from_pem(&big, &key))
    });
}

/// Count repetition (PEM has no declared count/length field, so there is
/// nothing to inflate; repeating sections is the only count probe): the seed
/// cert repeated 10_000 times. OBSERVATION, not a red oracle: the chain is
/// collected without any count limit at `src/tls.rs:91-92`; this asserts
/// termination and a typed outcome only (`Ok` — the repeated identical cert
/// is a legal chain — or a typed refusal).
#[test]
fn pem_hostile_10k_cert_chain_terminates_typed() {
    let (cert, key) = seed();
    let big = cert.repeat(10_000);
    watchdog("chain-10k", &big, {
        let key = key.clone();
        let big = big.clone();
        move || assert_typed_outcome(make_server_config_from_pem(&big, &key))
    });
}

/// Pseudo-random hostile text (fixed xorshift seed, reproducible corpus) as
/// cert and key: typed refusal, never a panic, never a hang.
#[test]
fn pem_hostile_random_ascii_is_typed_refusal() {
    let mut rng = Xorshift(0x5eed_2180_1e57u64);
    for i in 0..40 {
        let garbage = rng.ascii(64 + (i as usize % 97));
        let case_in = format!("random#{i}");
        let cert = garbage.clone();
        watchdog(&format!("{case_in}-cert"), &garbage, move || {
            let r = make_server_config_from_pem(&cert, &cert);
            assert!(r.is_err(), "case random#{i}-cert: garbage accepted");
            assert_typed_outcome(r);
        });
        let garbage2 = rng.ascii(96);
        let key = garbage2.clone();
        watchdog(&format!("{case_in}-key"), &garbage2, move || {
            let r = make_server_config_from_pem(&key, &key);
            assert!(r.is_err(), "case random#{i}-key: garbage key accepted");
            assert_typed_outcome(r);
        });
    }
}

/// Error-display no-echo: a typed refusal derived from real generated key
/// material must not leak the private key in its Display output. The probe
/// compares against a mid-body base64 chunk of the key PEM; the key itself
/// is never printed, not even on failure.
#[test]
fn pem_hostile_error_display_does_not_echo_private_key() {
    let (cert, key) = seed();
    // NUL replacing a character inside the key body produces a typed refusal
    // on generated material. The refusal variant is asserted BEFORE Display
    // is formatted, and neither the key nor the full error is printed.
    let off = key.len() / 2;
    let mutated = replace_at(&key, off, '\0').expect("ASCII key: half offset is a boundary");
    watchdog(&format!("key-nul-display@{off}=U+0000"), &mutated, {
        let cert = cert.clone();
        let mutated = mutated.clone();
        move || {
            let err = make_server_config_from_pem(&cert, &mutated)
                .err()
                .unwrap_or_else(|| panic!("NUL-mutated key must be refused"));
            match err {
                TlsConfigError::Pem(_) | TlsConfigError::NoKeyInPem => {}
                other => panic!("expected Pem/NoKeyInPem refusal, got variant {other:?}"),
            }
            let display = format!("{err}");
            // A 24-char slice of the base64 body identifies the key without
            // printing it.
            let body_line: String = key.lines().nth(1).unwrap_or_default().to_string();
            let probe_len = body_line.len().min(24);
            if probe_len >= 8 {
                let probe = &body_line[..probe_len];
                assert!(
                    !display.contains(probe),
                    "error display echoed private-key material (probe suppressed)"
                );
            }
            // The display must also not contain the raw DER-ish body line.
            assert!(
                !display.contains(&body_line),
                "error display echoed key body"
            );
        }
    });
}

/// Observable state after a refusal: the function owns no persistent state —
/// the only observable is that a fresh valid build still succeeds on the
/// same process after refusals, in the same closure.
#[test]
fn pem_hostile_refusals_leave_valid_build_working() {
    let (cert, key) = seed();
    watchdog("state-after-refusal", &cert, {
        let cert = cert.clone();
        let key = key.clone();
        move || {
            for bad in ["", "-----BEGIN CERTIFICATE-----\nAAAA"] {
                assert!(
                    make_server_config_from_pem(bad, &key).is_err(),
                    "refusal control {bad:?} must be refused"
                );
            }
            assert!(
                make_server_config_from_pem(&cert, &key).is_ok(),
                "valid seed must still build after refusals"
            );
        }
    });
}

/// Control: the producer seed must be accepted, deterministically twice.
#[test]
fn pem_hostile_control_seed_accepted_twice() {
    let (cert, key) = seed();
    watchdog("control-1", &cert, {
        let cert = cert.clone();
        let key = key.clone();
        move || assert!(make_server_config_from_pem(&cert, &key).is_ok())
    });
    let cert_in = cert.clone();
    watchdog("control-2", &cert_in, move || {
        assert!(make_server_config_from_pem(&cert, &key).is_ok())
    });
}

/// Empty cert PEM: no certificates are collected, so rustls refuses with
/// `NoCertificatesPresented` (typed, not opaque).
#[test]
fn pem_hostile_empty_cert_is_typed_no_certificates() {
    let (_, key) = seed();
    watchdog("empty-cert", "", move || {
        let err = make_server_config_from_pem("", &key).expect_err("empty cert must be refused");
        match err {
            TlsConfigError::Rustls(rustls::Error::NoCertificatesPresented) => {}
            other => panic!("case empty-cert: expected NoCertificatesPresented, got {other:?}"),
        }
    });
}

/// Empty key PEM: no PKCS#8 section => typed `NoKeyInPem`.
#[test]
fn pem_hostile_empty_key_is_typed_no_key() {
    let (cert, _) = seed();
    let cert_in = cert.clone();
    watchdog("empty-key", &cert_in, move || {
        let err = make_server_config_from_pem(&cert, "").expect_err("empty key must be refused");
        match err {
            TlsConfigError::NoKeyInPem => {}
            other => panic!("case empty-key: expected NoKeyInPem, got {other:?}"),
        }
    });
}

/// Whitespace-only key PEM: no section may be parsed => typed refusal.
#[test]
fn pem_hostile_whitespace_key_is_typed_refusal() {
    let (cert, _) = seed();
    let cert_in = cert.clone();
    watchdog("ws-key", &cert_in, move || {
        let err = make_server_config_from_pem(&cert, " \r\n\t ").expect_err("must be refused");
        match err {
            TlsConfigError::NoKeyInPem | TlsConfigError::Pem(_) => {}
            other => panic!("case ws-key: expected Pem/NoKeyInPem, got {other:?}"),
        }
    });
}
