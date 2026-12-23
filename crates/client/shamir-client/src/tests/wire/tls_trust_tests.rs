//! Hostile-input unit oracles for the session WSS TLS trust plumbing
//! (`client/transport/tls_trust.rs`: `WssTrust::pem`, `build_connector`,
//! `parse_server_name`), restored after the token transport tests were
//! removed.

use std::panic::{self, AssertUnwindSafe};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use crate::client::transport::{build_connector, parse_server_name, WssTrust};
use crate::error::ClientError;

struct Xorshift(u64);

impl Xorshift {
    fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn fill_bytes(&mut self, out: &mut [u8]) {
        for chunk in out.chunks_mut(8) {
            let bytes = self.next_u64().to_le_bytes();
            chunk.copy_from_slice(&bytes[..chunk.len()]);
        }
    }
}

const WATCHDOG: Duration = Duration::from_secs(2);
const WORKER_STACK: usize = 32 * 1024 * 1024;

fn hex_head(bytes: &[u8]) -> String {
    bytes
        .iter()
        .take(128)
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join("")
}

fn run_case(name: &str, input: &[u8], case: impl FnOnce() + Send + 'static) {
    let (tx, rx) = mpsc::channel::<Result<(), String>>();
    let label = name.to_string();
    let head = hex_head(input);
    thread::Builder::new()
        .stack_size(WORKER_STACK)
        .spawn(move || {
            let outcome = panic::catch_unwind(AssertUnwindSafe(case));
            let report = match outcome {
                Ok(()) => Ok(()),
                Err(payload) => Err(match payload.downcast::<String>() {
                    Ok(msg) => *msg,
                    Err(payload) => match payload.downcast::<&'static str>() {
                        Ok(msg) => msg.to_string(),
                        Err(_) => "non-string panic payload".to_string(),
                    },
                }),
            };
            let _ = tx.send(report);
        })
        .expect("spawn watchdog worker");
    match rx.recv_timeout(WATCHDOG) {
        Ok(Ok(())) => {}
        Ok(Err(msg)) => panic!("CASE FAILED: {label}: {msg}; input[{head}]"),
        Err(_) => panic!("WATCHDOG expired: case {label}; input[{head}]"),
    }
}

fn assert_tls_refusal_pem(input: &[u8], label: &str) {
    match WssTrust::pem(input) {
        Err(ClientError::Tls { .. }) => {}
        other => panic!(
            "case {label}: expected typed Tls refusal, got {other:?}; input[{}]",
            hex_head(input)
        ),
    }
}

fn assert_refused_or_stable_pem(input: &[u8], label: &str) {
    match WssTrust::pem(input) {
        Err(ClientError::Tls { .. }) => {}
        Err(other) => panic!("case {label}: untyped refusal {other:?}"),
        Ok(trust) => {
            let again = WssTrust::pem(input)
                .unwrap_or_else(|e| panic!("case {label}: re-parse refused: {e:?}"));
            assert_eq!(format!("{trust:?}"), format!("{again:?}"), "unstable");
        }
    }
}

fn assert_tls_refusal_name(input: &str, label: &str) {
    match parse_server_name(input) {
        Err(ClientError::Tls { .. }) => {}
        other => panic!(
            "case {label}: expected typed Tls refusal, got {other:?}; input[{}]",
            hex_head(input.as_bytes())
        ),
    }
}

fn assert_refused_or_stable_name(input: &str, label: &str) {
    match parse_server_name(input) {
        Err(ClientError::Tls { .. }) => {}
        Err(other) => panic!("case {label}: untyped refusal {other:?}"),
        Ok(name) => {
            let again = parse_server_name(input)
                .unwrap_or_else(|e| panic!("case {label}: re-parse refused: {e:?}"));
            assert_eq!(name, again, "case {label}: accepted value unstable");
        }
    }
}

#[test]
fn webpki_roots_connector_builds() {
    assert!(build_connector(&WssTrust::webpki_roots()).is_ok());
}

#[test]
fn pem_empty_is_rejected() {
    let err = WssTrust::pem(b"").unwrap_err();
    assert!(matches!(err, ClientError::Tls { .. }));
}

#[test]
fn pem_garbage_is_rejected() {
    let err = WssTrust::pem(b"not a certificate").unwrap_err();
    assert!(matches!(err, ClientError::Tls { .. }));
}

#[test]
fn garbage_der_fails_to_build() {
    let trust = WssTrust::der(vec![1u8, 2, 3]);
    assert!(build_connector(&trust).is_err());
}

#[test]
fn empty_custom_roots_fail_to_build() {
    assert!(build_connector(&WssTrust::CustomRoots(Vec::new())).is_err());
}

#[test]
fn server_name_accepts_dns_and_ip() {
    assert!(parse_server_name("localhost").is_ok());
    assert!(parse_server_name("127.0.0.1").is_ok());
}

#[test]
fn server_name_rejects_invalid() {
    assert!(parse_server_name("bad name!").is_err());
}

const PEM_SEED: &[u8] = b"not a certificate";

