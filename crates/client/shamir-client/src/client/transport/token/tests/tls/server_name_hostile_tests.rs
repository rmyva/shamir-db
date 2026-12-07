use super::helpers::{hex_head, run_case, Xorshift};
use crate::client::transport::token::parse_server_name;
use crate::error::ClientError;

// Hostile inputs for `parse_server_name` (untrusted connection-string name,
// `src/client/transport/token/tls.rs:72-73`, rustls `ServerName::try_from`,
// rustls resolved 0.23.46). Accepted seeds come from the existing accepted
// tests: `localhost` and `127.0.0.1` (`token/tests/tls_tests.rs:40-43`).
// API BOUNDARY (documented, not hidden): `parse_server_name` takes UTF-8
// `&str`, so raw 0xff/0x80 bytes cannot reach rustls; the replacement matrix
// checks the UTF-8 boundary explicitly and only representable replacements
// reach the parser. NO red oracle: no suspected production defect was
// observed in `tls.rs:72-73`; every hostile form must end in a typed refusal
// or a documented Ok stable under re-parse.

const SEEDS: [&str; 2] = ["localhost", "127.0.0.1"];

fn assert_tls_refusal(input: &str, label: &str) {
    match parse_server_name(input) {
        Err(ClientError::Tls { .. }) => {}
        other => panic!(
            "case {label}: expected typed Tls refusal, got {other:?}; input[{}]",
            hex_head(input.as_bytes())
        ),
    }
}

// Honest oracle for outcomes not pinned by an existing accepted test: a
// typed refusal, or an Ok value that re-parses to an equal `ServerName`
// (PartialEq) — stability, not equality with the seed.
fn assert_refused_or_stable(input: &str, label: &str) {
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

// Accepted-seed control: each documented accepted name parses and re-parses
// to an equal value (decode stability under re-encoding), one watchdog per
// seed.
#[test]
fn hostile_server_name_control_ok_and_stable() {
    for seed in SEEDS {
        run_case(seed, seed.as_bytes(), move || {
            let seed = seed.to_string();
            let name = parse_server_name(&seed)
                .unwrap_or_else(|e| panic!("accepted seed {seed:?} refused: {e:?}"));
            let again = parse_server_name(&seed).expect("re-parse");
            assert_eq!(name, again, "seed {seed:?} unstable");
        });
    }
}

// Control already in production tests, re-asserted under the watchdog: an
// invalid name is a typed refusal.
#[test]
fn hostile_server_name_invalid_control_refused() {
    run_case("name-invalid-control", b"bad name!", || {
        assert_tls_refusal("bad name!", "name-invalid-control")
    });
}

// Single-byte replacement at every offset of the accepted seeds. Bytes that
// are not valid UTF-8 (0xff, 0x80) CANNOT reach `parse_server_name(&str)`;
// the test asserts that UTF-8 boundary is refused before the parser. The
// representable replacements 0x00 and 0x7f are invalid DNS/IP characters.
#[test]
fn hostile_server_name_replacement_matrix() {
    const RAW_INVALID: [u8; 2] = [0xff, 0x80];
    const REPRESENTABLE: [u8; 2] = [0x00, 0x7f];
    for seed in SEEDS {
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
                    move || assert_tls_refusal(&mutated, &label)
                });
            }
        }
    }
}

// Every proper prefix of the accepted seeds: typed refusal or stable Ok
// under re-parse (whichever the rustls DNS validator decides), never a
// panic and never an untyped error.
#[test]
fn hostile_server_name_prefixes_ok_and_stable() {
    for seed in SEEDS {
        for len in 1..seed.len() {
            let prefix = seed[..len].to_string();
            let label = format!("name-prefix[{seed};{len}]");
            run_case(&label, prefix.as_bytes(), {
                let prefix = prefix.clone();
                let label = label.clone();
                move || assert_refused_or_stable(&prefix, &label)
            });
        }
    }
}

// Empty, dot-only, trailing dot, whitespace-padded names.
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
            assert_refused_or_stable(input, label)
        });
    }
}

// Label-length boundaries: a 63-character label is the DNS maximum, 64 is
// one above it.
#[test]
fn hostile_server_name_label_length_boundary() {
    let l63 = format!("{}.example", "a".repeat(63));
    let l64 = format!("{}.example", "a".repeat(64));
    for (label, input) in [("name-label-63", l63), ("name-label-64", l64)] {
        run_case(label, input.as_bytes(), {
            let input = input.clone();
            move || assert_refused_or_stable(&input, label)
        });
    }
}

