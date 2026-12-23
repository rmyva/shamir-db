use std::sync::Arc;
use std::thread;

use zeroize::Zeroizing;

use crate::common::credential::{HolderProof, HolderSigner};
use crate::common::crypto::Ed25519Keypair;
use crate::common::envelope::RequestEnvelope;
use crate::common::handle::{HandleDigest, SessionHandle};
use crate::common::proof_envelope::{
    build_request_proof_transcript, AuthenticatedRequestEnvelope, ProofRequestFrame,
    SequenceClaimer, SequenceVerifier, SessionDirection, PROOF_ROLE_REQUEST,
};

fn sample_envelope() -> AuthenticatedRequestEnvelope {
    AuthenticatedRequestEnvelope {
        handle_digest: HandleDigest::from_bytes([0x11; 32]),
        generation: 1,
        connection_nonce: [0x22; 32],
        generation_nonce: [0x33; 32],
        sequence: 2,
        request_id: Some(3),
        body: vec![0xaa, 0xbb],
    }
}

fn sample_ed_signer() -> HolderSigner {
    HolderSigner::Ed25519(Ed25519Keypair::from_seed(&[0x31; 32]))
}

fn sample_mac_signer() -> HolderSigner {
    HolderSigner::Mac(Zeroizing::new([0x41; 32]))
}

#[test]
fn authenticated_envelope_round_trip_and_exact_layout() {
    let envelope = sample_envelope();
    let encoded = envelope.to_msgpack().unwrap();

    let mut expected = Vec::new();
    expected.push(0x97);
    expected.extend_from_slice(&[0xc4, 0x20]);
    expected.extend_from_slice(&[0x11; 32]);
    expected.push(0x01);
    expected.extend_from_slice(&[0xc4, 0x20]);
    expected.extend_from_slice(&[0x22; 32]);
    expected.extend_from_slice(&[0xc4, 0x20]);
    expected.extend_from_slice(&[0x33; 32]);
    expected.push(0x02);
    expected.push(0x03);
    expected.extend_from_slice(&[0xc4, 0x02, 0xaa, 0xbb]);
    assert_eq!(encoded, expected);
    assert_eq!(
        AuthenticatedRequestEnvelope::from_msgpack(&encoded).unwrap(),
        envelope
    );

    let mut none_envelope = sample_envelope();
    none_envelope.request_id = None;
    let none_encoded = none_envelope.to_msgpack().unwrap();
    let value: rmpv::Value = rmp_serde::from_slice(&none_encoded).unwrap();
    let fields = value.as_array().unwrap();
    assert_eq!(fields.len(), 7);
    assert!(matches!(&fields[5], rmpv::Value::Nil));
    assert_eq!(
        AuthenticatedRequestEnvelope::from_msgpack(&none_encoded).unwrap(),
        none_envelope
    );
}

#[test]
fn proof_frame_sign_verify_and_wire_shape() {
    for signer in [sample_ed_signer(), sample_mac_signer()] {
        let envelope = sample_envelope();
        let frame = ProofRequestFrame::sign(envelope.clone(), &signer).unwrap();
        let verifier = signer.verifying();

        assert!(frame.verify(&verifier));
        assert_eq!(frame.envelope(), &envelope);
        assert_eq!(
            frame.authenticated_bytes(),
            envelope.to_msgpack().unwrap().as_slice()
        );

        let proof_bytes = frame.proof().encode();
        assert!(frame
            .authenticated_bytes()
            .windows(proof_bytes.len())
            .all(|window| window != proof_bytes.as_slice()));

        let encoded = frame.to_msgpack().unwrap();
        let value: rmpv::Value = rmp_serde::from_slice(&encoded).unwrap();
        let fields = value.as_array().unwrap();
        assert_eq!(fields.len(), 3);
        assert_eq!(fields[0].as_u64(), Some(u64::from(PROOF_ROLE_REQUEST)));
        match &fields[1] {
            rmpv::Value::Binary(bytes) => {
                assert_eq!(bytes.as_slice(), frame.authenticated_bytes())
            }
            _ => panic!("authenticated bytes must be bin"),
        }
        match &fields[2] {
            rmpv::Value::Binary(bytes) => assert_eq!(bytes.as_slice(), proof_bytes.as_slice()),
            _ => panic!("proof must be bin"),
        }

        let decoded = ProofRequestFrame::from_msgpack(&encoded).unwrap();
        assert_eq!(decoded.envelope(), frame.envelope());
        assert_eq!(decoded.authenticated_bytes(), frame.authenticated_bytes());
        assert_eq!(decoded.proof(), frame.proof());
        assert!(decoded.verify(&verifier));
    }
}