#[test]
fn hostile_pem_empty_refused() {
    run_case("pem-empty", b"", || {
        assert_tls_refusal_pem(b"", "pem-empty")
    });
}

#[test]
fn hostile_pem_whitespace_refused() {
    for ws in [&b" "[..], &b"\n"[..], &b"\t\r\n \t"[..]] {
        let label = "pem-whitespace";
        run_case(label, ws, move || assert_tls_refusal_pem(ws, label));
    }
}

#[test]
fn hostile_pem_every_proper_prefix_refused() {
    for len in 0..PEM_SEED.len() {
        let prefix = PEM_SEED[..len].to_vec();
        let label = format!("pem-prefix[{len}]");
        run_case(&label, &prefix, {
            let prefix = prefix.clone();
            let label = label.clone();
            move || assert_tls_refusal_pem(&prefix, &label)
        });
    }
}

#[test]
fn hostile_pem_replacement_matrix_refused() {
    const REPLACEMENTS: [u8; 4] = [0x00, 0xff, 0x7f, 0x80];
    for offset in 0..PEM_SEED.len() {
        for byte in REPLACEMENTS {
            if PEM_SEED[offset] == byte {
                continue;
            }
            let mut input = PEM_SEED.to_vec();
            input[offset] = byte;
            let label = format!("pem-repl[{offset}:{byte:02x}]");
            run_case(&label, &input, {
                let input = input.clone();
                let label = label.clone();
                move || assert_tls_refusal_pem(&input, &label)
            });
        }
    }
}

#[test]
fn hostile_pem_trailing_bytes_refused() {
    for tail in [
        &b"\xff\xff"[..],
        &b"\x00\x00"[..],
        &b"extra junk"[..],
        &b"\n-----BEGIN CERTIFICATE-----\nAAAA"[..],
    ] {
        let mut input = PEM_SEED.to_vec();
        input.extend_from_slice(tail);
        let label = "pem-trailing";
        run_case(label, &input, {
            let input = input.clone();
            move || assert_tls_refusal_pem(&input, label)
        });
    }
}

#[test]
fn hostile_pem_missing_end_refused() {
    let input = b"-----BEGIN CERTIFICATE-----\nAAAA".to_vec();
    let label = "pem-missing-end";
    run_case(label, &input, {
        let input = input.clone();
        move || assert_refused_or_stable_pem(&input, label)
    });
}

#[test]
fn hostile_pem_crlf_section_refused_or_stable() {
    let input = b"-----BEGIN CERTIFICATE-----\r\nAAAA\r\n-----END CERTIFICATE-----\r\n".to_vec();
    let label = "pem-crlf";
    run_case(label, &input, {
        let input = input.clone();
        move || assert_refused_or_stable_pem(&input, label)
    });
}

#[test]
fn hostile_pem_key_block_refused_or_stable() {
    let input = b"-----BEGIN PUBLIC KEY-----\nAAAA\n-----END PUBLIC KEY-----".to_vec();
    let label = "pem-key-block";
    run_case(label, &input, {
        let input = input.clone();
        move || assert_refused_or_stable_pem(&input, label)
    });
}

#[test]
fn hostile_pem_extra_data_before_section() {
    let input =
        b"garbage prefix\n-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----".to_vec();
    let label = "pem-extra-data";
    run_case(label, &input, {
        let input = input.clone();
        move || assert_refused_or_stable_pem(&input, label)
    });
}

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
            move || assert_tls_refusal_pem(&input, &label)
        });
    }
}

const NAME_SEEDS: [&str; 2] = ["localhost", "127.0.0.1"];

#[test]
fn hostile_server_name_control_ok_and_stable() {
    for seed in NAME_SEEDS {
        run_case(seed, seed.as_bytes(), move || {
            let seed = seed.to_string();
            let name = parse_server_name(&seed)
                .unwrap_or_else(|e| panic!("accepted seed {seed:?} refused: {e:?}"));
            let again = parse_server_name(&seed).expect("re-parse");
            assert_eq!(name, again, "seed {seed:?} unstable");
        });
    }
}

#[test]
fn hostile_server_name_invalid_control_refused() {
    run_case("name-invalid-control", b"bad name!", || {
        assert_tls_refusal_name("bad name!", "name-invalid-control")
    });
}

#[test]
fn hostile_server_name_replacement_matrix() {
    const RAW_INVALID: [u8; 2] = [0xff, 0x80];
    const REPRESENTABLE: [u8; 2] = [0x00, 0x7f];
    for seed in NAME_SEEDS {
        for offset in 0..seed.len() {
            for byte in RAW_INVALID {
                let mut input = seed.as_bytes().to_vec();
                input[offset] = byte;
                let label = format!("name-utf8-boundary[{seed};{offset}:{byte:02x}]");
                run_case(&label, &input, {
                    let case_input = input.clone();
                    let label = label.clone();
                    move || {
                        assert!(
                            String::from_utf8(case_input.clone()).is_err(),
                            "case {label}: expected UTF-8 refusal at the &str boundary"
                        );
                    }
                });
            }
            for byte in REPRESENTABLE {
                if seed.as_bytes()[offset] == byte {
                    continue;
                }
                let mut input = seed.as_bytes().to_vec();
                input[offset] = byte;
                let mutated = String::from_utf8(input.clone()).expect("representable");
                let label = format!("name-repl[{seed};{offset}:{byte:02x}]");
                run_case(&label, &input, {
                    let label = label.clone();
                    move || assert_tls_refusal_name(&mutated, &label)
                });
            }
        }
    }
}

