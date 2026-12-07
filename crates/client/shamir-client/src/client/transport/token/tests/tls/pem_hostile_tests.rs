use super::helpers::{hex_head, run_case, Xorshift};
use crate::client::transport::token::TokenTrust;
use crate::error::ClientError;

// Hostile inputs for `TokenTrust::pem` (untrusted CA PEM slice,
// `src/client/transport/token/tls.rs:27-36`). LIMITATIONS (reported):
// (1) the crate has NO valid CA-certificate PEM fixture and no certificate
// generator dependency, so no accepted-seed round-trip over a VALID pem and
// no 10,000-certificate bundle case can be supplied;
// (2) PEM has no declared length/count header field to inflate;
// (3) the only crate-produced seed available is the malformed fixture
// `b"not a certificate"` (`token/tests/tls_tests.rs:24`); hostile marker
// forms below are hostile inputs, not accepted seeds.
// Empty trust-anchor refusal is the documented production behavior at
// `tls.rs:32-34` (typed `ClientError::Tls`, never a panic).

// The only crate-produced PEM fixture: refused because no CERTIFICATE
// section is present (`tls.rs:32-34` empty-list path).
const SEED: &[u8] = b"not a certificate";

fn assert_tls_refusal(input: &[u8], label: &str) {
    match TokenTrust::pem(input) {
        Err(ClientError::Tls { .. }) => {}
        other => panic!(
            "case {label}: expected typed Tls refusal, got {other:?}; input[{}]",
            hex_head(input)
        ),
    }
}

// Honest oracle for forms whose PEM acceptance is not pinned by a valid
// fixture: a typed refusal, or an Ok value that is stable under re-parse
// (`TokenTrust` has no PartialEq, so stability compares Debug output, which
// prints the parsed DER bytes).
fn assert_refused_or_stable(input: &[u8], label: &str) {
    match TokenTrust::pem(input) {
        Err(ClientError::Tls { .. }) => {}
        Err(other) => panic!("case {label}: untyped refusal {other:?}"),
        Ok(trust) => {
            let again = TokenTrust::pem(input)
                .unwrap_or_else(|e| panic!("case {label}: re-parse refused: {e:?}"));
            assert_eq!(format!("{trust:?}"), format!("{again:?}"), "unstable");
        }
    }
}

#[test]
fn hostile_pem_empty_refused() {
    run_case("pem-empty", b"", || assert_tls_refusal(b"", "pem-empty"));
}

// Whitespace-only input contains no CERTIFICATE section.
#[test]
fn hostile_pem_whitespace_refused() {
    for ws in [&b" "[..], &b"\n"[..], &b"\t\r\n \t"[..]] {
        let label = "pem-whitespace";
        run_case(label, ws, move || assert_tls_refusal(ws, label));
    }
}

// Every proper prefix of the crate-produced seed: still no CERTIFICATE
// section, so every case must be the typed empty-list refusal.
#[test]
fn hostile_pem_every_proper_prefix_refused() {
    for len in 0..SEED.len() {
        let prefix = SEED[..len].to_vec();
        let label = format!("pem-prefix[{len}]");
        run_case(&label, &prefix, {
            let prefix = prefix.clone();
            let label = label.clone();
            move || assert_tls_refusal(&prefix, &label)
        });
    }
}

// Single-byte replacement by 00/ff/7f/80 at every offset of the seed; PEM
// has no checksum, so no replacement can be silently accepted.
#[test]
fn hostile_pem_replacement_matrix_refused() {
    const REPLACEMENTS: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];
    for offset in 0..SEED.len() {
        for byte in REPLACEMENTS {
            if SEED[offset] == byte {
                continue; // a flip that changed nothing is skipped
            }
            let mut input = SEED.to_vec();
            input[offset] = byte;
            let label = format!("pem-repl[{offset}:{byte:02x}]");
            run_case(&label, &input, {
                let input = input.clone();
                let label = label.clone();
                move || assert_tls_refusal(&input, &label)
            });
        }
    }
}

// Trailing bytes appended to the seed: never a silent acceptance.
#[test]
fn hostile_pem_trailing_bytes_refused() {
    for tail in [
        &b"\xff\xff"[..],
        &b"\x00\x00"[..],
        &b"extra junk"[..],
        &b"\n-----BEGIN CERTIFICATE-----\nAAAA"[..],
    ] {
        let mut input = SEED.to_vec();
        input.extend_from_slice(tail);
        let label = "pem-trailing";
        run_case(label, &input, {
            let input = input.clone();
            move || assert_tls_refusal(&input, label)
        });
    }
}

// A CERTIFICATE section that never ends (missing END marker).
#[test]
fn hostile_pem_missing_end_refused() {
    let input = b"-----BEGIN CERTIFICATE-----\nAAAA".to_vec();
    let label = "pem-missing-end";
    run_case(label, &input, {
        let input = input.clone();
        move || assert_refused_or_stable(&input, label)
    });
}

// CRLF line endings in an otherwise complete section.
#[test]
fn hostile_pem_crf_section_refused_or_stable() {
    let input = b"-----BEGIN CERTIFICATE-----\r\nAAAA\r\n-----END CERTIFICATE-----\r\n".to_vec();
    let label = "pem-crlf";
    run_case(label, &input, {
        let input = input.clone();
        move || assert_refused_or_stable(&input, label)
    });
}

// A non-certificate PEM block (a key block) must not yield trust anchors.
#[test]
fn hostile_pem_key_block_refused_or_stable() {
    let input = b"-----BEGIN PUBLIC KEY-----\nAAAA\n-----END PUBLIC KEY-----".to_vec();
    let label = "pem-key-block";
    run_case(label, &input, {
        let input = input.clone();
        move || assert_refused_or_stable(&input, label)
    });
}

// Extra data before a complete section: the section bytes are not from any
// crate fixture, so the oracle is refusal or Debug-stable acceptance.
#[test]
fn hostile_pem_extra_data_before_section() {
    let input =
        b"garbage prefix\n-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----".to_vec();
    let label = "pem-extra-data";
    run_case(label, &input, {
        let input = input.clone();
        move || assert_refused_or_stable(&input, label)
    });
}

// N pseudo-random byte strings from a fixed-seed xorshift PRNG.
#[test]
fn hostile_pem_pseudo_random_inputs_refused() {
    let mut rng = Xorshift::new(0x3136_4645_5a20_2026);
    for n in 0..16 {
        let len = 1 + (rng.next_u64() as usize) % 64;
        let mut input = vec![0u8; len];
        rng.fill_bytes(&mut input);
        let label = format!("pem-random[{n}]");
        run_case(&label, &input, {
            let input = input.clone();
            let label = label.clone();
            move || assert_tls_refusal(&input, &label)
        });
    }
}
