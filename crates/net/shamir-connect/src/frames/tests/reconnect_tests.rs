//! Round-trip and rejection tests for the reconnect frames.

use crate::common::credential::HolderProof;
use crate::common::handle::{HandleDigest, SessionHandle};
use crate::common::types::{BindingMode, TransportKind};
use crate::frames::reconnect::{
    ReconnectChallengeFrame, ReconnectGrantFrame, ReconnectProofFrame, ReconnectRequestFrame,
    RECONNECT_CHALLENGE_TAG, RECONNECT_GRANT_TAG, RECONNECT_PROOF_TAG, RECONNECT_REQUEST_TAG,
};
use crate::frames::session::SessionGrant;

fn sample_session_grant() -> SessionGrant {
    SessionGrant {
        internal_identity: crate::common::handle::SessionIdentity::from_bytes([0x63; 32]),
        handle: SessionHandle::from_bytes([0x62; 32]),
        generation: crate::common::handle::Generation::from_u64(9),
        generation_nonce: crate::common::handle::GenerationNonce::from_bytes([0x64; 32]),
        connection_nonce: crate::common::handle::ConnectionNonce::from_bytes([0x51; 32]),
        expires_at_ns: 1_000_000_000_000,
        server_query_version: 5,
        server_min_query_version: None,
        dictionaries: Vec::new(),
    }
}

fn sample_request(origin: Option<String>) -> ReconnectRequestFrame {
    ReconnectRequestFrame {
        handle: SessionHandle::from_bytes([0x62; 32]),
        client_nonce: [0x33; 32],
        audience: "shamir-db".to_owned(),
        origin,
        listener_profile: "listener-tcp".to_owned(),
        transport_kind: TransportKind::Tcp,
        binding_mode: BindingMode::TlsExporter,
        tls_exporter_or_zeros: [0x9b; 32],
        server_identity_version: 7,
    }
}

fn sample_challenge(origin: Option<String>) -> ReconnectChallengeFrame {
    ReconnectChallengeFrame {
        handle_digest: HandleDigest::from_bytes([0xf9; 32]),
        generation: 2,
        generation_nonce: [0x64; 32],
        client_nonce: [0x33; 32],
        server_nonce: [0x34; 32],
        new_connection_nonce: [0x35; 32],
        audience: "shamir-db".to_owned(),
        origin,
        listener_profile: "listener-tcp".to_owned(),
        transport_kind: TransportKind::Tcp,
        binding_mode: BindingMode::TlsExporter,
        tls_exporter_or_zeros: [0x9b; 32],
        server_identity_key: [0xdb; 32],
        server_identity_version: 7,
        expires_at_ns: 1_000_000_000_000,
        challenge_sig: [0xc2; 64],
    }
}

#[test]
fn request_round_trip_nil_origin() {
    let frame = sample_request(None);
    let bytes = frame.encode().expect("encode");
    assert_eq!(bytes[0], 0x9a);
    assert_eq!(bytes[1], RECONNECT_REQUEST_TAG);
    assert_eq!(
        ReconnectRequestFrame::decode(&bytes).expect("decode"),
        frame
    );
}

#[test]
fn request_round_trip_some_origin() {
    let frame = sample_request(Some("https://new.example".to_owned()));
    let bytes = frame.encode().expect("encode");
    assert_eq!(
        ReconnectRequestFrame::decode(&bytes).expect("decode"),
        frame
    );
}

#[test]
fn challenge_round_trip() {
    let frame = sample_challenge(Some("https://new.example".to_owned()));
    let bytes = frame.encode().expect("encode");
    assert_eq!(bytes[0], 0xdc);
    assert_eq!(bytes[1], 0x00);
    assert_eq!(bytes[2], 0x11);
    assert_eq!(bytes[3], RECONNECT_CHALLENGE_TAG);
    assert_eq!(
        ReconnectChallengeFrame::decode(&bytes).expect("decode"),
        frame
    );
}

#[test]
fn proof_round_trip() {
    let frame = ReconnectProofFrame {
        proof: HolderProof::Ed25519([0x2a; 64]),
    };
    let bytes = frame.encode().expect("encode");
    assert_eq!(bytes[0], 0x92);
    assert_eq!(bytes[1], RECONNECT_PROOF_TAG);
    assert_eq!(ReconnectProofFrame::decode(&bytes).expect("decode"), frame);
}

#[test]
fn grant_round_trip() {
    let frame = ReconnectGrantFrame {
        session: sample_session_grant(),
    };
    let bytes = frame.encode().expect("encode");
    assert_eq!(bytes[0], 0x99);
    assert_eq!(bytes[1], RECONNECT_GRANT_TAG);
    assert_eq!(ReconnectGrantFrame::decode(&bytes).expect("decode"), frame);
}

#[test]
fn request_rejects_wrong_tag() {
    let mut bytes = sample_request(None).encode().expect("encode");
    bytes[1] = RECONNECT_PROOF_TAG;
    assert!(ReconnectRequestFrame::decode(&bytes).is_err());
}

#[test]
fn request_rejects_trailing_byte() {
    let mut bytes = sample_request(None).encode().expect("encode");
    bytes.push(0x00);
    assert!(ReconnectRequestFrame::decode(&bytes).is_err());
}

#[test]
fn challenge_rejects_trailing_byte() {
    let mut bytes = sample_challenge(None).encode().expect("encode");
    bytes.push(0x00);
    assert!(ReconnectChallengeFrame::decode(&bytes).is_err());
}

#[test]
fn request_rejects_invalid_transport_kind() {
    let mut bytes = sample_request(None).encode().expect("encode");
    // transport and binding bytes are the consecutive 0x01 0x01 pair
    // after the listener profile string.
    let pos = bytes
        .windows(2)
        .position(|w| w == [0x01, 0x01])
        .expect("transport/binding pair");
    bytes[pos] = 0x7f;
    assert!(ReconnectRequestFrame::decode(&bytes).is_err());
}
