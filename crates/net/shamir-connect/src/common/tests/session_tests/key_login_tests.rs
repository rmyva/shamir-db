use crate::common::credential::{CredentialAlgorithm, HolderProof, UserPublicKey, UserSignature};
use crate::common::crypto::{sha256, Ed25519Keypair};
use crate::common::domain_tags::{
    KEY_LOGIN_CHALLENGE_V1, KEY_LOGIN_CREDENTIAL_PROOF_V1, KEY_LOGIN_HELLO_V1,
    KEY_LOGIN_RECEIPT_V1, KEY_LOGIN_SESSION_KEY_V1,
};
use crate::common::handle::{SessionHandle, SessionIdentity};
use crate::common::key_login::{
    build_key_login_challenge_transcript, build_key_login_credential_proof_transcript,
    build_key_login_hello_transcript, build_key_login_receipt_transcript,
    build_key_login_session_key_transcript, canonical_authority, verify_key_login_receipt,
    KeyLoginChallenge, KeyLoginClientProofs, KeyLoginContext, KeyLoginHello,
    KEY_LOGIN_CHALLENGE_ID_BYTES, KEY_LOGIN_CHALLENGE_TTL_NS,
};
use crate::common::time::ns;
use crate::common::transcript::SessionBindingProfile;
use crate::common::types::{BindingMode, TransportKind};
use crate::common::wire::ChallengeRotationPayload;

fn fixed_keypair(seed_byte: u8) -> Ed25519Keypair {
    Ed25519Keypair::from_seed(&[seed_byte; 32])
}

fn base_profile() -> SessionBindingProfile {
    SessionBindingProfile::new(
        "listener-tcp".to_owned(),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0x5a; 32],
    )
}

fn base_hello() -> KeyLoginHello {
    KeyLoginHello {
        username: "alice".to_owned(),
        kid: "kid-1".to_owned(),
        algorithm: CredentialAlgorithm::Ed25519,
        client_nonce: [0x11; 32],
        audience: "shamir-db".to_owned(),
        session_signing_key: UserPublicKey::from_bytes(fixed_keypair(0x31).public_bytes()),
    }
}

fn base_context() -> KeyLoginContext {
    KeyLoginContext {
        server_identity_key: fixed_keypair(0x41).public_bytes(),
        server_identity_version: 7,
        connection_nonce: [0x51; 32],
        canonical_authority: "shamir.example:443".to_owned(),
        origin: Some("https://shamir.example".to_owned()),
        binding: base_profile(),
    }
}

fn push_bytes(out: &mut Vec<u8>, value: &[u8]) {
    let len = u32::try_from(value.len()).unwrap();
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(value);
}

#[test]
fn key_login_constants_are_pinned() {
    assert_eq!(KEY_LOGIN_CHALLENGE_TTL_NS, 15 * ns::SECOND);
    assert_eq!(KEY_LOGIN_CHALLENGE_ID_BYTES, 16);
}

#[test]
fn hello_transcript_exact_layout() {
    let hello = base_hello();
    let context = base_context();
    let transcript = build_key_login_hello_transcript(&hello, &context);

    let mut expected = KEY_LOGIN_HELLO_V1.to_vec();
    push_bytes(&mut expected, hello.username.as_bytes());
    push_bytes(&mut expected, hello.kid.as_bytes());
    assert_eq!(hello.algorithm, CredentialAlgorithm::Ed25519);
    expected.push(1);
    push_bytes(&mut expected, &hello.client_nonce);
    push_bytes(&mut expected, hello.audience.as_bytes());
    push_bytes(&mut expected, hello.session_signing_key.as_bytes());
    push_bytes(&mut expected, &context.server_identity_key);
    expected.extend_from_slice(&context.server_identity_version.to_be_bytes());
    push_bytes(&mut expected, &context.connection_nonce);
    push_bytes(&mut expected, context.canonical_authority.as_bytes());
    match &context.origin {
        Some(origin) => {
            expected.push(1);
            push_bytes(&mut expected, origin.as_bytes());
        }
        None => expected.push(0),
    }
    push_bytes(&mut expected, context.binding.listener_profile.as_bytes());
    expected.push(context.binding.transport_kind.as_u8());
    expected.push(context.binding.binding_mode.as_u8());
    push_bytes(&mut expected, &context.binding.tls_exporter_or_zeros);

    assert_eq!(transcript, expected);
}

