use crate::common::activation::{
    build_activation_mac, build_activation_transcript, derive_activation_holder_key,
};
use crate::common::credential::{
    verify_user_signature, CredentialAlgorithm, HolderProof, HolderSigner, UserPublicKey,
    UserSignature,
};
use crate::common::crypto::{ed25519_verify_strict, sha256, Ed25519Keypair};
use crate::common::domain_tags::{
    AUTH_KEY_FINGERPRINT_V1, KEY_LOGIN_CHALLENGE_V1, KEY_LOGIN_CREDENTIAL_PROOF_V1,
    KEY_LOGIN_HELLO_V1, KEY_LOGIN_RECEIPT_V1, KEY_LOGIN_SESSION_KEY_V1,
    SESSION_ACTIVATION_HOLDER_V1, SESSION_ACTIVATION_V1, SESSION_HANDLE_DIGEST_V1,
    SESSION_RECONNECT_CHALLENGE_V1, SESSION_RECONNECT_PROOF_V1, SESSION_REQUEST_V1,
};
use crate::common::handle::{HandleDigest, SessionHandle, SessionIdentity};
use crate::common::key_login::{
    build_key_login_challenge_transcript, build_key_login_credential_proof_transcript,
    build_key_login_hello_transcript, build_key_login_receipt_transcript,
    build_key_login_session_key_transcript, KeyLoginContext, KeyLoginHello,
};
use crate::common::proof_envelope::{
    build_request_proof_transcript, AuthenticatedRequestEnvelope, ProofRequestFrame,
    SessionDirection,
};
use crate::common::transcript::{write_binding_profile, SessionBindingProfile, Transcript};
use crate::common::types::{BindingMode, TransportKind};

#[cfg(feature = "server")]
use crate::server::family::reconnect::{
    build_reconnect_challenge_transcript, build_reconnect_proof_transcript,
    verify_reconnect_challenge, ReconnectChallenge,
};

fn profile() -> SessionBindingProfile {
    SessionBindingProfile::new(
        "listener-tcp".to_owned(),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0x5a; 32],
    )
}

#[test]
fn transcript_exact_byte_layout() {
    let mut transcript = Transcript::new(b"TAG");
    transcript
        .bytes(b"ab")
        .u8(0x7f)
        .u32(0x0102_0304)
        .u64(0x0102_0304_0506_0708)
        .optional_bytes(None)
        .optional_bytes(Some(b"xy"))
        .optional_u32(None)
        .optional_u32(Some(0x1122_3344));
    let encoded = transcript.finish();

    let mut expected = Vec::new();
    expected.extend_from_slice(b"TAG");
    expected.extend_from_slice(&[0, 0, 0, 2]);
    expected.extend_from_slice(b"ab");
    expected.push(0x7f);
    expected.extend_from_slice(&[0x01, 0x02, 0x03, 0x04]);
    expected.extend_from_slice(&[0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08]);
    expected.push(0);
    expected.push(1);
    expected.extend_from_slice(&[0, 0, 0, 2]);
    expected.extend_from_slice(b"xy");
    expected.push(0);
    expected.push(1);
    expected.extend_from_slice(&[0x11, 0x22, 0x33, 0x44]);

    assert_eq!(encoded, expected);
}

#[test]
fn transcript_finish_hash_matches_sha256_of_bytes() {
    let mut first = Transcript::new(b"TAG");
    first.bytes(b"hello").u32(7).optional_bytes(Some(b"world"));
    let bytes = first.finish();

    let mut second = Transcript::new(b"TAG");
    second.bytes(b"hello").u32(7).optional_bytes(Some(b"world"));
    let hash = second.finish_hash();

    assert_eq!(hash, sha256(&bytes));
}

#[test]
fn write_binding_profile_exact_order() {
    let profile = SessionBindingProfile::new(
        "listener-a".to_owned(),
        TransportKind::WebSocket,
        BindingMode::TlsExporter,
        [0x5a; 32],
    );
    let mut transcript = Transcript::new(b"P");
    write_binding_profile(&mut transcript, &profile);
    let encoded = transcript.finish();

    let mut expected = b"P".to_vec();
    expected.extend_from_slice(&[0, 0, 0, 10]);
    expected.extend_from_slice(b"listener-a");
    expected.push(0x02);
    expected.push(0x01);
    expected.extend_from_slice(&[0, 0, 0, 32]);
    expected.extend_from_slice(&[0x5a; 32]);

    assert_eq!(encoded, expected);
}

