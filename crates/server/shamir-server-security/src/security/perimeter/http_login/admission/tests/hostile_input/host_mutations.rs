//! Hostile mutations of the untrusted Host/Origin headers: empty input,
//! proper prefixes, single-byte replacements, invalid UTF-8, a 1 MiB host,
//! authority edge cases. Producer-level (HeaderValue) rejection is kept
//! distinct from resolver-level typed refusal.
use std::net::IpAddr;

use super::super::super::Source;
use super::harness::{
    assert_refusal, headers, hex_head, peer, resolve, sec1_policy, sec2_policy, try_headers,
    AUTH_FORBIDDEN_CODE, FORBIDDEN_STATUS, INVALID_CODE, INVALID_STATUS, ORIGIN_FORBIDDEN_CODE,
};
use super::watchdog::run;

/// Every proper prefix of the accepted host seed, including the empty one.
#[test]
fn empty_and_prefix_host_refusals() {
    let seed: &[u8] = b"example.test";
    for len in 0..seed.len() {
        let prefix = &seed[..len];
        let policy = sec1_policy(&["example.test"], &[]);
        let map = headers(&[("host", prefix)]);
        let peer_info = peer("192.0.2.4:88", &[]);
        let got = run("host-prefix", prefix, move || {
            resolve(&policy, &map, &peer_info)
        });
        // Empty prefix and a prefix ending in '.' break label rules.
        let expected = if len == 0 || prefix[len - 1] == b'.' {
            (INVALID_CODE, INVALID_STATUS)
        } else {
            (AUTH_FORBIDDEN_CODE, FORBIDDEN_STATUS)
        };
        assert_refusal("host-prefix", prefix, got, expected.0, expected.1);
    }
}

/// Single-byte replacement of the host seed by 00/7f/80/ff at every offset.
/// 00 and 7f are rejected by the header producer itself (harness level);
/// 80 and ff pass the producer and are refused by the resolver as invalid
/// UTF-8. No replacement byte equals a seed byte, so nothing is skipped.
#[test]
fn host_byte_replacement_typed_outcomes() {
    let seed: &[u8] = b"example.test";
    for offset in 0..seed.len() {
        for (replacement, resolver_level) in
            [(0x00u8, false), (0x7f, false), (0x80, true), (0xff, true)]
        {
            let mut bytes = seed.to_vec();
            bytes[offset] = replacement;
            let case = format!("host-repl off={offset} byte={replacement:02x}");
            let fields = [("host", bytes.as_slice())];
            match try_headers(&fields) {
                Err(message) => assert!(
                    !resolver_level,
                    "expected resolver outcome, got producer rejection: case={case}: {message}"
                ),
                Ok(map) => {
                    assert!(resolver_level, "expected producer rejection: case={case}");
                    let policy = sec1_policy(&["example.test"], &[]);
                    let peer_info = peer("192.0.2.4:88", &[]);
                    let got = run(&case, &bytes, move || resolve(&policy, &map, &peer_info));
                    assert_refusal(&case, &bytes, got, INVALID_CODE, INVALID_STATUS);
                }
            }
        }
    }
}

