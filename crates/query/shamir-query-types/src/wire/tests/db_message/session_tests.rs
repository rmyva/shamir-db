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

    let response = DbResponse::SessionsEnded(SessionsEnded { count: 3 });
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