#[test]
fn domain_tags_are_distinct_ascii_and_prefixed() {
    let tags: [&[u8]; 12] = [
        AUTH_KEY_FINGERPRINT_V1,
        KEY_LOGIN_HELLO_V1,
        KEY_LOGIN_CHALLENGE_V1,
        KEY_LOGIN_CREDENTIAL_PROOF_V1,
        KEY_LOGIN_SESSION_KEY_V1,
        KEY_LOGIN_RECEIPT_V1,
        SESSION_ACTIVATION_V1,
        SESSION_ACTIVATION_HOLDER_V1,
        SESSION_HANDLE_DIGEST_V1,
        SESSION_REQUEST_V1,
        SESSION_RECONNECT_CHALLENGE_V1,
        SESSION_RECONNECT_PROOF_V1,
    ];

    for (index, tag) in tags.iter().enumerate() {
        assert!(!tag.is_empty());
        assert!(tag.starts_with(b"SHAMIR-"));
        assert!(tag.is_ascii());
        for (other_index, other) in tags.iter().enumerate() {
            if index != other_index {
                assert_ne!(tag, other);
            }
        }
    }

    assert_eq!(AUTH_KEY_FINGERPRINT_V1, b"SHAMIR-AUTH-KEY-FINGERPRINT-v1");
    assert_eq!(KEY_LOGIN_HELLO_V1, b"SHAMIR-KEY-LOGIN-HELLO-v1");
    assert_eq!(KEY_LOGIN_CHALLENGE_V1, b"SHAMIR-KEY-LOGIN-CHALLENGE-v1");
    assert_eq!(
        KEY_LOGIN_CREDENTIAL_PROOF_V1,
        b"SHAMIR-KEY-LOGIN-CREDENTIAL-PROOF-v1"
    );
    assert_eq!(KEY_LOGIN_SESSION_KEY_V1, b"SHAMIR-KEY-LOGIN-SESSION-KEY-v1");
    assert_eq!(KEY_LOGIN_RECEIPT_V1, b"SHAMIR-KEY-LOGIN-RECEIPT-v1");
    assert_eq!(SESSION_ACTIVATION_V1, b"SHAMIR-SESSION-ACTIVATION-v1");
    assert_eq!(
        SESSION_ACTIVATION_HOLDER_V1,
        b"SHAMIR-SESSION-ACTIVATION-HOLDER-v1"
    );
    assert_eq!(SESSION_HANDLE_DIGEST_V1, b"SHAMIR-SESSION-HANDLE-DIGEST-v1");
    assert_eq!(SESSION_REQUEST_V1, b"SHAMIR-SESSION-REQUEST-v1");
    assert_eq!(
        SESSION_RECONNECT_CHALLENGE_V1,
        b"SHAMIR-SESSION-RECONNECT-CHALLENGE-v1"
    );
    assert_eq!(
        SESSION_RECONNECT_PROOF_V1,
        b"SHAMIR-SESSION-RECONNECT-PROOF-v1"
    );
}

#[test]
fn binding_profile_debug_redacts_exporter() {
    let profile = SessionBindingProfile::new(
        "listener-a".to_owned(),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0xab; 32],
    );
    let debug = format!("{:?}", profile);
    assert!(debug.contains("REDACTED"));
    assert!(!debug.contains("abab"));
    assert!(!debug.contains("171, 171"));
}

#[derive(serde::Deserialize)]
struct AuthKeyVectorFixed {
    server_identity_seed_hex: String,
    server_identity_public_hex: String,
    user_credential_seed_hex: String,
    user_credential_public_hex: String,
    session_key_seed_hex: String,
    session_key_public_hex: String,
    client_nonce_hex: String,
    server_nonce_hex: String,
    challenge_id_hex: String,
    expires_at_ns: u64,
    connection_nonce_hex: String,
    generation_nonce_hex: String,
    generation: u64,
    handle_hex: String,
    identity_hex: String,
    activation_client_key_hex: String,
    activation_auth_message_hex: String,
    activation_challenge_hex: String,
    activation_session_identity_hex: String,
    request_sequence: u64,
    request_id: u32,
    request_body_hex: String,
    reconnect_generation: u64,
    reconnect_client_nonce_hex: String,
    reconnect_server_nonce_hex: String,
    reconnect_new_connection_nonce_hex: String,
    reconnect_expires_at_ns: u64,
    reconnect_exporter_hex: String,
}