/// Deterministic PRNG-driven single-byte replacements with printable bytes:
/// an accepted ASCII case variant legitimately normalizes to `example.test`,
/// so acceptance is allowed but asserted exactly against the unmutated seed;
/// every other outcome is a typed refusal (invalid_request or
/// authority_forbidden). A replacement equal to the original byte is skipped
/// as a no-op.
#[test]
fn random_host_replacements_deterministic() {
    let seed: &[u8] = b"example.test";
    let peer_info = peer("192.0.2.4:88", &[]);
    let seed_map = headers(&[("host", seed)]);
    let seed_policy = sec1_policy(&["example.test"], &[]);
    let expected = run("host-rand-seed", seed, move || {
        resolve(&seed_policy, &seed_map, &peer_info)
    })
    .expect("unmutated seed resolves");
    assert_eq!(
        expected,
        Source::from_ip("192.0.2.4".parse::<IpAddr>().expect("peer ip")),
        "seed Source is the peer address"
    );
    let mut rng = super::harness::Xorshift::new(0x2172_2172_2172_2172);
    for index in 0..64u32 {
        let offset = (rng.next_u64() as usize) % seed.len();
        let byte = 0x21 + (rng.byte() % 0x5e);
        if seed[offset] == byte {
            continue; // no-op replacement
        }
        let mut bytes = seed.to_vec();
        bytes[offset] = byte;
        let case = format!("host-rand #{index} off={offset} byte={byte:02x}");
        let fields = [("host", bytes.as_slice())];
        let map = headers(&fields);
        let policy = sec1_policy(&["example.test"], &[]);
        let peer_info = peer("192.0.2.4:88", &[]);
        let got = run(&case, &bytes, move || resolve(&policy, &map, &peer_info));
        match &got {
            Ok(source) => {
                // Accepted (e.g. an ASCII case variant normalizing to the
                // seed): must equal the seed Source exactly, field by field.
                assert_eq!(
                    source,
                    &expected,
                    "accepted mutation differs from seed: case={case} input={}",
                    hex_head(&bytes)
                );
                assert_eq!(source.address(), expected.address(), "case={case}");
                assert_eq!(source.tiers(), expected.tiers(), "case={case}");
                assert_eq!(
                    source.principal(),
                    expected.principal(),
                    "case={case} input={}",
                    hex_head(&bytes)
                );
            }
            Err(err) => {
                let ok = err.code == INVALID_CODE || err.code == AUTH_FORBIDDEN_CODE;
                assert!(
                    ok,
                    "unexpected refusal kind: case={case} got={err:?} input={}",
                    hex_head(&bytes)
                );
                let expected_status = if err.code == INVALID_CODE {
                    INVALID_STATUS
                } else {
                    FORBIDDEN_STATUS
                };
                assert_eq!(
                    err.status,
                    expected_status,
                    "status/code mismatch: case={case} got={err:?} input={}",
                    hex_head(&bytes)
                );
            }
        }
    }
}

/// A 1 MiB host terminates and is refused with an exact typed refusal.
/// Observed: the production resolver has NO length cap on Host; it validates
/// label by label and then lowercases the whole value before the allowlist
/// comparison (linear allocation in the input length, no declared bound and
/// no allocation-bound assertion here — the cap simply does not exist).
#[test]
fn large_host_one_mib_refusal() {
    let mut bytes = Vec::with_capacity(1_048_581);
    bytes.resize(1_048_576, b'a');
    bytes.extend_from_slice(b".test");
    let case = "host-1mib";
    let fields = [("host", bytes.as_slice())];
    let map = headers(&fields);
    let policy = sec1_policy(&["example.test"], &[]);
    let peer_info = peer("192.0.2.4:88", &[]);
    let got = run(case, &bytes[..128], move || {
        resolve(&policy, &map, &peer_info)
    });
    assert_refusal(
        case,
        &bytes[..128],
        got,
        AUTH_FORBIDDEN_CODE,
        FORBIDDEN_STATUS,
    );
}

/// Invalid UTF-8 passes the header producer (obs-text) and is refused by the
/// resolver with an exact typed refusal.
#[test]
fn invalid_utf8_host_refusal() {
    for (bytes, case) in [
        (vec![b'e', 0xff, b't'], "host-utf8-ff"),
        (vec![0x80], "host-utf8-80"),
    ] {
        let fields = [("host", bytes.as_slice())];
        let map = headers(&fields);
        let policy = sec1_policy(&["example.test"], &[]);
        let peer_info = peer("192.0.2.4:88", &[]);
        let got = run(case, &bytes, move || resolve(&policy, &map, &peer_info));
        assert_refusal(case, &bytes, got, INVALID_CODE, INVALID_STATUS);
    }
}

/// Missing host and duplicate host headers are typed invalid_request.
#[test]
fn missing_and_duplicate_host_typed_refusals() {
    let empty = headers(&[("origin", b"https://ui.test")]);
    let policy = sec1_policy(&["example.test"], &[]);
    let peer_info = peer("192.0.2.4:88", &[]);
    let got = run("host-missing", b"", move || {
        resolve(&policy, &empty, &peer_info)
    });
    assert_refusal("host-missing", b"", got, INVALID_CODE, INVALID_STATUS);
    let map = headers(&[("host", b"example.test"), ("host", b"example.test")]);
    let policy = sec1_policy(&["example.test"], &[]);
    let peer_info = peer("192.0.2.4:88", &[]);
    let got = run("host-duplicate", b"example.test", move || {
        resolve(&policy, &map, &peer_info)
    });
    assert_refusal(
        "host-duplicate",
        b"example.test",
        got,
        INVALID_CODE,
        INVALID_STATUS,
    );
}