#[test]
fn proof_frame_rejects_holder_substitution_and_tampering() {
    let envelope = sample_envelope();
    let ed_a = HolderSigner::Ed25519(Ed25519Keypair::from_seed(&[0x51; 32]));
    let ed_b = HolderSigner::Ed25519(Ed25519Keypair::from_seed(&[0x52; 32]));
    let mac_a = sample_mac_signer();
    let mac_b = HolderSigner::Mac(Zeroizing::new([0x62; 32]));

    let ed_frame = ProofRequestFrame::sign(envelope.clone(), &ed_a).unwrap();
    assert!(!ed_frame.verify(&ed_b.verifying()));
    assert!(!ed_frame.verify(&mac_a.verifying()));

    let mac_frame = ProofRequestFrame::sign(envelope, &mac_a).unwrap();
    assert!(!mac_frame.verify(&mac_b.verifying()));
    assert!(!mac_frame.verify(&ed_a.verifying()));

    let mut proof_bytes = ed_frame.proof().encode();
    proof_bytes[1] ^= 0x01;
    let tampered = ProofRequestFrame::new(
        ed_frame.envelope().clone(),
        HolderProof::decode(&proof_bytes).unwrap(),
    )
    .unwrap();
    assert!(!tampered.verify(&ed_a.verifying()));
}

#[test]
fn proof_binds_all_envelope_fields() {
    let signer = sample_mac_signer();
    let verifier = signer.verifying();
    let base = sample_envelope();
    let frame = ProofRequestFrame::sign(base.clone(), &signer).unwrap();
    let proof = frame.proof().clone();

    let mut variants = Vec::new();

    let mut env = base.clone();
    env.connection_nonce = [0x44; 32];
    variants.push(env);

    let mut env = base.clone();
    env.generation_nonce = [0x45; 32];
    variants.push(env);

    let mut env = base.clone();
    env.handle_digest = HandleDigest::from_bytes([0x46; 32]);
    variants.push(env);

    let mut env = base.clone();
    env.generation = 2;
    variants.push(env);

    let mut env = base.clone();
    env.sequence = 3;
    variants.push(env);

    let mut env = base.clone();
    env.request_id = None;
    variants.push(env);

    let mut env = base.clone();
    env.request_id = Some(4);
    variants.push(env);

    let mut env = base.clone();
    env.body = vec![0xaa, 0xbc];
    variants.push(env);

    for env in variants {
        let tampered = ProofRequestFrame::new(env, proof.clone()).unwrap();
        assert!(!tampered.verify(&verifier));
    }
}

#[test]
fn transcript_binds_direction_and_authenticated_bytes() {
    let envelope = sample_envelope();
    let frame = ProofRequestFrame::sign(envelope.clone(), &sample_ed_signer()).unwrap();

    let client_to_server = frame.proof_transcript(SessionDirection::ClientToServer);
    let server_to_client = frame.proof_transcript(SessionDirection::ServerToClient);
    assert_ne!(client_to_server, server_to_client);
    assert!(client_to_server.starts_with(b"SHAMIR-SESSION-REQUEST-v1"));

    let rebuilt = build_request_proof_transcript(
        SessionDirection::ClientToServer,
        &envelope,
        frame.authenticated_bytes(),
    );
    assert_eq!(rebuilt, client_to_server);

    let mut tampered_bytes = frame.authenticated_bytes().to_vec();
    let last = tampered_bytes.len() - 1;
    tampered_bytes[last] ^= 0xff;
    let tampered = build_request_proof_transcript(
        SessionDirection::ClientToServer,
        &envelope,
        &tampered_bytes,
    );
    assert_ne!(tampered, client_to_server);
}