#[test]
fn hello_transcript_changes_when_each_field_changes() {
    let hello = base_hello();
    let context = base_context();
    let baseline = build_key_login_hello_transcript(&hello, &context);
    let mut variants = Vec::new();

    let mut changed = hello.clone();
    changed.username = "bob".to_owned();
    variants.push(build_key_login_hello_transcript(&changed, &context));

    let mut changed = hello.clone();
    changed.kid = "kid-2".to_owned();
    variants.push(build_key_login_hello_transcript(&changed, &context));

    let mut changed = hello.clone();
    changed.client_nonce = [0x91; 32];
    variants.push(build_key_login_hello_transcript(&changed, &context));

    let mut changed = hello.clone();
    changed.audience = "other-audience".to_owned();
    variants.push(build_key_login_hello_transcript(&changed, &context));

    let mut changed = hello.clone();
    changed.session_signing_key = UserPublicKey::from_bytes(fixed_keypair(0x32).public_bytes());
    variants.push(build_key_login_hello_transcript(&changed, &context));

    let mut changed = context.clone();
    changed.server_identity_key = fixed_keypair(0x42).public_bytes();
    variants.push(build_key_login_hello_transcript(&hello, &changed));

    let mut changed = context.clone();
    changed.server_identity_version = 8;
    variants.push(build_key_login_hello_transcript(&hello, &changed));

    let mut changed = context.clone();
    changed.connection_nonce = [0x52; 32];
    variants.push(build_key_login_hello_transcript(&hello, &changed));

    let mut changed = context.clone();
    changed.canonical_authority = "other.example:443".to_owned();
    variants.push(build_key_login_hello_transcript(&hello, &changed));

    let mut changed = context.clone();
    changed.origin = Some("https://other.example".to_owned());
    variants.push(build_key_login_hello_transcript(&hello, &changed));

    let mut changed = context.clone();
    changed.origin = None;
    variants.push(build_key_login_hello_transcript(&hello, &changed));

    let mut changed = context.clone();
    changed.binding.listener_profile = "listener-ws".to_owned();
    variants.push(build_key_login_hello_transcript(&hello, &changed));

    let mut changed = context.clone();
    changed.binding.transport_kind = TransportKind::WebSocket;
    variants.push(build_key_login_hello_transcript(&hello, &changed));

    let mut changed = context.clone();
    changed.binding.binding_mode = BindingMode::None;
    variants.push(build_key_login_hello_transcript(&hello, &changed));

    let mut changed = context.clone();
    changed.binding.tls_exporter_or_zeros = [0x9b; 32];
    variants.push(build_key_login_hello_transcript(&hello, &changed));

    for variant in variants {
        assert_ne!(variant, baseline);
    }
}

#[test]
fn challenge_transcript_layout_and_mutations() {
    let hello_transcript = build_key_login_hello_transcript(&base_hello(), &base_context());
    let server_nonce = [0x21; 32];
    let challenge_id = [0x22; KEY_LOGIN_CHALLENGE_ID_BYTES];
    let expires_at_ns = 1_234_567u64;

    let challenge = build_key_login_challenge_transcript(
        &hello_transcript,
        &server_nonce,
        &challenge_id,
        expires_at_ns,
    );

    let hello_hash = sha256(&hello_transcript);
    let mut expected = KEY_LOGIN_CHALLENGE_V1.to_vec();
    push_bytes(&mut expected, &hello_hash);
    push_bytes(&mut expected, &server_nonce);
    push_bytes(&mut expected, &challenge_id);
    expected.extend_from_slice(&expires_at_ns.to_be_bytes());
    assert_eq!(challenge, expected);
    assert!(challenge
        .windows(hello_hash.len())
        .any(|window| window == &hello_hash[..]));

    let other_hello = build_key_login_challenge_transcript(
        b"other-hello",
        &server_nonce,
        &challenge_id,
        expires_at_ns,
    );
    let other_nonce = build_key_login_challenge_transcript(
        &hello_transcript,
        &[0x31; 32],
        &challenge_id,
        expires_at_ns,
    );
    let other_id = build_key_login_challenge_transcript(
        &hello_transcript,
        &server_nonce,
        &[0x32; KEY_LOGIN_CHALLENGE_ID_BYTES],
        expires_at_ns,
    );
    let other_expiry = build_key_login_challenge_transcript(
        &hello_transcript,
        &server_nonce,
        &challenge_id,
        expires_at_ns + 1,
    );

    for variant in [other_hello, other_nonce, other_id, other_expiry] {
        assert_ne!(variant, challenge);
    }
}