/// Authority edge cases from the brief with exact typed outcomes, including
/// accepted bracketed-IPv6 normalizations asserted against the real resolved
/// Source (the peer address — the Host only gates admission).
#[test]
fn authority_edge_cases() {
    let peer_addr = "192.0.2.4:88";
    let authorities: [&str; 3] = ["example.test", "[::1]", "[::ffff:c633:6406]:8443"];
    let refusals: [(&str, &str); 16] = [
        ("empty", ""),
        ("slash", "example.test/"),
        ("backslash", "example.test\\"),
        ("query", "example.test?"),
        ("fragment", "example.test#"),
        ("userinfo", "a@b.test"),
        ("double-dot", "example..test"),
        ("lead-dash", "-bad.test"),
        ("trail-dash", "bad-.test"),
        ("space", "exa mple.test"),
        ("plus-port", "example.test:+443"),
        ("port-overflow", "example.test:99999"),
        ("empty-port", "example.test:"),
        ("unclosed", "[::1"),
        ("tail-after-bracket", "[::1]bad"),
        ("non-hex-v6", "[gg::1]"),
    ];
    for (case, host) in refusals {
        let got = run(case, host.as_bytes(), move || {
            let policy = sec1_policy(&authorities, &[]);
            let peer_info = peer(peer_addr, &[]);
            let map = headers(&[("host", host.as_bytes())]);
            resolve(&policy, &map, &peer_info)
        });
        assert_refusal(case, host.as_bytes(), got, INVALID_CODE, INVALID_STATUS);
    }
    // Bracketed port forms: bad port tail and IPv4-embedded leading zero.
    for (case, host) in [
        ("bad-v6-port", "[::1]:x"),
        ("ipv4-lead-zero", "[::01.2.3.4]"),
    ] {
        let got = run(case, host.as_bytes(), move || {
            let policy = sec1_policy(&authorities, &[]);
            let peer_info = peer(peer_addr, &[]);
            let map = headers(&[("host", host.as_bytes())]);
            resolve(&policy, &map, &peer_info)
        });
        assert_refusal(case, host.as_bytes(), got, INVALID_CODE, INVALID_STATUS);
    }
    // Accepted normalizations: leading-zero hex group and dotted mapped
    // spelling canonicalize to the same configured authority; the resolved
    // Source is the peer address, asserted exactly.
    let expected = "192.0.2.4".parse::<IpAddr>().expect("peer ip");
    let accepted: [&str; 3] = ["[::0001]:443", "[::ffff:198.51.100.6]:8443", "[::1]:8443"];
    for input in accepted {
        let map = headers(&[("host", input.as_bytes())]);
        let policy = sec1_policy(&authorities, &[]);
        let peer_info = peer(peer_addr, &[]);
        let got = run("host-normalization", input.as_bytes(), move || {
            resolve(&policy, &map, &peer_info)
        });
        let source = got.unwrap_or_else(|e| panic!("normalization seed refused: {input}: {e:?}"));
        assert_eq!(source, Source::from_ip(expected), "input={input}");
    }
}

