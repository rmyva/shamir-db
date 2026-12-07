//! Hostile Host spellings and forwarded-source inputs: odd ports, IP literal
//! forms, zone ids, 253/254-length hosts, control bytes, and security-2
//! forwarded-for bucket oracles with exact typed outcomes.
use std::net::IpAddr;

use super::super::super::Source;
use super::harness::{
    assert_refusal, headers, hex_head, peer, resolve, sec1_policy, sec2_policy, try_headers,
    AUTH_FORBIDDEN_CODE, FORBIDDEN_STATUS, INVALID_CODE, INVALID_STATUS,
};
use super::watchdog::run;

const AUTHORITIES: [&str; 3] = ["example.test", "[::1]", "[::ffff:c633:6406]:8443"];

/// Odd ports and IP-literal spellings: typed 400 vs 403 outcomes. Port 0,
/// 65535, and leading-zero ports are VALID parses kept as distinct
/// authorities (403); overflow, non-numeric and zone-id forms are 400.
#[test]
fn host_port_and_literal_edge_cases() {
    let invalid: [&str; 9] = [
        "example.test.",      // trailing dot: empty final label
        "ex::ample",          // repeated colons
        "example.test:65536", // u16 overflow
        "example.test:abc",   // non-numeric port
        "example.test:-1",    // sign in port
        "example.test::",     // empty repeated-colon port tail
        "[fe80::1%eth0]",     // IPv6 zone id is not an Ipv6Addr
        "[fe80::1%25eth0]",   // percent-encoded zone id
        "[::1]extra:tail",    // junk after the closing bracket
    ];
    for host in invalid {
        let got = run(host, host.as_bytes(), move || {
            let policy = sec1_policy(&AUTHORITIES, &[]);
            let peer_info = peer("192.0.2.4:88", &[]);
            let map = headers(&[("host", host.as_bytes())]);
            resolve(&policy, &map, &peer_info)
        });
        assert_refusal(host, host.as_bytes(), got, INVALID_CODE, INVALID_STATUS);
    }
    let forbidden: [&str; 9] = [
        "example.test:0",        // port 0 parses, is a distinct authority
        "example.test:65535",    // max valid port, distinct authority
        "example.test:010",      // leading-zero port parses to 10
        "[::ffff:198.51.100.6]", // canonicalizes to unmapped spelling, unlisted
        "2130706433",            // decimal IPv4 spelling: one valid label
        "0177.0.0.1",            // octal-style labels: valid labels
        "0x7f.0.0.1",            // hex-style labels: valid labels
        "127.1",                 // short IPv4 form: valid labels
        "localhost",             // valid label, not in the authority list
    ];
    for host in forbidden {
        let got = run(host, host.as_bytes(), move || {
            let policy = sec1_policy(&AUTHORITIES, &[]);
            let peer_info = peer("192.0.2.4:88", &[]);
            let map = headers(&[("host", host.as_bytes())]);
            resolve(&policy, &map, &peer_info)
        });
        assert_refusal(
            host,
            host.as_bytes(),
            got,
            AUTH_FORBIDDEN_CODE,
            FORBIDDEN_STATUS,
        );
    }
    // Accepted control: "[0000::1]" canonicalizes to "[::1]"; the resolved
    // Source is the peer address, asserted exactly.
    let map = headers(&[("host", b"[0000::1]")]);
    let policy = sec1_policy(&AUTHORITIES, &[]);
    let peer_info = peer("192.0.2.4:88", &[]);
    let got = run("host-zero-group", b"[0000::1]", move || {
        resolve(&policy, &map, &peer_info)
    });
    let source = got.unwrap_or_else(|e| panic!("zero-group seed refused: {e:?}"));
    assert_eq!(
        source,
        Source::from_ip("192.0.2.4".parse::<IpAddr>().unwrap()),
        "input=[0000::1]"
    );
}

/// Control bytes (NUL, SOH, DEL) are rejected by the header producer itself;
/// an interior space passes the producer and is a typed 400 refusal. TAB is
/// legal header-value text, so the producer accepts it and the resolver refuses.
#[test]
fn control_bytes_producer_vs_resolver() {
    for (bytes, case) in [
        (vec![b'e', 0x00, b't'], "host-nul"),
        (vec![0x01], "host-soh"),
        (vec![0x7f], "host-del"),
    ] {
        let rejected = try_headers(&[("host", bytes.as_slice())]);
        assert!(
            rejected.is_err(),
            "producer accepted control bytes: case={case} input={}",
            hex_head(&bytes)
        );
    }
    let bytes = b"a b".to_vec();
    let map = headers(&[("host", bytes.as_slice())]);
    let policy = sec1_policy(&AUTHORITIES, &[]);
    let peer_info = peer("192.0.2.4:88", &[]);
    let got = run("host-interior-space", &bytes, move || {
        resolve(&policy, &map, &peer_info)
    });
    assert_refusal(
        "host-interior-space",
        &bytes,
        got,
        INVALID_CODE,
        INVALID_STATUS,
    );
    let tab = vec![b'a', 0x09, b'b'];
    let map = headers(&[("host", tab.as_slice())]);
    let policy = sec1_policy(&AUTHORITIES, &[]);
    let peer_info = peer("192.0.2.4:88", &[]);
    let got = run("host-interior-tab", &tab, move || {
        resolve(&policy, &map, &peer_info)
    });
    assert!(
        got.is_err(),
        "interior tab must be refused: input={}",
        hex_head(&tab)
    );
}

