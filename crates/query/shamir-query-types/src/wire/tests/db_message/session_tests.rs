//! Wire forms of the logout/kick and the REST session variants.

use crate::wire::codec::{wire_decode, wire_encode};
use crate::wire::db_message::{DbRequest, DbResponse, SessionsEnded};

#[test]
fn session_end_variants_roundtrip_numeric() {
    let requests: [(u8, DbRequest); 2] = [
        (
            32,
            DbRequest::Logout {
                other_sessions: true,
            },
        ),
        (
            33,
            DbRequest::KickSessions {
                user: "alice".into(),
                session: None,
                hmac: Some("00".into()),
            },
        ),
    ];
    for (id, request) in requests {
        let bytes = wire_encode(&request).expect("numeric encode");
        assert_eq!(&bytes[..2], &[0x81, id], "prefix for id {id}");
        let decoded = wire_decode::<DbRequest>(&bytes).expect("numeric decode");
        assert_eq!(format!("{decoded:?}"), format!("{request:?}"));
    }

    let response = DbResponse::SessionsEnded(SessionsEnded {
        count: 3,
        user: None,
    });
    let bytes = wire_encode(&response).expect("numeric encode");
    assert_eq!(&bytes[..2], &[0x81, 32]);
    let decoded = wire_decode::<DbResponse>(&bytes).expect("numeric decode");
    assert_eq!(format!("{decoded:?}"), format!("{response:?}"));
}

// --- REST session control: requests 34, 35; replies 33, 34. ---

fn rest_responses() -> [(u8, DbResponse); 2] {
    [
        (
            33,
            DbResponse::RestSessionOpened {
                handle: vec![1; 32],
                generation: 2,
                generation_nonce: vec![3; 32],
                certificate_sha256: vec![4; 32],
                expires_at_ns: 5000,
                query_version_min: Some(5),
                query_version_max: Some(5),
            },
        ),
        (
            34,
            DbResponse::RestNoncesIssued {
                nonces: vec![9; 64],
                ttl_ms: 30_000,
            },
        ),
    ]
}

#[test]
fn rest_session_requests_numeric_roundtrip() {
    let cases: [(u8, DbRequest); 2] = [
        (
            34,
            DbRequest::OpenRestSession {
                authority: "db.example.com:8443".into(),
            },
        ),
        (35, DbRequest::IssueRestNonces { count: 4 }),
    ];
    for (id, request) in cases {
        let bytes = wire_encode(&request).expect("numeric encode");
        assert_eq!(&bytes[..2], &[0x81, id], "prefix for id {id}");
        let decoded = wire_decode::<DbRequest>(&bytes).expect("numeric decode");
        assert_eq!(format!("{decoded:?}"), format!("{request:?}"));
    }
}

#[test]
fn rest_session_responses_numeric_roundtrip() {
    for (id, response) in rest_responses() {
        let bytes = wire_encode(&response).expect("numeric encode");
        assert_eq!(&bytes[..2], &[0x81, id], "prefix for id {id}");
        let decoded = wire_decode::<DbResponse>(&bytes).expect("numeric decode");
        assert_eq!(format!("{decoded:?}"), format!("{response:?}"));
    }
}

/// The two version members of reply 33 are OPTIONAL for every decoder: a
/// grant payload without them (a five-member map, keys 5/6 absent) decodes
/// with both members `None` — the client then refuses such a grant with
/// the typed version error, never with a decode error — and re-encodes to
/// the canonical seven-member form whose version members are nil.
#[test]
fn rest_session_opened_without_version_members_is_not_a_decode_error() {
    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("test hex literal"))
            .collect()
    }
    // The seven-member `rest_responses()` sample bytes with the
    // `05 xx 06 xx` tail entries removed and the payload fixmap shrunk
    // `87` -> `85`.
    let five_members = hex(concat!(
        "81",
        "21",
        "85",
        "00",
        "c420",
        "0101010101010101010101010101010101010101010101010101010101010101",
        "01",
        "02",
        "02",
        "c420",
        "0303030303030303030303030303030303030303030303030303030303030303",
        "03",
        "c420",
        "0404040404040404040404040404040404040404040404040404040404040404",
        "04",
        "cd1388",
    ));
    let decoded = wire_decode::<DbResponse>(&five_members).expect("five members must decode");
    // The canonical re-encoding restores both members as nil entries, so
    // a server that announces the range keeps byte-identical wire bytes.
    let mut canonical = five_members;
    canonical[2] = 0x87; // payload fixmap 0x85 -> 0x87
    canonical.extend_from_slice(&[0x05, 0xc0, 0x06, 0xc0]);
    let reencoded = wire_encode(&decoded).expect("numeric re-encode");
    assert_eq!(reencoded, canonical, "canonical form keeps seven members");
    let DbResponse::RestSessionOpened {
        handle,
        generation,
        generation_nonce,
        certificate_sha256,
        expires_at_ns,
        query_version_min,
        query_version_max,
    } = decoded
    else {
        panic!("expected RestSessionOpened, got {decoded:?}");
    };
    assert_eq!(handle, vec![1; 32]);
    assert_eq!(generation, 2);
    assert_eq!(generation_nonce, vec![3; 32]);
    assert_eq!(certificate_sha256, vec![4; 32]);
    assert_eq!(expires_at_ns, 5000);
    assert_eq!(query_version_min, None, "absent member decodes as None");
    assert_eq!(query_version_max, None, "absent member decodes as None");

    let again = wire_decode::<DbResponse>(&reencoded).expect("canonical form decodes");
    assert!(
        matches!(
            &again,
            DbResponse::RestSessionOpened {
                query_version_min: None,
                query_version_max: None,
                ..
            }
        ),
        "round trip keeps absent members None: {again:?}"
    );
}

/// The announced range survives the round trip as `Some(min), Some(max)`
/// and keeps the numeric frame shape of the shared vectors (min 2, max 7).
#[test]
fn rest_session_opened_announced_range_roundtrip() {
    let response = DbResponse::RestSessionOpened {
        handle: vec![1; 32],
        generation: 2,
        generation_nonce: vec![3; 32],
        certificate_sha256: vec![4; 32],
        expires_at_ns: 5000,
        query_version_min: Some(2),
        query_version_max: Some(7),
    };
    let bytes = wire_encode(&response).expect("numeric encode");
    assert_eq!(&bytes[..2], &[0x81, 33], "prefix for id 33");
    let decoded = wire_decode::<DbResponse>(&bytes).expect("numeric decode");
    let DbResponse::RestSessionOpened {
        query_version_min,
        query_version_max,
        ..
    } = decoded
    else {
        panic!("expected RestSessionOpened, got {decoded:?}");
    };
    assert_eq!(query_version_min, Some(2));
    assert_eq!(query_version_max, Some(7));
}