/// Origin mutations: every outcome is the exact origin_forbidden refusal
/// (403), including invalid UTF-8 that passes the producer.
#[test]
fn origin_hostile_mutations() {
    let origins: [(&str, &str); 12] = [
        ("empty", ""),
        ("no-scheme", "ui.test"),
        ("wrong-scheme", "http://ui.test"),
        ("upper-scheme", "HTTPS://ui.test"),
        ("default-port", "https://ui.test:443"),
        ("custom-port", "https://ui.test:8443"),
        ("path", "https://ui.test/x"),
        ("bare-null", "null"),
        ("double-slash-scheme", "https://ui.test://x"),
        ("userinfo", "https://u@ui.test"),
        ("bad-label", "https://-ui.test"),
        ("port-overflow", "https://ui.test:99999"),
    ];
    for (case, origin) in origins {
        let fields = [
            ("host", &b"example.test"[..]),
            ("origin", origin.as_bytes()),
        ];
        let map = headers(&fields);
        let policy = sec1_policy(&["example.test"], &["https://ui.test"]);
        let peer_info = peer("192.0.2.4:88", &[]);
        let got = run(case, origin.as_bytes(), move || {
            resolve(&policy, &map, &peer_info)
        });
        assert_refusal(
            case,
            origin.as_bytes(),
            got,
            ORIGIN_FORBIDDEN_CODE,
            FORBIDDEN_STATUS,
        );
    }
    // Invalid UTF-8 origin and duplicate origin: same exact refusal.
    let fields = [("host", &b"example.test"[..]), ("origin", &[0xffu8][..])];
    let map = headers(&fields);
    let policy = sec1_policy(&["example.test"], &["https://ui.test"]);
    let peer_info = peer("192.0.2.4:88", &[]);
    let got = run("origin-utf8-ff", &[0xff], move || {
        resolve(&policy, &map, &peer_info)
    });
    assert_refusal(
        "origin-utf8-ff",
        &[0xff],
        got,
        ORIGIN_FORBIDDEN_CODE,
        FORBIDDEN_STATUS,
    );
    let map = headers(&[
        ("host", b"example.test"),
        ("origin", b"https://ui.test"),
        ("origin", b"https://ui.test"),
    ]);
    let policy = sec1_policy(&["example.test"], &["https://ui.test"]);
    let peer_info = peer("192.0.2.4:88", &[]);
    let got = run("origin-duplicate", b"https://ui.test", move || {
        resolve(&policy, &map, &peer_info)
    });
    assert_refusal(
        "origin-duplicate",
        b"https://ui.test",
        got,
        ORIGIN_FORBIDDEN_CODE,
        FORBIDDEN_STATUS,
    );
}

/// Proper prefixes and 00/7f/80/ff replacements of an accepted Origin seed.
/// 00 and 7f are rejected by the header producer; 80 and ff pass the producer
/// and fail UTF-8 in the resolver; every proper prefix fails origin
/// canonicalization or the origin allowlist. All exact origin_forbidden 403.
#[test]
fn origin_seed_prefix_and_replacement_oracles() {
    let seed: &[u8] = b"https://ui.test";
    for len in 0..seed.len() {
        let prefix = &seed[..len];
        let fields = [("host", &b"example.test"[..]), ("origin", prefix)];
        let map = headers(&fields);
        let policy = sec1_policy(&["example.test"], &["https://ui.test"]);
        let peer_info = peer("192.0.2.4:88", &[]);
        let got = run("origin-prefix", prefix, move || {
            resolve(&policy, &map, &peer_info)
        });
        assert_refusal(
            "origin-prefix",
            prefix,
            got,
            ORIGIN_FORBIDDEN_CODE,
            FORBIDDEN_STATUS,
        );
    }
    for offset in 0..seed.len() {
        for (replacement, resolver_level) in
            [(0x00u8, false), (0x7f, false), (0x80, true), (0xff, true)]
        {
            let mut bytes = seed.to_vec();
            bytes[offset] = replacement;
            let case = format!("origin-repl off={offset} byte={replacement:02x}");
            match try_headers(&[("origin", bytes.as_slice())]) {
                Err(message) => assert!(
                    !resolver_level,
                    "expected resolver outcome, got producer rejection: case={case}: {message}"
                ),
                Ok(_) => {
                    assert!(resolver_level, "expected producer rejection: case={case}");
                    let fields = [("host", &b"example.test"[..]), ("origin", bytes.as_slice())];
                    let map = headers(&fields);
                    let policy = sec1_policy(&["example.test"], &["https://ui.test"]);
                    let peer_info = peer("192.0.2.4:88", &[]);
                    let got = run(&case, &bytes, move || resolve(&policy, &map, &peer_info));
                    assert_refusal(&case, &bytes, got, ORIGIN_FORBIDDEN_CODE, FORBIDDEN_STATUS);
                }
            }
        }
    }
}