/// Label-safe host names at the DNS limits: every label is 63 bytes; total
/// name lengths of 253 and 254 bytes. 253 bytes is the DNS upper bound and
/// may still be legal; 254 total bytes is over the DNS total-length limit
/// and not RFC-legal. Both are refused as unlisted authorities (403),
/// never 400.
#[test]
fn host_length_253_and_254() {
    for (total, parts) in [(253usize, [63usize, 63, 63, 61]), (254, [63, 63, 63, 62])] {
        let mut bytes = Vec::new();
        for (index, len) in parts.iter().enumerate() {
            if index > 0 {
                bytes.push(b'.');
            }
            bytes.resize(bytes.len() + len, b'a');
        }
        assert_eq!(bytes.len(), total, "host-length construction");
        let map = headers(&[("host", bytes.as_slice())]);
        let policy = sec1_policy(&AUTHORITIES, &[]);
        let peer_info = peer("192.0.2.4:88", &[]);
        let got = run("host-length", &bytes, move || {
            resolve(&policy, &map, &peer_info)
        });
        assert_refusal(
            "host-length",
            &bytes,
            got,
            AUTH_FORBIDDEN_CODE,
            FORBIDDEN_STATUS,
        );
    }
}

/// Security-2 forwarded-for sources: accepted values resolve to exactly the
/// parsed untrusted address (spaces trimmed, chains walked right-to-left,
/// bracketed socket addresses unwrapped, mapped IPv6 canonicalized); every
/// refusal is the exact 400 invalid_request.
#[test]
fn forwarded_source_buckets() {
    let policy = sec2_policy(&["10.0.0.0/8"]);
    let host = headers(&[("host", b"example.test")]);
    let accepted: [(&str, &[u8], IpAddr); 5] = [
        (
            "fwd-plain",
            b"198.51.100.6",
            "198.51.100.6".parse().unwrap(),
        ),
        (
            "fwd-spaces",
            b" 198.51.100.6 ",
            "198.51.100.6".parse().unwrap(),
        ),
        (
            "fwd-chained",
            b"10.0.0.1, 198.51.100.7",
            "198.51.100.7".parse().unwrap(),
        ),
        (
            "fwd-mapped-socket",
            b"[::ffff:198.51.100.8]:443",
            "198.51.100.8".parse().unwrap(),
        ),
        ("fwd-v6", b"fe80::1", "fe80::1".parse().unwrap()),
    ];
    for (case, value, expected) in accepted {
        let map = host.clone();
        let policy = policy.clone();
        let peer_info = peer("10.0.0.9:80", &[value]);
        let got = run(case, value, move || resolve(&policy, &map, &peer_info));
        let source = got.unwrap_or_else(|e| panic!("forwarded seed refused: {case}: {e:?}"));
        assert_eq!(source, Source::from_ip(expected), "case={case}");
    }
    let refused: [(&str, &[u8]); 4] = [
        ("fwd-empty-item", b""),
        ("fwd-trusted-only", b"10.0.0.1"),
        ("fwd-not-ip", b"example.test"),
        ("fwd-bad-octet", b"999.1.1.1"),
    ];
    for (case, value) in refused {
        let map = host.clone();
        let policy = policy.clone();
        let peer_info = peer("10.0.0.9:80", &[value]);
        let got = run(case, value, move || resolve(&policy, &map, &peer_info));
        assert_refusal(case, value, got, INVALID_CODE, INVALID_STATUS);
    }
}

/// Security-2 accepted control with a non-default Origin header and a
/// forwarded source: exact resolved Source, watched.
#[test]
fn sec2_origin_and_forwarded_control() {
    let map = headers(&[("host", b"example.test"), ("origin", b"https://ui.test")]);
    let policy = sec2_policy(&["10.0.0.0/8"]);
    let peer_info = peer("10.0.0.9:80", &[b"198.51.100.6"]);
    let got = run("sec2-control", b"198.51.100.6", move || {
        resolve(&policy, &map, &peer_info)
    });
    let source = got.unwrap_or_else(|e| panic!("sec2 control refused: {e:?}"));
    assert_eq!(
        source,
        Source::from_ip("198.51.100.6".parse::<IpAddr>().unwrap()),
        "sec2 forwarded control"
    );
}