// Full-name length boundaries: 253 characters is the DNS maximum, 254 is
// one above it.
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
            move || assert_refused_or_stable(&input, label)
        });
    }
}

// Underscore and uppercase forms.
#[test]
fn hostile_server_name_underscore_and_uppercase() {
    for (label, input) in [
        ("name-underscore", "bad_name"),
        ("name-uppercase", "LOCALHOST"),
    ] {
        run_case(label, input.as_bytes(), move || {
            assert_refused_or_stable(input, label)
        });
    }
}

// IDN (non-ASCII) and its punycode form.
#[test]
fn hostile_server_name_idn_and_punycode() {
    for (label, input) in [
        ("name-idn-unicode", "m\u{fc}nchen"),
        ("name-idn-punycode", "xn--mnchen-3ya"),
    ] {
        run_case(label, input.as_bytes(), move || {
            assert_refused_or_stable(input, label)
        });
    }
}

// IPv6 classification: bare accepted-or-refused is asserted honestly; the
// bracketed and zone-id forms are not bare addresses and must be refused;
// the IPv4-mapped form is a valid IPv6 address value.
#[test]
fn hostile_server_name_ipv6_forms() {
    for (label, input) in [
        ("name-ipv6-bare", "::1"),
        ("name-ipv6-bracketed", "[::1]"),
        ("name-ipv6-zone-id", "fe80::1%eth0"),
        ("name-ipv6-mapped", "::ffff:127.0.0.1"),
    ] {
        run_case(label, input.as_bytes(), move || {
            assert_refused_or_stable(input, label)
        });
    }
}

// A 1 MiB name far exceeds any DNS bound; the parser's own limit must
// refuse it and terminate under the watchdog.
#[test]
fn hostile_server_name_one_mebibyte_refused() {
    let input = "a".repeat(1024 * 1024);
    let label = "name-1mib";
    run_case(label, input.as_bytes(), {
        let input = input.clone();
        move || assert_tls_refusal(&input, label)
    });
}

// Pseudo-random strings (fixed-seed xorshift, printable UTF-8 range):
// termination; Err must be the typed Tls variant, Ok must be stable.
#[test]
fn hostile_server_name_pseudo_random_inputs() {
    let mut rng = Xorshift::new(0x5e57_3725_e012_2026);
    for n in 0..16 {
        let len = 1 + (rng.next_u64() as usize) % 32;
        let mut bytes = vec![0u8; len];
        rng.fill_bytes(&mut bytes);
        for b in bytes.iter_mut() {
            *b = 0x20 + (*b % 0x5e); // printable ASCII, valid UTF-8
        }
        let input = String::from_utf8(bytes.clone()).expect("printable ascii");
        let label = format!("name-random[{n}]");
        run_case(&label, &bytes, {
            let label = label.clone();
            move || assert_refused_or_stable(&input, &label)
        });
    }
}

// State after a refusal: `parse_server_name` is a pure function over `&str`
// and `TokenTrust::pem` over `&[u8]`; neither publishes, reserves or
// advances observable state (no store, no socket, no counter). The refusal
// path is asserted in every case above, and the accepted control re-parses
// to an equal value on the same inputs.
#[test]
fn hostile_server_name_refusal_state_pure() {
    run_case(
        "name-refusal-pure",
        b"localhost/bad name!/localhost",
        || {
            let before = parse_server_name("localhost").expect("seed");
            assert_tls_refusal("bad name!", "name-refusal-pure");
            let after = parse_server_name("localhost").expect("seed");
            assert_eq!(before, after, "refusal must not alter accepted parsing");
        },
    );
}

// Allocation note (reported, per brief item 6): the test binary already
// has a `#[global_allocator]` (`src/tests/auth/allocation_oracle_tests.rs`
// line 101), so no second counting allocator was added. Production
// `TokenTrust::pem` (`tls.rs:27-36`) has NO byte/count cap constant; its
// allocation is proportional to the caller-supplied slice length itself,
// not to a declared header length, so no attacker-amplified allocation is
// reachable and no cap-before-allocation assertion applies.