/// Proper prefixes and 00/7f/80/ff replacements of an accepted forwarded-for
/// seed under security-2. forwarded_for is a raw Vec<Vec<u8>> with NO header
/// producer, so every replacement reaches the resolver; each changed value is
/// unparseable (including invalid UTF-8 0xff) and is the exact 400 refusal,
/// so no accepted-mutation stability oracle applies here.
#[test]
fn forwarded_seed_prefix_and_replacement_oracles() {
    let seed: &[u8] = b"198.51.100.6";
    for len in 0..seed.len() {
        let prefix = &seed[..len];
        let map = headers(&[("host", b"example.test")]);
        let policy = sec2_policy(&["10.0.0.0/8"]);
        let peer_info = peer("10.0.0.9:80", &[prefix]);
        let got = run("fwd-prefix", prefix, move || {
            resolve(&policy, &map, &peer_info)
        });
        assert_refusal("fwd-prefix", prefix, got, INVALID_CODE, INVALID_STATUS);
    }
    for offset in 0..seed.len() {
        for replacement in [0x00u8, 0x7f, 0x80, 0xff] {
            let mut bytes = seed.to_vec();
            bytes[offset] = replacement;
            let case = format!("fwd-repl off={offset} byte={replacement:02x}");
            let map = headers(&[("host", b"example.test")]);
            let policy = sec2_policy(&["10.0.0.0/8"]);
            let peer_info = peer("10.0.0.9:80", &[bytes.as_slice()]);
            let got = run(&case, &bytes, move || resolve(&policy, &map, &peer_info));
            assert_refusal(&case, &bytes, got, INVALID_CODE, INVALID_STATUS);
        }
    }
}

/// Every proper prefix of an accepted IPv4-literal host seed, through the
/// real resolver under watchdog. A truncated dotted quad either fails the
/// literal parse (invalid_request 400) or parses to a different address not
/// in the authority set (authority_forbidden 403); both are exact typed
/// refusals, asserted per-prefix.
#[test]
fn ipv4_literal_host_prefix_refusals() {
    let seed: &[u8] = b"198.51.100.6";
    for len in 0..seed.len() {
        let prefix = &seed[..len];
        let case = format!("ipv4-literal-prefix len={len}");
        let policy = sec1_policy(&["198.51.100.6"], &[]);
        let peer_info = peer("192.0.2.4:88", &[]);
        let map = headers(&[("host", prefix)]);
        let got = run(&case, prefix, move || resolve(&policy, &map, &peer_info));
        match &got {
            Err(err) => {
                let expected_status = if err.code == INVALID_CODE {
                    INVALID_STATUS
                } else if err.code == AUTH_FORBIDDEN_CODE {
                    FORBIDDEN_STATUS
                } else {
                    panic!(
                        "unexpected refusal kind: case={case} got={err:?} input={}",
                        hex_head(prefix)
                    )
                };
                assert_eq!(
                    err.status,
                    expected_status,
                    "status/code mismatch: case={case} got={err:?} input={}",
                    hex_head(prefix)
                );
            }
            Ok(source) => panic!(
                "prefix accepted unexpectedly: case={case} source={source:?} input={}",
                hex_head(prefix)
            ),
        }
    }
    // 00/7f/80/ff single-byte replacements at every offset. The producer
    // distinction is asserted: only 00 and 7f are producer-rejected; 80 and
    // ff pass the producer and are the exact 400 invalid_request refusal.
    // None of the replacement bytes occur in the dotted-quad seed, so no
    // replacement is a no-op.
    for offset in 0..seed.len() {
        for (replacement, resolver_level) in
            [(0x00u8, false), (0x7f, false), (0x80, true), (0xff, true)]
        {
            let mut bytes = seed.to_vec();
            bytes[offset] = replacement;
            let case = format!("ipv4-literal-repl off={offset} byte={replacement:02x}");
            assert_ne!(
                seed[offset],
                replacement,
                "no-op replacement: case={case} input={}",
                hex_head(&bytes)
            );
            let fields = [("host", bytes.as_slice())];
            match try_headers(&fields) {
                Err(message) => assert!(
                    !resolver_level,
                    "expected resolver outcome, got producer rejection: case={case}: {message}"
                ),
                Ok(map) => {
                    assert!(resolver_level, "expected producer rejection: case={case}");
                    let policy = sec1_policy(&["198.51.100.6"], &[]);
                    let peer_info = peer("192.0.2.4:88", &[]);
                    let got = run(&case, &bytes, move || resolve(&policy, &map, &peer_info));
                    assert_refusal(&case, &bytes, got, INVALID_CODE, INVALID_STATUS);
                }
            }
        }
    }
}

