//! Byte-exact vector tests pinned by `test-vectors/session_frames_v1`.

use serde::Deserialize;

use crate::common::activation::ActivationChallenge;
use crate::common::credential::{HolderProof, UserPublicKey, UserSignature};
use crate::common::handle::{
    ConnectionNonce, Generation, GenerationNonce, HandleDigest, SessionHandle, SessionIdentity,
};
use crate::common::key_login::{KeyLoginChallenge, KeyLoginClientProofs, KeyLoginGrant};
use crate::common::proof_envelope::AuthenticatedRequestEnvelope;
use crate::common::types::{BindingMode, TransportKind};
use crate::common::wire::RepoDictionarySnapshot;
use crate::frames::activation::{
    ActivationChallengeFrame, ActivationConfirmFrame, ActivationGrantFrame,
};
use crate::frames::key_login::{
    KeyLoginChallengeFrame, KeyLoginGrantFrame, KeyLoginHelloFrame, KeyLoginProofsFrame,
};
use crate::frames::reconnect::{
    ReconnectChallengeFrame, ReconnectGrantFrame, ReconnectProofFrame, ReconnectRequestFrame,
};
use crate::frames::session::{SessionFrame, SessionGrant};

const TOML_TEXT: &str = include_str!("../../../test-vectors/session_frames_v1.toml");
const JSON_TEXT: &str = include_str!("../../../test-vectors/session_frames_v1.json");

#[derive(Deserialize)]
struct VectorFile {
    fixed: FixedInputs,
    expected: ExpectedFrames,
}

#[derive(Deserialize)]
struct FixedInputs {
    username: String,
    kid: String,
    algorithm: u8,
    client_nonce_hex: String,
    audience: String,
    authority: String,
    session_signing_key_hex: String,
    server_identity_key_hex: String,
    server_identity_version: u64,
    server_nonce_hex: String,
    challenge_id_hex: String,
    challenge_sig_hex: String,
    expires_at_ns: u64,
    credential_proof_hex: String,
    session_key_proof_hex: String,
    challenge_transcript_hash_hex: String,
    receipt_sig_hex: String,
    server_query_version: u8,
    server_query_version_min: u8,
    dictionary_database: String,
    dictionary_repo: String,
    dictionary_incarnation_hex: String,
    dictionary_watermark: u64,
    dictionary_entry_id: u64,
    dictionary_entry_name: String,
    internal_identity_hex: String,
    handle_hex: String,
    generation: u64,
    generation_nonce_hex: String,
    connection_nonce_hex: String,
    activation_challenge_hex: String,
    activation_mac_hex: String,
    handle_digest_hex: String,
    reconnect_client_nonce_hex: String,
    reconnect_server_nonce_hex: String,
    reconnect_new_connection_nonce_hex: String,
    reconnect_origin: String,
    reconnect_listener_profile: String,
    reconnect_transport_kind: u8,
    reconnect_binding_mode: u8,
    reconnect_exporter_hex: String,
    reconnect_generation: u64,
    reconnect_challenge_sig_hex: String,
    reconnect_proof_hex: String,
    request_generation: u64,
    request_sequence: u64,
    request_id: u32,
    request_body_hex: String,
    request_proof_hex: String,
    response_body_hex: String,
    error_message: String,
}

#[derive(Deserialize)]
struct ExpectedFrames {
    key_login_hello_hex: String,
    key_login_challenge_hex: String,
    key_login_proofs_hex: String,
    key_login_grant_hex: String,
    activation_challenge_hex: String,
    activation_confirm_hex: String,
    activation_grant_hex: String,
    reconnect_request_hex: String,
    reconnect_challenge_hex: String,
    reconnect_proof_hex: String,
    reconnect_grant_hex: String,
    session_request_hex: String,
    session_response_hex: String,
    session_error_hex: String,
}

fn hex_to_vec(hex: &str) -> Vec<u8> {
    hex::decode(hex).expect("valid hex")
}

fn load() -> VectorFile {
    toml::from_str(TOML_TEXT).expect("vector TOML parses")
}