#[test]
fn sequence_claimer_single_and_multithreaded() {
    let claimer = SequenceClaimer::new();
    assert_eq!(claimer.claim(), Some(0));
    assert_eq!(claimer.claim(), Some(1));
    assert_eq!(claimer.claim(), Some(2));

    let shared = Arc::new(SequenceClaimer::new());
    let mut handles = Vec::new();
    for _ in 0..8 {
        let worker = Arc::clone(&shared);
        handles.push(thread::spawn(move || {
            let mut claimed = Vec::with_capacity(64);
            for _ in 0..64 {
                claimed.push(worker.claim().unwrap());
            }
            claimed
        }));
    }
    let mut all = Vec::new();
    for handle in handles {
        all.extend(handle.join().unwrap());
    }
    all.sort();
    assert_eq!(all, (0..512u64).collect::<Vec<u64>>());

    assert!(SequenceClaimer::with_next(u64::MAX).claim().is_none());
    assert_eq!(
        SequenceClaimer::with_next(u64::MAX - 1).claim(),
        Some(u64::MAX - 1)
    );
}

#[test]
fn sequence_verifier_accepts_in_order_and_rejects_violations() {
    let connection_nonce = [0x77; 32];
    let mut verifier = SequenceVerifier::new(connection_nonce);
    assert_eq!(verifier.connection_nonce(), &connection_nonce);
    assert_eq!(verifier.next_sequence(), Some(0));

    assert!(verifier.accept(&connection_nonce, 0).is_ok());
    assert_eq!(verifier.next_sequence(), Some(1));
    assert!(verifier.accept(&connection_nonce, 1).is_ok());
    assert!(verifier.accept(&connection_nonce, 2).is_ok());
    assert_eq!(verifier.next_sequence(), Some(3));

    assert!(verifier.accept(&connection_nonce, 0).is_err());
    assert!(verifier.accept(&connection_nonce, 2).is_err());
    assert!(verifier.accept(&connection_nonce, 4).is_err());
    assert_eq!(verifier.next_sequence(), Some(3));

    assert!(verifier.accept(&[0x78; 32], 3).is_err());
    assert_eq!(verifier.next_sequence(), Some(3));
    assert!(verifier.accept(&connection_nonce, 3).is_ok());

    let mut wrap = SequenceVerifier::with_next(connection_nonce, Some(u64::MAX));
    assert!(wrap.accept(&connection_nonce, u64::MAX).is_ok());
    assert_eq!(wrap.next_sequence(), None);
    assert!(wrap.accept(&connection_nonce, 0).is_err());

    let mut exhausted = SequenceVerifier::with_next(connection_nonce, None);
    assert!(exhausted.accept(&connection_nonce, 0).is_err());
}

