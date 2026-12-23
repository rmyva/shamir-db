//! Round-trip and rejection tests for the post-handshake session frames.

use crate::common::credential::HolderSigner;
use crate::common::crypto::Ed25519Keypair;
use crate::common::envelope::{ErrorEnvelope, ResponseEnvelope};
use crate::common::handle::{
    ConnectionNonce, Generation, GenerationNonce, HandleDigest, SessionHandle, SessionIdentity,
};
use crate::common::proof_envelope::{
    AuthenticatedRequestEnvelope, ProofRequestFrame, PROOF_ROLE_REQUEST,
};
use crate::common::wire::RepoDictionarySnapshot;
use crate::frames::activation::ActivationGrantFrame;
use crate::frames::session::{SessionFrame, SessionGrant};

fn sample_session_grant() -> SessionGrant {
    SessionGrant {
        internal_identity: SessionIdentity::from_bytes([0x63; 32]),
        handle: SessionHandle::from_bytes([0x62; 32]),
        generation: Generation::from_u64(9),
        generation_nonce: GenerationNonce::from_bytes([0x64; 32]),
        connection_nonce: ConnectionNonce::from_bytes([0x51; 32]),
        expires_at_ns: 1_000_000_000_000,
        server_query_version: 5,
        dictionaries: Vec::new(),
    }
}

fn sample_request() -> ProofRequestFrame {
    let keypair = Ed25519Keypair::from_seed(&[0x43; 32]);
    let signer = HolderSigner::Ed25519(keypair);
    let envelope = AuthenticatedRequestEnvelope {
        handle_digest: HandleDigest::from_bytes([0xf9; 32]),
        generation: 2,
        connection_nonce: [0x51; 32],
        generation_nonce: [0x64; 32],
        sequence: 5,
        request_id: Some(9),
        body: vec![0xaa, 0xbb, 0xcc],
    };
    ProofRequestFrame::sign(envelope, &signer).expect("sign")
}

#[test]
fn request_frame_round_trip() {
    let frame = sample_request();
    let bytes = frame.to_msgpack().expect("encode");
    assert_eq!(bytes[1], PROOF_ROLE_REQUEST);
    let decoded = SessionFrame::decode(&bytes).expect("decode");
    match &decoded {
        SessionFrame::Request(request) => assert_eq!(request.proof(), frame.proof()),
        other => panic!("expected request frame, got {other:?}"),
    }
    assert_eq!(decoded.encode().expect("re-encode"), bytes);
}

#[test]
fn response_frame_round_trip() {
    let frame = SessionFrame::Response(ResponseEnvelope {
        request_id: Some(9),
        res: vec![0xdd, 0xee],
    });
    let bytes = frame.encode().expect("encode");
    assert_eq!(bytes[1], 1);
    assert!(matches!(
        SessionFrame::decode(&bytes).expect("decode"),
        SessionFrame::Response(_)
    ));
    assert_eq!(
        SessionFrame::decode(&bytes)
            .expect("decode")
            .encode()
            .expect("re-encode"),
        bytes
    );
}

#[test]
fn error_frame_round_trip() {
    let frame = SessionFrame::Error(ErrorEnvelope {
        request_id: Some(9),
        error: "invalid_request".to_owned(),
    });
    let bytes = frame.encode().expect("encode");
    assert_eq!(bytes[1], 2);
    assert!(matches!(
        SessionFrame::decode(&bytes).expect("decode"),
        SessionFrame::Error(_)
    ));
}

#[test]
fn rejects_legacy_role_zero() {
    let bytes = rmp_serde::to_vec(&rmpv::Value::Array(vec![
        rmpv::Value::from(0u8),
        rmpv::Value::Binary(vec![0x00; 32]),
        rmpv::Value::Nil,
        rmpv::Value::Binary(vec![0xaa]),
    ]))
    .expect("encode");
    assert!(SessionFrame::decode(&bytes).is_err());
}

#[test]
fn rejects_legacy_role_three() {
    let bytes = rmp_serde::to_vec(&rmpv::Value::Array(vec![
        rmpv::Value::from(3u8),
        rmpv::Value::Binary(vec![0xaa]),
    ]))
    .expect("encode");
    assert!(SessionFrame::decode(&bytes).is_err());
}

#[test]
fn rejects_trailing_bytes() {
    let mut bytes = sample_request().to_msgpack().expect("encode");
    bytes.push(0x00);
    assert!(SessionFrame::decode(&bytes).is_err());
}

#[test]
fn request_body_stays_byte_identical() {
    let frame = sample_request();
    let bytes = frame.to_msgpack().expect("encode");
    let decoded = ProofRequestFrame::from_msgpack(&bytes).expect("decode");
    assert_eq!(decoded.envelope().body, vec![0xaa, 0xbb, 0xcc]);
    assert_eq!(decoded.authenticated_bytes(), frame.authenticated_bytes());
    let envelope_bytes = frame.authenticated_bytes();
    assert!(envelope_bytes.windows(3).any(|w| w == [0xaa, 0xbb, 0xcc]));
}

#[test]
fn grant_round_trip_with_dictionaries() {
    let mut grant = sample_session_grant();
    grant.dictionaries = vec![RepoDictionarySnapshot {
        database: "default".to_owned(),
        repo: "main".to_owned(),
        incarnation: [0xab; 16],
        watermark: 1,
        complete: true,
        entries: vec![(1, "id".to_owned())],
    }];
    // Round-trip through an activation grant frame (8 session values + tag).
    let frame = ActivationGrantFrame { session: grant };
    let bytes = frame.encode().expect("encode");
    let decoded = ActivationGrantFrame::decode(&bytes).expect("decode");
    assert_eq!(decoded.session, frame.session);
}