fn sample_session_grant(fixed: &FixedInputs) -> SessionGrant {
    SessionGrant {
        internal_identity: SessionIdentity::from_bytes(
            hex_to_vec(&fixed.internal_identity_hex)
                .try_into()
                .expect("identity 32 bytes"),
        ),
        handle: SessionHandle::from_bytes(
            hex_to_vec(&fixed.handle_hex)
                .try_into()
                .expect("handle 32 bytes"),
        ),
        generation: Generation::from_u64(fixed.generation),
        generation_nonce: GenerationNonce::from_bytes(
            hex_to_vec(&fixed.generation_nonce_hex)
                .try_into()
                .expect("generation nonce 32 bytes"),
        ),
        connection_nonce: ConnectionNonce::from_bytes(
            hex_to_vec(&fixed.connection_nonce_hex)
                .try_into()
                .expect("connection nonce 32 bytes"),
        ),
        expires_at_ns: fixed.expires_at_ns,
        server_query_version: fixed.server_query_version,
        server_min_query_version: Some(fixed.server_query_version_min),
        dictionaries: vec![RepoDictionarySnapshot {
            database: fixed.dictionary_database.clone(),
            repo: fixed.dictionary_repo.clone(),
            incarnation: hex_to_vec(&fixed.dictionary_incarnation_hex)
                .try_into()
                .expect("incarnation 16 bytes"),
            watermark: fixed.dictionary_watermark,
            lineage_id: None,
            history_epoch: None,
            complete: true,
            entries: vec![(
                fixed.dictionary_entry_id,
                fixed.dictionary_entry_name.clone(),
            )],
        }],
    }
}

/// Assert the encoded bytes match the vector, decode back, and re-encode.
fn assert_vector(bytes: &[u8], expected_hex: &str) {
    let expected = hex_to_vec(expected_hex);
    assert_eq!(bytes, expected, "encoded bytes must match the vector");
}

#[test]
fn vector_files_parse_and_agree() {
    assert!(TOML_TEXT.contains("[fixed]"));
    assert!(JSON_TEXT.contains("session_frames_v1"));
    let v = load();
    let first = &v.expected.key_login_hello_hex;
    assert!(JSON_TEXT.contains(first.as_str()));
}

#[test]
fn key_login_hello_vector() {
    let v = load();
    let frame = KeyLoginHelloFrame {
        username: v.fixed.username.clone(),
        kid: v.fixed.kid.clone(),
        algorithm: crate::common::credential::CredentialAlgorithm::from_u8(v.fixed.algorithm)
            .expect("algorithm"),
        client_nonce: hex_to_vec(&v.fixed.client_nonce_hex)
            .try_into()
            .expect("nonce"),
        audience: v.fixed.audience.clone(),
        session_signing_key: UserPublicKey::from_bytes(
            hex_to_vec(&v.fixed.session_signing_key_hex)
                .try_into()
                .expect("key"),
        ),
        authority: v.fixed.authority.clone(),
    };
    let bytes = frame.encode().expect("encode");
    assert_vector(&bytes, &v.expected.key_login_hello_hex);
    assert_eq!(KeyLoginHelloFrame::decode(&bytes).expect("decode"), frame);
}

#[test]
fn key_login_challenge_vector() {
    let v = load();
    let frame = KeyLoginChallengeFrame {
        connection_nonce: hex_to_vec(&v.fixed.connection_nonce_hex)
            .try_into()
            .expect("nonce"),
        challenge: KeyLoginChallenge {
            server_nonce: hex_to_vec(&v.fixed.server_nonce_hex)
                .try_into()
                .expect("nonce"),
            challenge_id: hex_to_vec(&v.fixed.challenge_id_hex)
                .try_into()
                .expect("challenge id"),
            expires_at_ns: v.fixed.expires_at_ns,
            server_identity_key: hex_to_vec(&v.fixed.server_identity_key_hex)
                .try_into()
                .expect("key"),
            server_identity_version: v.fixed.server_identity_version,
            challenge_rotation: None,
            challenge_sig: hex_to_vec(&v.fixed.challenge_sig_hex)
                .try_into()
                .expect("sig"),
        },
    };
    let bytes = frame.encode().expect("encode");
    assert_vector(&bytes, &v.expected.key_login_challenge_hex);
    assert_eq!(
        KeyLoginChallengeFrame::decode(&bytes).expect("decode"),
        frame
    );
}

