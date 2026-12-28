//! Round-trip and rejection tests for the key-login frames.

use crate::common::credential::{CredentialAlgorithm, HolderProof, UserPublicKey, UserSignature};
use crate::common::key_login::{
    KeyLoginChallenge, KeyLoginClientProofs, KEY_LOGIN_CHALLENGE_ID_BYTES,
};
use crate::common::wire::ChallengeRotationPayload;
use crate::frames::key_login::{
    KeyLoginChallengeFrame, KeyLoginGrantFrame, KeyLoginHelloFrame, KeyLoginProofsFrame,
    KEY_LOGIN_CHALLENGE_TAG, KEY_LOGIN_GRANT_TAG, KEY_LOGIN_HELLO_TAG, KEY_LOGIN_PROOFS_TAG,
};
use crate::frames::session::SessionGrant;

fn sample_hello() -> KeyLoginHelloFrame {
    KeyLoginHelloFrame {
        username: "alice".to_owned(),
        kid: "kid-1".to_owned(),
        algorithm: CredentialAlgorithm::Ed25519,
        client_nonce: [0x11; 32],
        audience: "shamir-db".to_owned(),
        session_signing_key: UserPublicKey::from_bytes([0x22; 32]),
        authority: "shamir.example:443".to_owned(),
    }
}

fn sample_challenge() -> KeyLoginChallengeFrame {
    KeyLoginChallengeFrame {
        connection_nonce: [0x51; 32],
        challenge: KeyLoginChallenge {
            server_nonce: [0x21; 32],
            challenge_id: [0x22; KEY_LOGIN_CHALLENGE_ID_BYTES],
            expires_at_ns: 1_000_000_000_000,
            server_identity_key: [0xdb; 32],
            server_identity_version: 7,
            challenge_rotation: None,
            challenge_sig: [0x7a; 64],
        },
    }
}

fn sample_proofs() -> KeyLoginProofsFrame {
    KeyLoginProofsFrame {
        challenge_id: [0x22; KEY_LOGIN_CHALLENGE_ID_BYTES],
        proofs: KeyLoginClientProofs {
            credential_proof: UserSignature::from_bytes([0xc3; 64]),
            session_key_proof: HolderProof::Ed25519([0x13; 64]),
            server_identity_key: [0xdb; 32],
            challenge_transcript_hash: [0x88; 32],
        },
    }
}

fn sample_session_grant() -> SessionGrant {
    SessionGrant {
        internal_identity: crate::common::handle::SessionIdentity::from_bytes([0x63; 32]),
        handle: crate::common::handle::SessionHandle::from_bytes([0x62; 32]),
        generation: crate::common::handle::Generation::from_u64(9),
        generation_nonce: crate::common::handle::GenerationNonce::from_bytes([0x64; 32]),
        connection_nonce: crate::common::handle::ConnectionNonce::from_bytes([0x51; 32]),
        expires_at_ns: 1_000_000_000_000,
        server_query_version: 5,
        server_min_query_version: None,
        dictionaries: Vec::new(),
    }
}

fn sample_grant() -> KeyLoginGrantFrame {
    KeyLoginGrantFrame {
        username: "alice".to_owned(),
        kid: "kid-1".to_owned(),
        session_signing_key: UserPublicKey::from_bytes([0x22; 32]),
        audience: "shamir-db".to_owned(),
        server_identity_key: [0xdb; 32],
        server_identity_version: 7,
        challenge_transcript_hash: [0x88; 32],
        receipt_sig: [0x99; 64],
        session: sample_session_grant(),
    }
}

#[test]
fn hello_round_trip() {
    let frame = sample_hello();
    let bytes = frame.encode().expect("encode");
    assert_eq!(bytes[0], 0x98);
    assert_eq!(bytes[1], KEY_LOGIN_HELLO_TAG);
    let decoded = KeyLoginHelloFrame::decode(&bytes).expect("decode");
    assert_eq!(decoded, frame);
    assert_eq!(decoded.to_hello(), frame.to_hello());
    assert_eq!(
        KeyLoginHelloFrame::from_hello(&frame.to_hello(), &frame.authority),
        frame
    );
}

#[test]
fn challenge_round_trip() {
    let frame = sample_challenge();
    let bytes = frame.encode().expect("encode");
    assert_eq!(bytes[0], 0x99);
    assert_eq!(bytes[1], KEY_LOGIN_CHALLENGE_TAG);
    assert_eq!(
        KeyLoginChallengeFrame::decode(&bytes).expect("decode"),
        frame
    );
}