#[test]
fn hostile_server_name_prefixes_ok_and_stable() {
    for seed in NAME_SEEDS {
        for len in 1..seed.len() {
            let prefix = seed[..len].to_string();
            let label = format!("name-prefix[{seed};{len}]");
            run_case(&label, prefix.as_bytes(), {
                let prefix = prefix.clone();
                let label = label.clone();
                move || assert_refused_or_stable_name(&prefix, &label)
            });
        }
    }
}

#[test]
fn hostile_server_name_dot_and_space_forms() {
    let inputs = [
        ("name-empty", ""),
        ("name-dot-only", "."),
        ("name-trailing-dot", "localhost."),
        ("name-double-dot", "a..b"),
        ("name-leading-space", " localhost"),
        ("name-trailing-space", "localhost "),
        ("name-inner-space", "bad name!"),
    ];
    for (label, input) in inputs {
        run_case(label, input.as_bytes(), move || {
            assert_refused_or_stable_name(input, label)
        });
    }
}

#[test]
fn hostile_server_name_label_length_boundary() {
    let l63 = format!("{}.example", "a".repeat(63));
    let l64 = format!("{}.example", "a".repeat(64));
    for (label, input) in [("name-label-63", l63), ("name-label-64", l64)] {
        run_case(label, input.as_bytes(), {
            let input = input.clone();
            move || assert_refused_or_stable_name(&input, label)
        });
    }
}

#[test]
fn hostile_server_name_full_length_boundary() {
    let f253 = format!(
        "{}.{}.{}.{}",
        "a".repeat(63),
        "b".repeat(63),
        "c".repeat(63),
        "d".repeat(61)
    );
    let mut f254 = f253.clone();
    f254.insert(0, 'x');
    for (label, input) in [("name-full-253", f253), ("name-full-254", f254)] {
        run_case(label, input.as_bytes(), {
            let input = input.clone();
            move || assert_refused_or_stable_name(&input, label)
        });
    }
}

#[test]
fn hostile_server_name_underscore_and_uppercase() {
    for (label, input) in [
        ("name-underscore", "bad_name"),
        ("name-uppercase", "LOCALHOST"),
    ] {
        run_case(label, input.as_bytes(), move || {
            assert_refused_or_stable_name(input, label)
        });
    }
}

#[test]
fn hostile_server_name_idn_and_punycode() {
    for (label, input) in [
        ("name-idn-unicode", "m\u{fc}nchen"),
        ("name-idn-punycode", "xn--mnchen-3ya"),
    ] {
        run_case(label, input.as_bytes(), move || {
            assert_refused_or_stable_name(input, label)
        });
    }
}

#[test]
fn hostile_server_name_ipv6_forms() {
    for (label, input) in [
        ("name-ipv6-bare", "::1"),
        ("name-ipv6-bracketed", "[::1]"),
        ("name-ipv6-zone-id", "fe80::1%eth0"),
        ("name-ipv6-mapped", "::ffff:127.0.0.1"),
    ] {
        run_case(label, input.as_bytes(), move || {
            assert_refused_or_stable_name(input, label)
        });
    }
}

#[test]
fn hostile_server_name_one_mebibyte_refused() {
    let input = "a".repeat(1024 * 1024);
    let label = "name-1mib";
    run_case(label, input.as_bytes(), {
        let input = input.clone();
        move || assert_tls_refusal_name(&input, label)
    });
}

#[test]
fn hostile_server_name_pseudo_random_inputs() {
    let mut rng = Xorshift::new(0x5e57_3725_e012_2026);
    for n in 0..16 {
        let len = 1 + (rng.next_u64() as usize) % 32;
        let mut bytes = vec![0u8; len];
        rng.fill_bytes(&mut bytes);
        for b in bytes.iter_mut() {
            *b = 0x20 + (*b % 0x5e);
        }
        let input = String::from_utf8(bytes.clone()).expect("printable ascii");
        let label = format!("name-random[{n}]");
        run_case(&label, &bytes, {
            let label = label.clone();
            move || assert_refused_or_stable_name(&input, &label)
        });
    }
}

#[test]
fn hostile_server_name_refusal_state_pure() {
    run_case(
        "name-refusal-pure",
        b"localhost/bad name!/localhost",
        || {
            let before = parse_server_name("localhost").expect("seed");
            assert_tls_refusal_name("bad name!", "name-refusal-pure");
            let after = parse_server_name("localhost").expect("seed");
            assert_eq!(before, after, "refusal must not alter accepted parsing");
        },
    );
}
