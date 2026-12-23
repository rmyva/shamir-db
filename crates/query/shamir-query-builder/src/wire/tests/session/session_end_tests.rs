//! Numeric wire round-trip tests for the session-ending request builders.

use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::DbRequest;

use crate::wire::admin::{kick_sessions, logout};

#[test]
fn logout_roundtrip_states_its_choice() {
    for other_sessions in [false, true] {
        let bytes = wire_encode(&logout(other_sessions)).unwrap();
        assert!(bytes.starts_with(&[0x81, 32]), "prefix: {bytes:02x?}");
        match wire_decode::<DbRequest>(&bytes).unwrap() {
            DbRequest::Logout {
                other_sessions: decoded,
            } => assert_eq!(decoded, other_sessions),
            other => panic!("wrong variant: {other:?}"),
        }
    }
}

#[test]
fn kick_sessions_roundtrip() {
    let built = kick_sessions("alice").session(7).build();
    let literal = DbRequest::KickSessions {
        user: "alice".into(),
        session: Some(7),
        hmac: None,
    };
    let bytes = wire_encode(&built).unwrap();
    assert_eq!(bytes, wire_encode(&literal).unwrap());
    assert!(bytes.starts_with(&[0x81, 33]), "prefix: {bytes:02x?}");
    match wire_decode::<DbRequest>(&wire_encode(&kick_sessions("bob").build()).unwrap()).unwrap() {
        DbRequest::KickSessions {
            user,
            session,
            hmac,
        } => {
            assert_eq!(user, "bob");
            assert_eq!(session, None);
            assert_eq!(hmac, None);
        }
        other => panic!("wrong variant: {other:?}"),
    }
}