#[test]
fn challenge_round_trip_with_rotation() {
    let mut frame = sample_challenge();
    frame.challenge.challenge_rotation = Some(ChallengeRotationPayload {
        previous_pub: [0xaa; 32],
        transition_until_ns: 42,
        rotation_proof: [0xbb; 64],
    });
    let bytes = frame.encode().expect("encode");
    let decoded = KeyLoginChallengeFrame::decode(&bytes).expect("decode");
    assert_eq!(decoded, frame);
    let payload = decoded.challenge.challenge_rotation.expect("rotation");
    assert_eq!(payload.previous_pub, [0xaa; 32]);
    assert_eq!(payload.transition_until_ns, 42);
    assert_eq!(payload.rotation_proof, [0xbb; 64]);
}

#[test]
fn proofs_round_trip() {
    let frame = sample_proofs();
    let bytes = frame.encode().expect("encode");
    assert_eq!(bytes[0], 0x96);
    assert_eq!(bytes[1], KEY_LOGIN_PROOFS_TAG);
    assert_eq!(KeyLoginProofsFrame::decode(&bytes).expect("decode"), frame);
}

#[test]
fn grant_round_trip() {
    let frame = sample_grant();
    let bytes = frame.encode().expect("encode");
    assert_eq!(bytes[0], 0xdc);
    assert_eq!(bytes[1], 0x00);
    assert_eq!(bytes[2], 0x11);
    assert_eq!(bytes[3], KEY_LOGIN_GRANT_TAG);
    assert_eq!(KeyLoginGrantFrame::decode(&bytes).expect("decode"), frame);
    assert_eq!(frame.to_grant(), frame.to_grant());
}

#[test]
fn hello_rejects_wrong_tag() {
    let mut bytes = sample_hello().encode().expect("encode");
    bytes[1] = 0x11;
    assert!(KeyLoginHelloFrame::decode(&bytes).is_err());
}

#[test]
fn hello_rejects_map_encoding() {
    let fields = rmpv::Value::Map(vec![
        (rmpv::Value::from("username"), rmpv::Value::from("alice")),
        (rmpv::Value::from("kid"), rmpv::Value::from("kid-1")),
    ]);
    let bytes = rmp_serde::to_vec(&fields).expect("map encode");
    assert!(KeyLoginHelloFrame::decode(&bytes).is_err());
}

#[test]
fn hello_rejects_wrong_field_count() {
    let mut bytes = sample_hello().encode().expect("encode");
    bytes[0] = 0x97; // array of 7 instead of 8
    let truncated = &bytes[..bytes.len() - 1];
    assert!(KeyLoginHelloFrame::decode(truncated).is_err());
    assert!(KeyLoginHelloFrame::decode(&bytes).is_err());
}

#[test]
fn hello_rejects_trailing_byte() {
    let mut bytes = sample_hello().encode().expect("encode");
    bytes.push(0x00);
    assert!(KeyLoginHelloFrame::decode(&bytes).is_err());
}

#[test]
fn hello_rejects_wrong_bin_length() {
    let mut bytes = sample_hello().encode().expect("encode");
    // client_nonce bin length byte is at offset 4 (tag) + ... shrink it.
    let pos = bytes.iter().position(|&b| b == 0x11).expect("nonce byte") - 1;
    bytes[pos] = 0x1f;
    assert!(KeyLoginHelloFrame::decode(&bytes).is_err());
}

#[test]
fn hello_rejects_unknown_algorithm() {
    let mut bytes = sample_hello().encode().expect("encode");
    let pos = bytes
        .iter()
        .position(|&b| b == 0x01)
        .expect("algorithm byte");
    bytes[pos] = 0x09;
    assert!(KeyLoginHelloFrame::decode(&bytes).is_err());
}

#[test]
fn proofs_reject_trailing_byte() {
    let mut bytes = sample_proofs().encode().expect("encode");
    bytes.push(0x00);
    assert!(KeyLoginProofsFrame::decode(&bytes).is_err());
}

#[test]
fn grant_reject_trailing_byte() {
    let mut bytes = sample_grant().encode().expect("encode");
    bytes.push(0x00);
    assert!(KeyLoginGrantFrame::decode(&bytes).is_err());
}

#[test]
fn challenge_reject_wrong_bin_length() {
    let mut bytes = sample_challenge().encode().expect("encode");
    let pos = bytes.iter().position(|&b| b == 0x21).expect("nonce byte") - 1;
    bytes[pos] = 0x1f;
    assert!(KeyLoginChallengeFrame::decode(&bytes).is_err());
}
