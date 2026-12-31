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
        server_min_query_version: None,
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
        lineage_id: None,
        history_epoch: None,
        complete: true,
        entries: vec![(1, "id".to_owned())],
    }];
    // Round-trip through an activation grant frame (8 session values + tag).
    let frame = ActivationGrantFrame { session: grant };
    let bytes = frame.encode().expect("encode");
    let decoded = ActivationGrantFrame::decode(&bytes).expect("decode");
    assert_eq!(decoded.session, frame.session);
}

fn grant_with_range(min: Option<u8>, max: u8) -> SessionGrant {
    let mut grant = sample_session_grant();
    grant.server_query_version = max;
    grant.server_min_query_version = min;
    grant
}

fn slot_of(grant: &SessionGrant) -> rmpv::Value {
    grant.to_values().expect("encode")[6].clone()
}

fn decode_slot(slot: &[u8]) -> crate::common::error::Error {
    let values = sample_session_grant().to_values().expect("encode");
    let mut fields: Vec<Vec<u8>> = values
        .iter()
        .map(|value| rmp_serde::to_vec(value).expect("field encode"))
        .collect();
    fields[6] = slot.to_vec();
    let refs: Vec<&[u8]> = fields.iter().map(Vec::as_slice).collect();
    SessionGrant::from_values(&refs, 0, "test").expect_err("slot must be rejected")
}

#[test]
fn grant_range_round_trips() {
    let grant = grant_with_range(Some(2), 5);
    assert_eq!(
        slot_of(&grant),
        rmpv::Value::Array(vec![rmpv::Value::from(2u8), rmpv::Value::from(5u8)])
    );
    let frame = ActivationGrantFrame {
        session: grant.clone(),
    };
    let bytes = frame.encode().expect("encode");
    let decoded = ActivationGrantFrame::decode(&bytes).expect("decode");
    assert_eq!(decoded.session.server_query_version, 5);
    assert_eq!(decoded.session.server_min_query_version, Some(2));
    assert_eq!(decoded.session, grant);
}

#[test]
fn grant_equal_bounds_round_trips() {
    let grant = grant_with_range(Some(5), 5);
    let frame = ActivationGrantFrame {
        session: grant.clone(),
    };
    let bytes = frame.encode().expect("encode");
    let decoded = ActivationGrantFrame::decode(&bytes).expect("decode");
    assert_eq!(decoded.session.server_min_query_version, Some(5));
    assert_eq!(decoded.session, grant);
}

#[test]
fn legacy_grant_without_range_keeps_scalar_bytes() {
    let grant = grant_with_range(None, 5);
    let slot = slot_of(&grant);
    assert_eq!(
        rmp_serde::to_vec(&slot).expect("slot encode"),
        vec![0x05],
        "legacy slot must stay a scalar fixint"
    );
    let frame = ActivationGrantFrame {
        session: grant.clone(),
    };
    let bytes = frame.encode().expect("encode");
    let decoded = ActivationGrantFrame::decode(&bytes).expect("decode");
    assert_eq!(decoded.session.server_min_query_version, None);
    assert_eq!(decoded.session, grant);
}

#[test]
fn rejects_three_element_range_slot() {
    let error = decode_slot(&[0x93, 0x02, 0x05, 0x07]);
    assert!(matches!(error, crate::common::error::Error::Encoding(_)));
}

#[test]
fn rejects_out_of_range_bound() {
    let error = decode_slot(&[0xcd, 0x01, 0x2c, 0x05]);
    assert!(matches!(error, crate::common::error::Error::Encoding(_)));
}

#[test]
fn nil_slot_decodes_as_absent() {
    let values = sample_session_grant().to_values().expect("encode");
    let mut fields: Vec<Vec<u8>> = values
        .iter()
        .map(|value| rmp_serde::to_vec(value).expect("field encode"))
        .collect();
    fields[6] = vec![0xc0];
    let refs: Vec<&[u8]> = fields.iter().map(Vec::as_slice).collect();
    let grant = SessionGrant::from_values(&refs, 0, "test").expect("nil slot");
    assert_eq!(grant.server_query_version, 0);
    assert_eq!(grant.server_min_query_version, None);
}