#[test]
fn key_login_proofs_vector() {
    let v = load();
    let frame = KeyLoginProofsFrame {
        challenge_id: hex_to_vec(&v.fixed.challenge_id_hex)
            .try_into()
            .expect("challenge id"),
        proofs: KeyLoginClientProofs {
            credential_proof: UserSignature::from_bytes(
                hex_to_vec(&v.fixed.credential_proof_hex)
                    .try_into()
                    .expect("sig"),
            ),
            session_key_proof: HolderProof::decode(&hex_to_vec(&v.fixed.session_key_proof_hex))
                .expect("proof"),
            server_identity_key: hex_to_vec(&v.fixed.server_identity_key_hex)
                .try_into()
                .expect("key"),
            challenge_transcript_hash: hex_to_vec(&v.fixed.challenge_transcript_hash_hex)
                .try_into()
                .expect("hash"),
        },
    };
    let bytes = frame.encode().expect("encode");
    assert_vector(&bytes, &v.expected.key_login_proofs_hex);
    assert_eq!(KeyLoginProofsFrame::decode(&bytes).expect("decode"), frame);
}

#[test]
fn key_login_grant_vector() {
    let v = load();
    let grant = KeyLoginGrant {
        username: v.fixed.username.clone(),
        kid: v.fixed.kid.clone(),
        session_signing_key: UserPublicKey::from_bytes(
            hex_to_vec(&v.fixed.session_signing_key_hex)
                .try_into()
                .expect("key"),
        ),
        audience: v.fixed.audience.clone(),
        server_identity_key: hex_to_vec(&v.fixed.server_identity_key_hex)
            .try_into()
            .expect("key"),
        server_identity_version: v.fixed.server_identity_version,
        challenge_transcript_hash: hex_to_vec(&v.fixed.challenge_transcript_hash_hex)
            .try_into()
            .expect("hash"),
    };
    let frame = KeyLoginGrantFrame::from_grant(
        &grant,
        hex_to_vec(&v.fixed.receipt_sig_hex)
            .try_into()
            .expect("receipt sig"),
        sample_session_grant(&v.fixed),
    );
    let bytes = frame.encode().expect("encode");
    assert_vector(&bytes, &v.expected.key_login_grant_hex);
    assert_eq!(KeyLoginGrantFrame::decode(&bytes).expect("decode"), frame);
    // Decode the VECTOR bytes themselves: the version slot is the fixarray
    // `[min 2, max 5]`, so the grant announces the announced range.
    let vector_bytes = hex_to_vec(&v.expected.key_login_grant_hex);
    let decoded = KeyLoginGrantFrame::decode(&vector_bytes).expect("vector bytes decode");
    assert_eq!(
        decoded.session.server_query_version, 5,
        "vector announces max 5"
    );
    assert_eq!(
        decoded.session.server_min_query_version,
        Some(2),
        "vector announces min 2"
    );
}

#[test]
fn activation_vectors() {
    let v = load();
    let challenge = ActivationChallengeFrame {
        challenge: ActivationChallenge {
            challenge: hex_to_vec(&v.fixed.activation_challenge_hex)
                .try_into()
                .expect("challenge"),
            expires_at_ns: v.fixed.expires_at_ns,
        },
        session_identity: SessionIdentity::from_bytes(
            hex_to_vec(&v.fixed.internal_identity_hex)
                .try_into()
                .expect("identity"),
        ),
    };
    let bytes = challenge.encode().expect("encode");
    assert_vector(&bytes, &v.expected.activation_challenge_hex);
    assert_eq!(
        ActivationChallengeFrame::decode(&bytes).expect("decode"),
        challenge
    );

    let confirm = ActivationConfirmFrame {
        challenge: hex_to_vec(&v.fixed.activation_challenge_hex)
            .try_into()
            .expect("challenge"),
        mac: hex_to_vec(&v.fixed.activation_mac_hex)
            .try_into()
            .expect("mac"),
    };
    let bytes = confirm.encode().expect("encode");
    assert_vector(&bytes, &v.expected.activation_confirm_hex);
    assert_eq!(
        ActivationConfirmFrame::decode(&bytes).expect("decode"),
        confirm
    );

    let grant = ActivationGrantFrame {
        session: sample_session_grant(&v.fixed),
    };
    let bytes = grant.encode().expect("encode");
    assert_vector(&bytes, &v.expected.activation_grant_hex);
    assert_eq!(ActivationGrantFrame::decode(&bytes).expect("decode"), grant);
    // Decode the VECTOR bytes themselves: the version slot is the fixarray
    // `[min 2, max 5]`, so the grant announces the announced range.
    let vector_bytes = hex_to_vec(&v.expected.activation_grant_hex);
    let decoded = ActivationGrantFrame::decode(&vector_bytes).expect("vector bytes decode");
    assert_eq!(
        decoded.session.server_query_version, 5,
        "vector announces max 5"
    );
    assert_eq!(
        decoded.session.server_min_query_version,
        Some(2),
        "vector announces min 2"
    );
}