/// N deterministic pseudo-random printable-ASCII Host byte strings (fixed
/// xorshift seed, variable length 1..=64). Printable ASCII excludes space
/// and DEL, so the real HeaderValue producer accepts every input (asserted,
/// not assumed) and each case reaches the real resolver under watchdog:
/// an Ok must equal the unmutated seed Source exactly (case-only
/// normalization), an Err must be the exact 400 invalid_request or the
/// exact 403 authority_forbidden. N = 512 deterministic cases; chosen as a
/// reasonable bound given the per-case watchdog worker (a fresh 32 MiB
/// thread per case) — not a measured runtime estimate.
#[test]
fn pseudo_random_printable_host_strings_deterministic() {
    const CASES: u32 = 512;
    let expected = Source::from_ip("192.0.2.4".parse::<IpAddr>().expect("peer ip"));
    let mut rng = super::harness::Xorshift::new(0x308f_2172_0000_0064);
    for index in 0..CASES {
        let len = 1 + usize::try_from(rng.next_u64() % 64).expect("bounded modulus fits usize");
        let bytes: Vec<u8> = (0..len).map(|_| 0x21 + rng.byte() % 0x5e).collect();
        let case = format!("host-prng #{index} len={len}");
        let map = try_headers(&[("host", bytes.as_slice())])
            .unwrap_or_else(|m| panic!("producer rejected printable input: {case}: {m}"));
        let policy = sec1_policy(&["example.test"], &[]);
        let peer_info = peer("192.0.2.4:88", &[]);
        let got = run(&case, &bytes, move || resolve(&policy, &map, &peer_info));
        match &got {
            Ok(source) => assert_eq!(
                source,
                &expected,
                "accepted prng host differs from seed: case={case} input={}",
                hex_head(&bytes)
            ),
            Err(err) => {
                let ok = err.code == INVALID_CODE || err.code == AUTH_FORBIDDEN_CODE;
                assert!(
                    ok,
                    "unexpected refusal kind: case={case} got={err:?} input={}",
                    hex_head(&bytes)
                );
                let status = if err.code == INVALID_CODE {
                    INVALID_STATUS
                } else {
                    FORBIDDEN_STATUS
                };
                assert_eq!(
                    err.status,
                    status,
                    "status/code mismatch: case={case} input={}",
                    hex_head(&bytes)
                );
            }
        }
    }
}

/// Every proper prefix and every 00/7f/80/ff single-byte replacement of the
/// accepted `EXAMPLE.TEST:443` host seed. The allowlist carries
/// `example.test` and `example.test:443`, so the case-variant prefix
/// `EXAMPLE.TEST` is a legitimate normalization and is compared exactly
/// against the seed Source instead of being asserted rejected. Other
/// prefixes are 400 (empty, trailing dot, dangling colon) or 403 (valid
/// parse not allowlisted). 00 and 7f are rejected by the header producer
/// itself; 80 and ff pass the producer and fail UTF-8 in the resolver
/// (exact 400).
#[test]
fn accepted_host_seed_prefix_and_replacement_oracles() {
    let seed: &[u8] = b"EXAMPLE.TEST:443";
    let peer_addr = "192.0.2.4:88";
    let expected = Source::from_ip("192.0.2.4".parse::<IpAddr>().expect("peer ip"));
    for len in 0..seed.len() {
        let prefix = &seed[..len];
        let case = format!("host-seed-prefix len={len}");
        let map = headers(&[("host", prefix)]);
        let policy = sec1_policy(&["example.test", "example.test:443"], &[]);
        let peer_info = peer(peer_addr, &[]);
        let got = run(&case, prefix, move || resolve(&policy, &map, &peer_info));
        if len == 12 {
            // "EXAMPLE.TEST" case-normalizes onto the allowlist entry.
            let source =
                got.unwrap_or_else(|e| panic!("case-variant prefix refused: {case}: {e:?}"));
            assert_eq!(
                source, expected,
                "accepted prefix differs from seed: {case}"
            );
            continue;
        }
        let invalid = len == 0 || prefix[len - 1] == b'.' || prefix[len - 1] == b':';
        let (code, status) = if invalid {
            (INVALID_CODE, INVALID_STATUS)
        } else {
            (AUTH_FORBIDDEN_CODE, FORBIDDEN_STATUS)
        };
        assert_refusal(&case, prefix, got, code, status);
    }
    for offset in 0..seed.len() {
        for (replacement, resolver_level) in
            [(0x00u8, false), (0x7f, false), (0x80, true), (0xff, true)]
        {
            let mut bytes = seed.to_vec();
            bytes[offset] = replacement;
            let case = format!("host-seed-repl off={offset} byte={replacement:02x}");
            match try_headers(&[("host", bytes.as_slice())]) {
                Err(message) => assert!(
                    !resolver_level,
                    "expected resolver outcome, got producer rejection: case={case}: {message}"
                ),
                Ok(map) => {
                    assert!(resolver_level, "expected producer rejection: case={case}");
                    let policy = sec1_policy(&["example.test", "example.test:443"], &[]);
                    let peer_info = peer(peer_addr, &[]);
                    let got = run(&case, &bytes, move || resolve(&policy, &map, &peer_info));
                    assert_refusal(&case, &bytes, got, INVALID_CODE, INVALID_STATUS);
                }
            }
        }
    }
}