#[derive(serde::Deserialize)]
struct AuthKeyVectorTags {
    auth_key_fingerprint_v1: String,
    key_login_hello_v1: String,
    key_login_challenge_v1: String,
    key_login_credential_proof_v1: String,
    key_login_session_key_v1: String,
    key_login_receipt_v1: String,
    session_activation_v1: String,
    session_activation_holder_v1: String,
    session_handle_digest_v1: String,
    session_request_v1: String,
    session_reconnect_challenge_v1: String,
    session_reconnect_proof_v1: String,
}

#[derive(serde::Deserialize)]
struct AuthKeyVectorExpected {
    fingerprint_hex: String,
    handle_wire: String,
    handle_digest_hex: String,
    hello_transcript_hex: String,
    challenge_transcript_hex: String,
    challenge_sig_hex: String,
    credential_proof_transcript_hex: String,
    credential_sig_hex: String,
    session_key_transcript_hex: String,
    session_key_sig_hex: String,
    receipt_transcript_hex: String,
    receipt_sig_hex: String,
    activation_transcript_hex: String,
    activation_holder_key_hex: String,
    activation_mac_hex: String,
    reconnect_challenge_transcript_hex: String,
    reconnect_challenge_sig_hex: String,
    reconnect_proof_transcript_hex: String,
    request_envelope_bytes_hex: String,
    request_proof_transcript_hex: String,
    request_proof_sig_hex: String,
    request_frame_bytes_hex: String,
}

#[derive(serde::Deserialize)]
struct AuthKeyVector {
    fixed: AuthKeyVectorFixed,
    domain_tags: AuthKeyVectorTags,
    expected: AuthKeyVectorExpected,
}

fn hex_bytes(value: &str) -> Vec<u8> {
    hex::decode(value).unwrap()
}

fn hex_array<const N: usize>(value: &str) -> [u8; N] {
    hex::decode(value).unwrap().try_into().unwrap()
}