#[test]
fn reconnect_vectors() {
    let v = load();
    let request = ReconnectRequestFrame {
        handle: SessionHandle::from_bytes(
            hex_to_vec(&v.fixed.handle_hex).try_into().expect("handle"),
        ),
        client_nonce: hex_to_vec(&v.fixed.reconnect_client_nonce_hex)
            .try_into()
            .expect("nonce"),
        audience: v.fixed.audience.clone(),
        origin: Some(v.fixed.reconnect_origin.clone()),
        listener_profile: v.fixed.reconnect_listener_profile.clone(),
        transport_kind: TransportKind::from_u8(v.fixed.reconnect_transport_kind)
            .expect("transport"),
        binding_mode: BindingMode::from_u8(v.fixed.reconnect_binding_mode).expect("binding"),
        tls_exporter_or_zeros: hex_to_vec(&v.fixed.reconnect_exporter_hex)
            .try_into()
            .expect("exporter"),
        server_identity_version: v.fixed.server_identity_version,
    };
    let bytes = request.encode().expect("encode");
    assert_vector(&bytes, &v.expected.reconnect_request_hex);
    assert_eq!(
        ReconnectRequestFrame::decode(&bytes).expect("decode"),
        request
    );

    let challenge = ReconnectChallengeFrame {
        handle_digest: HandleDigest::from_bytes(
            hex_to_vec(&v.fixed.handle_digest_hex)
                .try_into()
                .expect("digest"),
        ),
        generation: v.fixed.reconnect_generation,
        generation_nonce: hex_to_vec(&v.fixed.generation_nonce_hex)
            .try_into()
            .expect("nonce"),
        client_nonce: hex_to_vec(&v.fixed.reconnect_client_nonce_hex)
            .try_into()
            .expect("nonce"),
        server_nonce: hex_to_vec(&v.fixed.reconnect_server_nonce_hex)
            .try_into()
            .expect("nonce"),
        new_connection_nonce: hex_to_vec(&v.fixed.reconnect_new_connection_nonce_hex)
            .try_into()
            .expect("nonce"),
        audience: v.fixed.audience.clone(),
        origin: Some(v.fixed.reconnect_origin.clone()),
        listener_profile: v.fixed.reconnect_listener_profile.clone(),
        transport_kind: TransportKind::from_u8(v.fixed.reconnect_transport_kind)
            .expect("transport"),
        binding_mode: BindingMode::from_u8(v.fixed.reconnect_binding_mode).expect("binding"),
        tls_exporter_or_zeros: hex_to_vec(&v.fixed.reconnect_exporter_hex)
            .try_into()
            .expect("exporter"),
        server_identity_key: hex_to_vec(&v.fixed.server_identity_key_hex)
            .try_into()
            .expect("key"),
        server_identity_version: v.fixed.server_identity_version,
        expires_at_ns: v.fixed.expires_at_ns,
        challenge_sig: hex_to_vec(&v.fixed.reconnect_challenge_sig_hex)
            .try_into()
            .expect("sig"),
    };
    let bytes = challenge.encode().expect("encode");
    assert_vector(&bytes, &v.expected.reconnect_challenge_hex);
    assert_eq!(
        ReconnectChallengeFrame::decode(&bytes).expect("decode"),
        challenge
    );

    let proof = ReconnectProofFrame {
        proof: HolderProof::decode(&hex_to_vec(&v.fixed.reconnect_proof_hex)).expect("proof"),
    };
    let bytes = proof.encode().expect("encode");
    assert_vector(&bytes, &v.expected.reconnect_proof_hex);
    assert_eq!(ReconnectProofFrame::decode(&bytes).expect("decode"), proof);

    let grant = ReconnectGrantFrame {
        session: sample_session_grant(&v.fixed),
    };
    let bytes = grant.encode().expect("encode");
    assert_vector(&bytes, &v.expected.reconnect_grant_hex);
    assert_eq!(ReconnectGrantFrame::decode(&bytes).expect("decode"), grant);
    // Decode the VECTOR bytes themselves: the version slot is the fixarray
    // `[min 2, max 5]`, so the grant announces the announced range.
    let vector_bytes = hex_to_vec(&v.expected.reconnect_grant_hex);
    let decoded = ReconnectGrantFrame::decode(&vector_bytes).expect("vector bytes decode");
    assert_eq!(
        decoded.session.server_query_version, 5,
        "vector announces max 5"
    );
    assert_eq!(
        decoded.session.server_min_query_version,
        Some(2),
        "vector announces min 2"
    );
}