#[test]
fn credential_and_session_key_transcripts_differ() {
    let challenge_transcript = b"challenge-transcript-bytes";
    let challenge_hash = sha256(challenge_transcript);

    let credential = build_key_login_credential_proof_transcript(challenge_transcript);
    let session_key = build_key_login_session_key_transcript(challenge_transcript);

    let mut expected_credential = KEY_LOGIN_CREDENTIAL_PROOF_V1.to_vec();
    push_bytes(&mut expected_credential, &challenge_hash);
    assert_eq!(credential, expected_credential);

    let mut expected_session_key = KEY_LOGIN_SESSION_KEY_V1.to_vec();
    push_bytes(&mut expected_session_key, &challenge_hash);
    assert_eq!(session_key, expected_session_key);

    assert_ne!(credential, session_key);
    assert_ne!(credential, challenge_transcript.to_vec());
    assert_ne!(session_key, challenge_transcript.to_vec());

    let other_credential = build_key_login_credential_proof_transcript(b"other");
    let other_session_key = build_key_login_session_key_transcript(b"other");
    assert_ne!(other_credential, credential);
    assert_ne!(other_session_key, session_key);
}

#[test]
fn receipt_transcript_layout_and_mutations() {
    let challenge_hash = [0x61; 32];
    let handle = SessionHandle::from_bytes([0x62; 32]);
    let identity = SessionIdentity::from_bytes([0x63; 32]);
    let generation = 9u64;
    let generation_nonce = [0x64; 32];

    let receipt = build_key_login_receipt_transcript(
        &challenge_hash,
        &handle,
        &identity,
        generation,
        &generation_nonce,
    );

    let mut expected = KEY_LOGIN_RECEIPT_V1.to_vec();
    push_bytes(&mut expected, &challenge_hash);
    push_bytes(&mut expected, handle.as_bytes());
    push_bytes(&mut expected, identity.as_bytes());
    expected.extend_from_slice(&generation.to_be_bytes());
    push_bytes(&mut expected, &generation_nonce);
    assert_eq!(receipt, expected);

    let variants = [
        build_key_login_receipt_transcript(
            &[0x71; 32],
            &handle,
            &identity,
            generation,
            &generation_nonce,
        ),
        build_key_login_receipt_transcript(
            &challenge_hash,
            &SessionHandle::from_bytes([0x72; 32]),
            &identity,
            generation,
            &generation_nonce,
        ),
        build_key_login_receipt_transcript(
            &challenge_hash,
            &handle,
            &SessionIdentity::from_bytes([0x73; 32]),
            generation,
            &generation_nonce,
        ),
        build_key_login_receipt_transcript(
            &challenge_hash,
            &handle,
            &identity,
            generation + 1,
            &generation_nonce,
        ),
        build_key_login_receipt_transcript(
            &challenge_hash,
            &handle,
            &identity,
            generation,
            &[0x74; 32],
        ),
    ];

    for variant in variants {
        assert_ne!(variant, receipt);
    }
}