#[test]
fn strict_decoding_rejects_legacy_and_malformed() {
    let signer = sample_ed_signer();
    let frame = ProofRequestFrame::sign(sample_envelope(), &signer).unwrap();
    let proof_bytes = frame.proof().encode();
    let auth_bytes = frame.authenticated_bytes().to_vec();

    let legacy = RequestEnvelope::new([0u8; 32], Some(7), vec![0xaa, 0xbb])
        .to_msgpack()
        .unwrap();
    assert!(ProofRequestFrame::from_msgpack(&legacy).is_err());
    assert!(AuthenticatedRequestEnvelope::from_msgpack(&legacy).is_err());

    let frame_bytes = frame.to_msgpack().unwrap();
    assert!(ProofRequestFrame::from_msgpack(&frame_bytes).is_ok());
    let mut trailing = frame_bytes;
    trailing.push(0x00);
    assert!(ProofRequestFrame::from_msgpack(&trailing).is_err());

    let wrong_role = rmp_serde::to_vec(&(
        0u64,
        serde_bytes::Bytes::new(&auth_bytes),
        serde_bytes::Bytes::new(&proof_bytes),
    ))
    .unwrap();
    assert!(ProofRequestFrame::from_msgpack(&wrong_role).is_err());

    let wrong_count =
        rmp_serde::to_vec(&(PROOF_ROLE_REQUEST, serde_bytes::Bytes::new(&auth_bytes))).unwrap();
    assert!(ProofRequestFrame::from_msgpack(&wrong_count).is_err());

    let non_bin_auth = rmp_serde::to_vec(&(
        PROOF_ROLE_REQUEST,
        "text",
        serde_bytes::Bytes::new(&proof_bytes),
    ))
    .unwrap();
    assert!(ProofRequestFrame::from_msgpack(&non_bin_auth).is_err());

    let non_bin_proof = rmp_serde::to_vec(&(
        PROOF_ROLE_REQUEST,
        serde_bytes::Bytes::new(&auth_bytes),
        7u64,
    ))
    .unwrap();
    assert!(ProofRequestFrame::from_msgpack(&non_bin_proof).is_err());

    let mut bad_proof = proof_bytes.clone();
    bad_proof[0] = 0xff;
    let unknown_kind = rmp_serde::to_vec(&(
        PROOF_ROLE_REQUEST,
        serde_bytes::Bytes::new(&auth_bytes),
        serde_bytes::Bytes::new(&bad_proof),
    ))
    .unwrap();
    assert!(ProofRequestFrame::from_msgpack(&unknown_kind).is_err());

    let mut broken_inner = auth_bytes.clone();
    broken_inner[0] = 0x96;
    let broken_frame = rmp_serde::to_vec(&(
        PROOF_ROLE_REQUEST,
        serde_bytes::Bytes::new(&broken_inner),
        serde_bytes::Bytes::new(&proof_bytes),
    ))
    .unwrap();
    assert!(ProofRequestFrame::from_msgpack(&broken_frame).is_err());

    let original = frame.authenticated_bytes();
    assert_eq!(original[35], 0x01);
    let mut non_canonical = Vec::with_capacity(original.len() + 1);
    non_canonical.extend_from_slice(&original[..35]);
    non_canonical.extend_from_slice(&[0xcc, 0x01]);
    non_canonical.extend_from_slice(&original[36..]);
    assert!(AuthenticatedRequestEnvelope::from_msgpack(&non_canonical).is_ok());
    let non_canonical_frame = rmp_serde::to_vec(&(
        PROOF_ROLE_REQUEST,
        serde_bytes::Bytes::new(&non_canonical),
        serde_bytes::Bytes::new(&proof_bytes),
    ))
    .unwrap();
    assert!(ProofRequestFrame::from_msgpack(&non_canonical_frame).is_err());

    let mut envelope_bytes = frame.envelope().to_msgpack().unwrap();
    envelope_bytes.push(0x00);
    assert!(AuthenticatedRequestEnvelope::from_msgpack(&envelope_bytes).is_err());
    let envelope_bytes = frame.envelope().to_msgpack().unwrap();
    assert!(AuthenticatedRequestEnvelope::from_msgpack(
        &envelope_bytes[..envelope_bytes.len() - 1]
    )
    .is_err());
}

#[test]
fn debug_outputs_redact_secrets() {
    let envelope = AuthenticatedRequestEnvelope {
        handle_digest: HandleDigest::from_bytes([0xab; 32]),
        generation: 5,
        connection_nonce: [0xab; 32],
        generation_nonce: [0xab; 32],
        sequence: 6,
        request_id: Some(7),
        body: vec![0xde; 16],
    };
    let envelope_debug = format!("{:?}", envelope);
    assert!(envelope_debug.contains("REDACTED"));
    assert!(!envelope_debug.contains("abab"));
    assert!(!envelope_debug.contains("171, 171"));
    assert!(!envelope_debug.contains("dede"));
    assert!(!envelope_debug.contains("222, 222"));

    let frame = ProofRequestFrame::new(envelope, HolderProof::Mac([0xcd; 32])).unwrap();
    let frame_debug = format!("{:?}", frame);
    assert!(frame_debug.contains("REDACTED"));
    assert!(!frame_debug.contains("abab"));
    assert!(!frame_debug.contains("cdcd"));
    assert!(!frame_debug.contains("171, 171"));
    assert!(!frame_debug.contains("205, 205"));
    assert!(!frame_debug.contains("dede"));
    assert!(!frame_debug.contains("222, 222"));
    assert!(frame_debug.contains("generation"));
    assert!(frame_debug.contains("sequence"));
    assert!(frame_debug.contains("request_id"));
}