#[test]
fn auth_key_session_vectors_pin_every_transcript_and_domain_tag() {
    let vector: AuthKeyVector = toml::from_str(include_str!(
        "../../../../test-vectors/auth_key_session_v1.toml"
    ))
    .unwrap();

    assert_eq!(
        hex::encode(AUTH_KEY_FINGERPRINT_V1),
        vector.domain_tags.auth_key_fingerprint_v1
    );
    assert_eq!(
        hex::encode(KEY_LOGIN_HELLO_V1),
        vector.domain_tags.key_login_hello_v1
    );
    assert_eq!(
        hex::encode(KEY_LOGIN_CHALLENGE_V1),
        vector.domain_tags.key_login_challenge_v1
    );
    assert_eq!(
        hex::encode(KEY_LOGIN_CREDENTIAL_PROOF_V1),
        vector.domain_tags.key_login_credential_proof_v1
    );
    assert_eq!(
        hex::encode(KEY_LOGIN_SESSION_KEY_V1),
        vector.domain_tags.key_login_session_key_v1
    );
    assert_eq!(
        hex::encode(KEY_LOGIN_RECEIPT_V1),
        vector.domain_tags.key_login_receipt_v1
    );
    assert_eq!(
        hex::encode(SESSION_ACTIVATION_V1),
        vector.domain_tags.session_activation_v1
    );
    assert_eq!(
        hex::encode(SESSION_ACTIVATION_HOLDER_V1),
        vector.domain_tags.session_activation_holder_v1
    );
    assert_eq!(
        hex::encode(SESSION_HANDLE_DIGEST_V1),
        vector.domain_tags.session_handle_digest_v1
    );
    assert_eq!(
        hex::encode(SESSION_REQUEST_V1),
        vector.domain_tags.session_request_v1
    );
    assert_eq!(
        hex::encode(SESSION_RECONNECT_CHALLENGE_V1),
        vector.domain_tags.session_reconnect_challenge_v1
    );
    assert_eq!(
        hex::encode(SESSION_RECONNECT_PROOF_V1),
        vector.domain_tags.session_reconnect_proof_v1
    );

    let server_seed: [u8; 32] = hex_array(&vector.fixed.server_identity_seed_hex);
    let user_seed: [u8; 32] = hex_array(&vector.fixed.user_credential_seed_hex);
    let session_seed: [u8; 32] = hex_array(&vector.fixed.session_key_seed_hex);
    let server_keypair = Ed25519Keypair::from_seed(&server_seed);
    let user_keypair = Ed25519Keypair::from_seed(&user_seed);
    let session_keypair = Ed25519Keypair::from_seed(&session_seed);
    assert_eq!(
        server_keypair.public_bytes(),
        hex_array::<32>(&vector.fixed.server_identity_public_hex)
    );
    assert_eq!(
        user_keypair.public_bytes(),
        hex_array::<32>(&vector.fixed.user_credential_public_hex)
    );
    assert_eq!(
        session_keypair.public_bytes(),
        hex_array::<32>(&vector.fixed.session_key_public_hex)
    );

    let handle = SessionHandle::from_bytes(hex_array::<32>(&vector.fixed.handle_hex));
    assert_eq!(handle.to_wire_string(), vector.expected.handle_wire);
    assert_eq!(
        handle.digest(),
        HandleDigest::from_bytes(hex_array::<32>(&vector.expected.handle_digest_hex))
    );

    let hello = KeyLoginHello {
        username: "alice".to_owned(),
        kid: "kid-1".to_owned(),
        algorithm: CredentialAlgorithm::Ed25519,
        client_nonce: hex_array(&vector.fixed.client_nonce_hex),
        audience: "shamir-db".to_owned(),
        session_signing_key: UserPublicKey::from_bytes(session_keypair.public_bytes()),
    };
    let context = KeyLoginContext {
        server_identity_key: server_keypair.public_bytes(),
        server_identity_version: 7,
        connection_nonce: hex_array(&vector.fixed.connection_nonce_hex),
        canonical_authority: "shamir.example:443".to_owned(),
        origin: Some("https://shamir.example".to_owned()),
        binding: profile(),
    };
    let hello_transcript = build_key_login_hello_transcript(&hello, &context);
    assert_eq!(
        hex::encode(&hello_transcript),
        vector.expected.hello_transcript_hex
    );

    let server_nonce: [u8; 32] = hex_array(&vector.fixed.server_nonce_hex);
    let challenge_id: [u8; 16] = hex_array(&vector.fixed.challenge_id_hex);
    let challenge_transcript = build_key_login_challenge_transcript(
        &hello_transcript,
        &server_nonce,
        &challenge_id,
        vector.fixed.expires_at_ns,
    );
    assert_eq!(
        hex::encode(&challenge_transcript),
        vector.expected.challenge_transcript_hex
    );
    assert_eq!(
        hex::encode(server_keypair.sign(&challenge_transcript)),
        vector.expected.challenge_sig_hex
    );
    assert!(ed25519_verify_strict(
        &server_keypair.public_bytes(),
        &challenge_transcript,
        &hex_array(&vector.expected.challenge_sig_hex)
    ));

    let credential_transcript = build_key_login_credential_proof_transcript(&challenge_transcript);
    assert_eq!(
        hex::encode(&credential_transcript),
        vector.expected.credential_proof_transcript_hex
    );
    assert_eq!(
        hex::encode(user_keypair.sign(&credential_transcript)),
        vector.expected.credential_sig_hex
    );
    let user_public =
        UserPublicKey::from_bytes(hex_array(&vector.fixed.user_credential_public_hex));
    assert_eq!(
        user_public.fingerprint(),
        hex_array(&vector.expected.fingerprint_hex)
    );
    assert!(verify_user_signature(
        &user_public,
        &credential_transcript,
        &UserSignature::from_bytes(hex_array(&vector.expected.credential_sig_hex))
    ));

    let session_transcript = build_key_login_session_key_transcript(&challenge_transcript);
    assert_eq!(
        hex::encode(&session_transcript),
        vector.expected.session_key_transcript_hex
    );
    assert_eq!(
        hex::encode(session_keypair.sign(&session_transcript)),
        vector.expected.session_key_sig_hex
    );

    let challenge_hash = sha256(&challenge_transcript);
    let receipt_transcript = build_key_login_receipt_transcript(
        &challenge_hash,
        &handle,
        &SessionIdentity::from_bytes(hex_array(&vector.fixed.identity_hex)),
        vector.fixed.generation,
        &hex_array(&vector.fixed.generation_nonce_hex),
    );
    assert_eq!(
        hex::encode(&receipt_transcript),
        vector.expected.receipt_transcript_hex
    );
    assert_eq!(
        hex::encode(server_keypair.sign(&receipt_transcript)),
        vector.expected.receipt_sig_hex
    );

    let activation_transcript = build_activation_transcript(
        &hex_array(&vector.fixed.activation_challenge_hex),
        &SessionIdentity::from_bytes(hex_array(&vector.fixed.activation_session_identity_hex)),
        "shamir-db",
        Some("https://shamir.example"),
        &profile(),
    );
    assert_eq!(
        hex::encode(&activation_transcript),
        vector.expected.activation_transcript_hex
    );
    let holder_key = derive_activation_holder_key(
        &hex_array(&vector.fixed.activation_client_key_hex),
        &hex_array(&hex::encode(sha256(&hex_bytes(
            &vector.fixed.activation_auth_message_hex,
        )))),
    )
    .unwrap();
    assert_eq!(
        hex::encode(&holder_key[..]),
        vector.expected.activation_holder_key_hex
    );
    assert_eq!(
        hex::encode(build_activation_mac(&holder_key, &activation_transcript)),
        vector.expected.activation_mac_hex
    );

    let reconnect_profile = SessionBindingProfile::new(
        "listener-tcp".to_owned(),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        hex_array(&vector.fixed.reconnect_exporter_hex),
    );
    let reconnect_transcript = {
        let mut t = Transcript::new(SESSION_RECONNECT_CHALLENGE_V1);
        t.bytes(handle.digest().as_bytes())
            .u64(vector.fixed.reconnect_generation)
            .bytes(&hex_array::<32>(&vector.fixed.generation_nonce_hex))
            .bytes(&hex_array::<32>(&vector.fixed.reconnect_client_nonce_hex))
            .bytes(&hex_array::<32>(&vector.fixed.reconnect_server_nonce_hex))
            .bytes(&hex_array::<32>(
                &vector.fixed.reconnect_new_connection_nonce_hex,
            ))
            .bytes(b"shamir-db")
            .optional_bytes(Some(b"https://new.example".as_slice()));
        write_binding_profile(&mut t, &reconnect_profile);
        t.bytes(&server_keypair.public_bytes())
            .u64(7)
            .u64(vector.fixed.reconnect_expires_at_ns);
        t.finish()
    };
    assert_eq!(
        hex::encode(&reconnect_transcript),
        vector.expected.reconnect_challenge_transcript_hex
    );
    let reconnect_proof_transcript = {
        let mut t = Transcript::new(SESSION_RECONNECT_PROOF_V1);
        t.bytes(&sha256(&reconnect_transcript));
        t.finish()
    };
    assert_eq!(
        hex::encode(&reconnect_proof_transcript),
        vector.expected.reconnect_proof_transcript_hex
    );
    assert!(ed25519_verify_strict(
        &server_keypair.public_bytes(),
        &reconnect_transcript,
        &hex_array(&vector.expected.reconnect_challenge_sig_hex)
    ));

    let request_envelope = AuthenticatedRequestEnvelope {
        handle_digest: handle.digest(),
        generation: vector.fixed.reconnect_generation,
        connection_nonce: hex_array(&vector.fixed.connection_nonce_hex),
        generation_nonce: hex_array(&vector.fixed.generation_nonce_hex),
        sequence: vector.fixed.request_sequence,
        request_id: Some(vector.fixed.request_id),
        body: hex_bytes(&vector.fixed.request_body_hex),
    };
    let envelope_bytes = request_envelope.to_msgpack().unwrap();
    assert_eq!(
        hex::encode(&envelope_bytes),
        vector.expected.request_envelope_bytes_hex
    );
    let request_transcript = build_request_proof_transcript(
        SessionDirection::ClientToServer,
        &request_envelope,
        &envelope_bytes,
    );
    assert_eq!(
        hex::encode(&request_transcript),
        vector.expected.request_proof_transcript_hex
    );
    assert_eq!(
        hex::encode(session_keypair.sign(&request_transcript)),
        vector.expected.request_proof_sig_hex
    );
    let request_signer = HolderSigner::Ed25519(session_keypair.clone());
    let frame = ProofRequestFrame::sign(request_envelope, &request_signer).unwrap();
    assert_eq!(
        hex::encode(frame.to_msgpack().unwrap()),
        vector.expected.request_frame_bytes_hex
    );
    assert!(frame.verify(&request_signer.verifying()));
    assert!(matches!(
        frame.proof(),
        HolderProof::Ed25519(signature) if *signature == hex_array(&vector.expected.request_proof_sig_hex)
    ));

    let json = include_str!("../../../../test-vectors/auth_key_session_v1.json");
    for value in [
        &vector.expected.fingerprint_hex,
        &vector.expected.handle_wire,
        &vector.expected.handle_digest_hex,
        &vector.expected.hello_transcript_hex,
        &vector.expected.challenge_transcript_hex,
        &vector.expected.challenge_sig_hex,
        &vector.expected.credential_proof_transcript_hex,
        &vector.expected.credential_sig_hex,
        &vector.expected.session_key_transcript_hex,
        &vector.expected.session_key_sig_hex,
        &vector.expected.receipt_transcript_hex,
        &vector.expected.receipt_sig_hex,
        &vector.expected.activation_transcript_hex,
        &vector.expected.activation_holder_key_hex,
        &vector.expected.activation_mac_hex,
        &vector.expected.reconnect_challenge_transcript_hex,
        &vector.expected.reconnect_challenge_sig_hex,
        &vector.expected.reconnect_proof_transcript_hex,
        &vector.expected.request_envelope_bytes_hex,
        &vector.expected.request_proof_transcript_hex,
        &vector.expected.request_proof_sig_hex,
        &vector.expected.request_frame_bytes_hex,
        &vector.domain_tags.auth_key_fingerprint_v1,
        &vector.domain_tags.key_login_hello_v1,
        &vector.domain_tags.key_login_challenge_v1,
        &vector.domain_tags.key_login_credential_proof_v1,
        &vector.domain_tags.key_login_session_key_v1,
        &vector.domain_tags.key_login_receipt_v1,
        &vector.domain_tags.session_activation_v1,
        &vector.domain_tags.session_activation_holder_v1,
        &vector.domain_tags.session_handle_digest_v1,
        &vector.domain_tags.session_request_v1,
        &vector.domain_tags.session_reconnect_challenge_v1,
        &vector.domain_tags.session_reconnect_proof_v1,
    ] {
        assert!(!value.is_empty());
        assert!(json.contains(value));
    }
}

