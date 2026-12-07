//! Accepted-seed controls: producer round trips, accepted forms, bucket
//! equality across spellings of the same semantic address, canonical
//! default-port normalization.
use std::net::IpAddr;

use shamir_transport_http::LoginHead;

use super::super::super::Source;
use super::harness::{headers, peer, resolve, sec1_policy, sec2_policy};
use super::watchdog::run;

/// No encode/decode pair exists for HeaderValue/HeaderMap or LoginHead; this
/// control observes that the producer's accepted bytes reach the resolver
/// view unchanged via `LoginHead::header_values`.
#[test]
fn producer_round_trip_control() {
    let seeds: [(&str, &[u8]); 5] = [
        ("host", b"example.test"),
        ("host", b"EXAMPLE.TEST:443"),
        ("host", b"[::ffff:198.51.100.6]:443"),
        ("origin", b"https://ui.test"),
        ("origin", b"https://ui.test:8443"),
    ];
    for (name, seed) in seeds {
        let map = headers(&[(name, seed)]);
        let view = LoginHead::new(b"POST", b"/", &map);
        let seen: Vec<&[u8]> = view.header_values(name.as_bytes()).collect();
        assert_eq!(seen, vec![seed], "round trip differs for {name}");
    }
}

/// An accepted IPv4-literal Host: the real resolver accepts it under a
/// dedicated policy allowlisting `198.51.100.6` and yields the exact Source.
#[test]
fn accepted_ipv4_literal_host_resolves() {
    let seed: &[u8] = b"198.51.100.6";
    let map = headers(&[("host", seed)]);
    let policy = sec1_policy(&["198.51.100.6"], &[]);
    let peer_info = peer("192.0.2.4:88", &[]);
    let got = run("accepted-ipv4-literal", seed, move || {
        resolve(&policy, &map, &peer_info)
    });
    let source = got.unwrap_or_else(|e| panic!("IPv4-literal seed refused: {e:?}"));
    assert_eq!(
        source,
        Source::from_ip("192.0.2.4".parse::<IpAddr>().expect("peer ip"))
    );
}

#[test]
fn accepted_seed_forms_resolve() {
    let peer_info = peer("192.0.2.4:88", &[]);
    let cases: [&[(&str, &[u8])]; 4] = [
        &[("host", b"example.test")],
        &[("host", b"EXAMPLE.TEST:443")],
        &[("host", b"[::ffff:c633:6406]:8443")], // c633:6406 == 198.51.100.6
        &[("host", b"[::1]:443")],
    ];
    for fields in cases {
        let map = headers(fields);
        let policy = sec1_policy(&["example.test", "[::1]", "[::ffff:c633:6406]:8443"], &[]);
        let peer_info = peer_info.clone();
        let got = run("accepted-seed", b"seed", move || {
            resolve(&policy, &map, &peer_info)
        });
        let source = got.unwrap_or_else(|e| panic!("seed refused: {fields:?}: {e:?}"));
        assert_eq!(
            source,
            Source::from_ip("192.0.2.4".parse::<IpAddr>().unwrap()),
            "fields={fields:?}"
        );
    }
}

/// Same semantic client address spelled three ways: resolver buckets
/// (address, tiers, principal) must all be equal. No bucket difference was
/// observed between any of these spellings.
#[test]
fn accepted_spelling_buckets_equal() {
    let policy = sec2_policy(&["10.0.0.0/8"]);
    let spellings: [&[u8]; 3] = [
        b"198.51.100.6",
        b"::ffff:198.51.100.6",
        b"0:0:0:0:0:ffff:c633:6406", // c633:6406 == 198.51.100.6
    ];
    let seed_map = headers(&[("host", b"example.test")]);
    let seed_policy = policy.clone();
    let seed_peer = peer("10.0.0.9:80", &[spellings[0]]);
    let seed = run("spelling-seed", b"seed", move || {
        resolve(&seed_policy, &seed_map, &seed_peer)
    })
    .expect("seed spelling resolves");
    for spelling in spellings {
        let map = headers(&[("host", b"example.test")]);
        let policy = policy.clone();
        let peer_info = peer("10.0.0.9:80", &[spelling]);
        let got = run("spelling", spelling, move || {
            resolve(&policy, &map, &peer_info)
        });
        let got = got.unwrap_or_else(|e| {
            panic!(
                "spelling refused: {}: {e:?}",
                String::from_utf8_lossy(spelling)
            )
        });
        assert_eq!(got.address(), seed.address(), "spelling={spelling:?}");
        assert_eq!(got.tiers(), seed.tiers(), "spelling={spelling:?}");
        assert_eq!(got.principal(), seed.principal(), "spelling={spelling:?}");
    }
    assert_eq!(
        seed,
        Source::from_ip("198.51.100.6".parse::<IpAddr>().unwrap())
    );
}

/// Default port normalization is canonical: the default port is dropped, a
/// leading-zero port normalizes to the same accepted authority, and a bare
/// host still matches its authority; a custom port is a distinct authority.
#[test]
fn default_port_normalization_stability() {
    let peer_info = peer("192.0.2.4:88", &[]);
    for fields in [
        &[("host", &b"example.test:443"[..])][..],
        &[("host", &b"example.test:0443"[..])][..],
    ] {
        let map = headers(fields);
        let policy = sec1_policy(&["example.test", "example.test:8443"], &[]);
        let peer_info = peer_info.clone();
        let got = run("default-port", b"seed", move || {
            resolve(&policy, &map, &peer_info)
        });
        let got = got.unwrap_or_else(|e| panic!("default-port seed refused: {fields:?}: {e:?}"));
        assert_eq!(
            got,
            Source::from_ip("192.0.2.4".parse::<IpAddr>().unwrap()),
            "fields={fields:?}"
        );
    }
    // Bare host still matches its authority (port 443 is the sec-1 default).
    let map = headers(&[("host", b"example.test")]);
    let policy = sec1_policy(&["example.test", "example.test:8443"], &[]);
    let peer_info = peer("198.51.100.1:88", &[]);
    let bare = run("bare-host", b"example.test", move || {
        resolve(&policy, &map, &peer_info)
    });
    let bare = bare.unwrap_or_else(|e| panic!("bare host refused: {e:?}"));
    assert_eq!(
        bare,
        Source::from_ip("198.51.100.1".parse::<IpAddr>().expect("peer ip")),
        "bare host Source must be the exact peer address"
    );
}