#[test]
fn verify_key_login_receipt_accepts_valid_and_rejects_invalid() {
    let server_keypair = fixed_keypair(0x71);
    let server_identity_key = server_keypair.public_bytes();
    let challenge_hash = [0x61; 32];
    let handle = SessionHandle::from_bytes([0x62; 32]);
    let identity = SessionIdentity::from_bytes([0x63; 32]);
    let generation_nonce = [0x64; 32];
    let transcript = build_key_login_receipt_transcript(
        &challenge_hash,
        &handle,
        &identity,
        9,
        &generation_nonce,
    );
    let signature = server_keypair.sign(&transcript);

    assert!(verify_key_login_receipt(
        &server_identity_key,
        &transcript,
        &signature
    ));

    let other_server_key = fixed_keypair(0x72).public_bytes();
    assert!(!verify_key_login_receipt(
        &other_server_key,
        &transcript,
        &signature
    ));

    let mut tampered_transcript = transcript.clone();
    tampered_transcript.push(0x00);
    assert!(!verify_key_login_receipt(
        &server_identity_key,
        &tampered_transcript,
        &signature
    ));

    let mut tampered_signature = signature;
    tampered_signature[0] ^= 0x01;
    assert!(!verify_key_login_receipt(
        &server_identity_key,
        &transcript,
        &tampered_signature
    ));
}

#[test]
fn debug_outputs_redact_key_login_secrets() {
    let context = KeyLoginContext {
        server_identity_key: [0x11; 32],
        server_identity_version: 7,
        connection_nonce: [0xab; 32],
        canonical_authority: "shamir.example:443".to_owned(),
        origin: Some("https://shamir.example".to_owned()),
        binding: SessionBindingProfile::new(
            "listener-tcp".to_owned(),
            TransportKind::Tcp,
            BindingMode::TlsExporter,
            [0xab; 32],
        ),
    };
    let context_debug = format!("{:?}", context);
    assert!(context_debug.contains("REDACTED"));
    assert!(!context_debug.contains("abab"));
    assert!(!context_debug.contains("171, 171"));

    let challenge = KeyLoginChallenge {
        server_nonce: [0xab; 32],
        challenge_id: [0xcd; KEY_LOGIN_CHALLENGE_ID_BYTES],
        expires_at_ns: 42,
        server_identity_key: [0x11; 32],
        server_identity_version: 1,
        challenge_rotation: Some(ChallengeRotationPayload {
            previous_pub: [0x33; 32],
            transition_until_ns: 9,
            rotation_proof: [0x44; 64],
        }),
        challenge_sig: [0xef; 64],
    };
    let challenge_debug = format!("{:?}", challenge);
    assert!(challenge_debug.contains("REDACTED"));
    assert!(!challenge_debug.contains("abab"));
    assert!(!challenge_debug.contains("cdcd"));
    assert!(!challenge_debug.contains("efef"));
    assert!(!challenge_debug.contains("171, 171"));
    assert!(!challenge_debug.contains("205, 205"));
    assert!(!challenge_debug.contains("239, 239"));

    let proofs = KeyLoginClientProofs {
        credential_proof: UserSignature::from_bytes([0xcd; 64]),
        session_key_proof: HolderProof::Mac([0xab; 32]),
        server_identity_key: [0x11; 32],
        challenge_transcript_hash: [0x22; 32],
    };
    let proofs_debug = format!("{:?}", proofs);
    assert!(proofs_debug.contains("REDACTED"));
    assert!(!proofs_debug.contains("cdcd"));
    assert!(!proofs_debug.contains("abab"));
    assert!(!proofs_debug.contains("205, 205"));
    assert!(!proofs_debug.contains("171, 171"));
}

#[test]
fn canonical_authority_lowercases_and_brackets_ipv6() {
    assert_eq!(
        canonical_authority("DB.Example.com", 7331),
        "db.example.com:7331"
    );
    assert_eq!(canonical_authority("127.0.0.1", 1), "127.0.0.1:1");
    assert_eq!(canonical_authority("::1", 443), "[::1]:443");
    assert_eq!(canonical_authority("[FE80::1]", 443), "[fe80::1]:443");
}