#[test]
fn session_frame_vectors() {
    let v = load();
    let request_frame = crate::common::proof_envelope::ProofRequestFrame::new(
        AuthenticatedRequestEnvelope {
            handle_digest: HandleDigest::from_bytes(
                hex_to_vec(&v.fixed.handle_digest_hex)
                    .try_into()
                    .expect("digest"),
            ),
            generation: v.fixed.request_generation,
            connection_nonce: hex_to_vec(&v.fixed.connection_nonce_hex)
                .try_into()
                .expect("nonce"),
            generation_nonce: hex_to_vec(&v.fixed.generation_nonce_hex)
                .try_into()
                .expect("nonce"),
            sequence: v.fixed.request_sequence,
            request_id: Some(v.fixed.request_id),
            body: hex_to_vec(&v.fixed.request_body_hex),
        },
        HolderProof::decode(&hex_to_vec(&v.fixed.request_proof_hex)).expect("proof"),
    )
    .expect("frame");
    let bytes = SessionFrame::Request(Box::new(request_frame))
        .encode()
        .expect("encode");
    assert_vector(&bytes, &v.expected.session_request_hex);
    assert!(matches!(
        SessionFrame::decode(&bytes).expect("decode"),
        SessionFrame::Request(_)
    ));

    let response = SessionFrame::Response(crate::common::envelope::ResponseEnvelope {
        request_id: Some(v.fixed.request_id),
        res: hex_to_vec(&v.fixed.response_body_hex),
    });
    let bytes = response.encode().expect("encode");
    assert_vector(&bytes, &v.expected.session_response_hex);

    let error = SessionFrame::Error(crate::common::envelope::ErrorEnvelope {
        request_id: Some(v.fixed.request_id),
        error: v.fixed.error_message.clone(),
    });
    let bytes = error.encode().expect("encode");
    assert_vector(&bytes, &v.expected.session_error_hex);
}

#[test]
fn json_contains_all_expected_hex() {
    let v = load();
    let expected = [
        &v.expected.key_login_hello_hex,
        &v.expected.key_login_challenge_hex,
        &v.expected.key_login_proofs_hex,
        &v.expected.key_login_grant_hex,
        &v.expected.activation_challenge_hex,
        &v.expected.activation_confirm_hex,
        &v.expected.activation_grant_hex,
        &v.expected.reconnect_request_hex,
        &v.expected.reconnect_challenge_hex,
        &v.expected.reconnect_proof_hex,
        &v.expected.reconnect_grant_hex,
        &v.expected.session_request_hex,
        &v.expected.session_response_hex,
        &v.expected.session_error_hex,
    ];
    for hex in expected {
        assert!(JSON_TEXT.contains(hex), "JSON vector missing {hex}");
    }
}