#[test]
fn proof_from_different_envelope_is_rejected() {
    let signer = sample_ed_signer();
    let env_a = sample_envelope();
    let mut env_b = sample_envelope();
    env_b.sequence = 9;
    let frame_b = ProofRequestFrame::sign(env_b, &signer).unwrap();
    let proof_b = frame_b.proof().clone();
    let frame_a = ProofRequestFrame::new(env_a, proof_b).unwrap();
    assert!(!frame_a.verify(&signer.verifying()));
}

#[derive(serde::Deserialize)]
struct EnvelopeVector {
    fixed: EnvelopeVectorFixed,
    expected: EnvelopeVectorExpected,
}

#[derive(serde::Deserialize)]
struct EnvelopeVectorFixed {
    session_key_seed_hex: String,
    handle_hex: String,
    connection_nonce_hex: String,
    generation_nonce_hex: String,
    request_sequence: u64,
    request_id: u32,
    request_body_hex: String,
    reconnect_generation: u64,
}

#[derive(serde::Deserialize)]
struct EnvelopeVectorExpected {
    request_envelope_bytes_hex: String,
    request_frame_bytes_hex: String,
    request_proof_transcript_hex: String,
    request_proof_sig_hex: String,
}

#[test]
fn auth_key_session_vector_pins_envelope_and_frame() {
    let vector: EnvelopeVector = toml::from_str(include_str!(
        "../../../../test-vectors/auth_key_session_v1.toml"
    ))
    .unwrap();
    let session_seed: [u8; 32] = hex::decode(&vector.fixed.session_key_seed_hex)
        .unwrap()
        .try_into()
        .unwrap();
    let session_keypair = Ed25519Keypair::from_seed(&session_seed);
    let handle_bytes: [u8; 32] = hex::decode(&vector.fixed.handle_hex)
        .unwrap()
        .try_into()
        .unwrap();
    let connection_nonce: [u8; 32] = hex::decode(&vector.fixed.connection_nonce_hex)
        .unwrap()
        .try_into()
        .unwrap();
    let generation_nonce: [u8; 32] = hex::decode(&vector.fixed.generation_nonce_hex)
        .unwrap()
        .try_into()
        .unwrap();

    let envelope = AuthenticatedRequestEnvelope {
        handle_digest: SessionHandle::from_bytes(handle_bytes).digest(),
        generation: vector.fixed.reconnect_generation,
        connection_nonce,
        generation_nonce,
        sequence: vector.fixed.request_sequence,
        request_id: Some(vector.fixed.request_id),
        body: hex::decode(&vector.fixed.request_body_hex).unwrap(),
    };
    let envelope_bytes = envelope.to_msgpack().unwrap();
    assert_eq!(
        hex::encode(&envelope_bytes),
        vector.expected.request_envelope_bytes_hex
    );

    let signer = HolderSigner::Ed25519(session_keypair.clone());
    let frame = ProofRequestFrame::sign(envelope, &signer).unwrap();
    assert_eq!(
        hex::encode(frame.to_msgpack().unwrap()),
        vector.expected.request_frame_bytes_hex
    );
    assert_eq!(
        hex::encode(frame.proof_transcript(SessionDirection::ClientToServer)),
        vector.expected.request_proof_transcript_hex
    );
    let signature: [u8; 64] = hex::decode(&vector.expected.request_proof_sig_hex)
        .unwrap()
        .try_into()
        .unwrap();
    assert!(matches!(
        frame.proof(),
        HolderProof::Ed25519(actual) if *actual == signature
    ));
    assert!(frame.verify(&signer.verifying()));
}