#[cfg(feature = "server")]
#[test]
fn auth_key_reconnect_challenge_vector_verifies_with_server_helper() {
    let vector: AuthKeyVector = toml::from_str(include_str!(
        "../../../../test-vectors/auth_key_session_v1.toml"
    ))
    .unwrap();
    let challenge = ReconnectChallenge {
        handle_digest: SessionHandle::from_bytes(hex_array(&vector.fixed.handle_hex)).digest(),
        generation: vector.fixed.reconnect_generation,
        generation_nonce: hex_array(&vector.fixed.generation_nonce_hex),
        client_nonce: hex_array(&vector.fixed.reconnect_client_nonce_hex),
        server_nonce: hex_array(&vector.fixed.reconnect_server_nonce_hex),
        new_connection_nonce: hex_array(&vector.fixed.reconnect_new_connection_nonce_hex),
        audience: "shamir-db".to_owned(),
        origin: Some("https://new.example".to_owned()),
        binding: SessionBindingProfile::new(
            "listener-tcp".to_owned(),
            TransportKind::Tcp,
            BindingMode::TlsExporter,
            hex_array(&vector.fixed.reconnect_exporter_hex),
        ),
        server_identity_key: hex_array(&vector.fixed.server_identity_public_hex),
        server_identity_version: 7,
        expires_at_ns: vector.fixed.reconnect_expires_at_ns,
        challenge_sig: hex_array(&vector.expected.reconnect_challenge_sig_hex),
    };
    assert_eq!(
        hex::encode(build_reconnect_challenge_transcript(&challenge)),
        vector.expected.reconnect_challenge_transcript_hex
    );
    assert!(verify_reconnect_challenge(&challenge));
    let proof_transcript = build_reconnect_proof_transcript(&hex_bytes(
        &vector.expected.reconnect_challenge_transcript_hex,
    ));
    assert_eq!(
        hex::encode(&proof_transcript),
        vector.expected.reconnect_proof_transcript_hex
    );
}