/// Every proper prefix and 00/7f/80/ff replacement of the accepted
/// bracketed IPv6-with-port literal seeds (`[::1]:443` and
/// `[::ffff:c633:6406]:8443`), each with its matching allowlist and the
/// real resolver under watchdog. A prefix before the closing bracket or
/// ending in a dangling colon is a 400; a prefix with a closing bracket
/// but a port (or no port) outside the allowlist is a 403; the one
/// allowlisted prefix `[::1]` is a legitimate normalization asserted
/// exactly against the seed Source. 00 and 7f are producer-rejected; 80
/// and ff reach the resolver and fail UTF-8 (exact 400).
#[test]
fn bracketed_v6_seed_prefix_and_replacement_oracles() {
    let peer_addr = "192.0.2.4:88";
    let expected = Source::from_ip("192.0.2.4".parse::<IpAddr>().expect("peer ip"));
    let seeds: [(&str, &[&str], Option<usize>); 2] = [
        ("[::1]:443", &["[::1]:443", "[::1]"], Some(5)),
        (
            "[::ffff:c633:6406]:8443",
            &["[::ffff:c633:6406]:8443"],
            None,
        ),
    ];
    for (seed, authorities, accepted_len) in seeds {
        let bytes = seed.as_bytes();
        for len in 0..bytes.len() {
            let prefix = &bytes[..len];
            let case = format!("v6-seed-prefix {seed} len={len}");
            let map = headers(&[("host", prefix)]);
            let policy = sec1_policy(authorities, &[]);
            let peer_info = peer(peer_addr, &[]);
            let got = run(&case, prefix, move || resolve(&policy, &map, &peer_info));
            if accepted_len == Some(len) {
                let source =
                    got.unwrap_or_else(|e| panic!("allowlisted prefix refused: {case}: {e:?}"));
                assert_eq!(
                    source, expected,
                    "accepted prefix differs from seed: {case}"
                );
                continue;
            }
            let invalid = !prefix.contains(&b']') || prefix[prefix.len() - 1] == b':';
            let (code, status) = if invalid {
                (INVALID_CODE, INVALID_STATUS)
            } else {
                (AUTH_FORBIDDEN_CODE, FORBIDDEN_STATUS)
            };
            assert_refusal(&case, prefix, got, code, status);
        }
        for offset in 0..bytes.len() {
            for (replacement, resolver_level) in
                [(0x00u8, false), (0x7f, false), (0x80, true), (0xff, true)]
            {
                let mut replaced = bytes.to_vec();
                replaced[offset] = replacement;
                let case = format!("v6-seed-repl {seed} off={offset} byte={replacement:02x}");
                match try_headers(&[("host", replaced.as_slice())]) {
                    Err(message) => assert!(
                        !resolver_level,
                        "expected resolver outcome, got producer rejection: case={case}: {message}"
                    ),
                    Ok(map) => {
                        assert!(resolver_level, "expected producer rejection: case={case}");
                        let policy = sec1_policy(authorities, &[]);
                        let peer_info = peer(peer_addr, &[]);
                        let got = run(&case, &replaced, move || resolve(&policy, &map, &peer_info));
                        assert_refusal(&case, &replaced, got, INVALID_CODE, INVALID_STATUS);
                    }
                }
            }
        }
    }
}
