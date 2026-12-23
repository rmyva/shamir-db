use crate::common::credential::{CredentialAlgorithm, HolderProof, UserPublicKey, UserSignature};
use crate::common::crypto::{ed25519_verify_strict, sha256, Ed25519Keypair};
use crate::common::error::Error;
use crate::common::handle::{SessionHandle, SessionIdentity};
use crate::common::key_login::{
    build_key_login_challenge_transcript, build_key_login_credential_proof_transcript,
    build_key_login_hello_transcript, build_key_login_receipt_transcript,
    build_key_login_session_key_transcript, verify_key_login_receipt, KeyLoginChallenge,
    KeyLoginContext, KeyLoginHello, KEY_LOGIN_CHALLENGE_ID_BYTES, KEY_LOGIN_CHALLENGE_TTL_NS,
};
use crate::common::transcript::SessionBindingProfile;
use crate::common::types::{BindingMode, TransportKind};
use crate::server::key_login::{sign_key_login_receipt, KeyLoginServer};

const NOW: u64 = 1_000_000;

fn fixed_keypair(seed: u8) -> Ed25519Keypair {
    Ed25519Keypair::from_seed(&[seed; 32])
}

fn profile() -> SessionBindingProfile {
    SessionBindingProfile::new(
        "listener-tcp".to_owned(),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0x5a; 32],
    )
}

fn hello_for(session_signing_key: UserPublicKey) -> KeyLoginHello {
    KeyLoginHello {
        username: "alice".to_owned(),
        kid: "kid-1".to_owned(),
        algorithm: CredentialAlgorithm::Ed25519,
        client_nonce: [0x11; 32],
        audience: "shamir-db".to_owned(),
        session_signing_key,
    }
}

fn context_for(identity: &Ed25519Keypair) -> KeyLoginContext {
    KeyLoginContext {
        server_identity_key: identity.public_bytes(),
        server_identity_version: 7,
        connection_nonce: [0x22; 32],
        canonical_authority: "shamir.example:443".to_owned(),
        origin: Some("https://shamir.example".to_owned()),
        binding: profile(),
    }
}

fn begin_case() -> (
    KeyLoginServer,
    KeyLoginHello,
    KeyLoginContext,
    KeyLoginChallenge,
    Ed25519Keypair,
    Ed25519Keypair,
    Ed25519Keypair,
) {
    let identity = fixed_keypair(0x41);
    let session_key = fixed_keypair(0x52);
    let credential_key = fixed_keypair(0x53);
    let hello = hello_for(UserPublicKey::from_bytes(session_key.public_bytes()));
    let context = context_for(&identity);
    let mut server = KeyLoginServer::new();
    let challenge = server
        .begin(hello.clone(), &context, &identity, NOW)
        .unwrap();
    (
        server,
        hello,
        context,
        challenge,
        identity,
        session_key,
        credential_key,
    )
}

fn proofs_for(
    hello: &KeyLoginHello,
    context: &KeyLoginContext,
    challenge: &KeyLoginChallenge,
    credential_key: &Ed25519Keypair,
    session_key: &Ed25519Keypair,
) -> (UserSignature, HolderProof, Vec<u8>) {
    let hello_transcript = build_key_login_hello_transcript(hello, context);
    let challenge_transcript = build_key_login_challenge_transcript(
        &hello_transcript,
        &challenge.server_nonce,
        &challenge.challenge_id,
        challenge.expires_at_ns,
    );
    let credential_transcript = build_key_login_credential_proof_transcript(&challenge_transcript);
    let session_transcript = build_key_login_session_key_transcript(&challenge_transcript);
    let credential_proof = UserSignature::from_bytes(credential_key.sign(&credential_transcript));
    let session_proof = HolderProof::Ed25519(session_key.sign(&session_transcript));
    (credential_proof, session_proof, challenge_transcript)
}

#[test]
fn begin_issues_signed_challenge_and_rejects_misuse() {
    let identity = fixed_keypair(0x31);
    let session_key = fixed_keypair(0x32);
    let hello = hello_for(UserPublicKey::from_bytes(session_key.public_bytes()));
    let context = context_for(&identity);
    let mut server = KeyLoginServer::new();
    assert!(!server.has_pending());

    let challenge = server
        .begin(hello.clone(), &context, &identity, NOW)
        .unwrap();
    assert!(server.has_pending());
    assert_eq!(challenge.expires_at_ns, NOW + KEY_LOGIN_CHALLENGE_TTL_NS);
    assert_eq!(challenge.challenge_id.len(), KEY_LOGIN_CHALLENGE_ID_BYTES);
    assert!(challenge.server_nonce.iter().any(|&b| b != 0));
    assert!(challenge.challenge_id.iter().any(|&b| b != 0));
    assert_eq!(challenge.server_identity_key, identity.public_bytes());
    assert_eq!(challenge.server_identity_version, 7);
    assert_eq!(challenge.challenge_rotation, None);

    let hello_transcript = build_key_login_hello_transcript(&hello, &context);
    let challenge_transcript = build_key_login_challenge_transcript(
        &hello_transcript,
        &challenge.server_nonce,
        &challenge.challenge_id,
        challenge.expires_at_ns,
    );
    assert!(ed25519_verify_strict(
        &identity.public_bytes(),
        &challenge_transcript,
        &challenge.challenge_sig
    ));

    let mut bad_context = context.clone();
    bad_context.server_identity_key = fixed_keypair(0x99).public_bytes();
    assert!(matches!(
        server.begin(hello.clone(), &bad_context, &identity, NOW),
        Err(Error::InvalidInput(_))
    ));

    let mut bad_hello = hello;
    bad_hello.client_nonce = [0u8; 32];
    assert!(matches!(
        server.begin(bad_hello, &context, &identity, NOW),
        Err(Error::InvalidInput(_))
    ));

    assert!(!KeyLoginServer::default().has_pending());
}

#[test]
fn verify_returns_grant_and_receipt_verifies() {
    let (mut server, hello, context, challenge, identity, session_key, credential_key) =
        begin_case();
    let credential_public = UserPublicKey::from_bytes(credential_key.public_bytes());
    let (credential_proof, session_proof, challenge_transcript) =
        proofs_for(&hello, &context, &challenge, &credential_key, &session_key);

    let grant = server
        .verify(
            &challenge.challenge_id,
            &context.connection_nonce,
            &credential_public,
            &credential_proof,
            &session_proof,
            NOW + 1,
        )
        .unwrap();
    assert!(!server.has_pending());
    assert_eq!(grant.username, hello.username);
    assert_eq!(grant.kid, hello.kid);
    assert_eq!(grant.audience, hello.audience);
    assert_eq!(grant.session_signing_key, hello.session_signing_key);
    assert_eq!(grant.server_identity_key, identity.public_bytes());
    assert_eq!(grant.server_identity_version, 7);
    assert_eq!(
        grant.challenge_transcript_hash,
        sha256(&challenge_transcript)
    );

    let handle = SessionHandle::from_bytes([0x61; 32]);
    let internal = SessionIdentity::from_bytes([0x62; 32]);
    let generation_nonce = [0x63; 32];
    let signature =
        sign_key_login_receipt(&identity, &grant, &handle, &internal, 9, &generation_nonce);
    let transcript = build_key_login_receipt_transcript(
        &grant.challenge_transcript_hash,
        &handle,
        &internal,
        9,
        &generation_nonce,
    );
    assert!(verify_key_login_receipt(
        &identity.public_bytes(),
        &transcript,
        &signature
    ));

    let mut mutated_transcript = transcript.clone();
    mutated_transcript.push(0x00);
    assert!(!verify_key_login_receipt(
        &identity.public_bytes(),
        &mutated_transcript,
        &signature
    ));
    let mut mutated_signature = signature;
    mutated_signature[0] ^= 0x01;
    assert!(!verify_key_login_receipt(
        &identity.public_bytes(),
        &transcript,
        &mutated_signature
    ));
}

#[test]
fn verify_is_single_use_and_consumes_pending_even_on_failure() {
    let (mut server, hello, context, challenge, _identity, session_key, credential_key) =
        begin_case();
    let credential_public = UserPublicKey::from_bytes(credential_key.public_bytes());
    let (credential_proof, session_proof, _) =
        proofs_for(&hello, &context, &challenge, &credential_key, &session_key);
    assert!(server
        .verify(
            &challenge.challenge_id,
            &context.connection_nonce,
            &credential_public,
            &credential_proof,
            &session_proof,
            NOW,
        )
        .is_ok());
    assert!(matches!(
        server.verify(
            &challenge.challenge_id,
            &context.connection_nonce,
            &credential_public,
            &credential_proof,
            &session_proof,
            NOW,
        ),
        Err(Error::AuthFailed)
    ));

    let (mut server, hello, context, challenge, _identity, session_key, credential_key) =
        begin_case();
    let credential_public = UserPublicKey::from_bytes(credential_key.public_bytes());
    let wrong_public = UserPublicKey::from_bytes(fixed_keypair(0x99).public_bytes());
    let (credential_proof, session_proof, _) =
        proofs_for(&hello, &context, &challenge, &credential_key, &session_key);
    assert!(matches!(
        server.verify(
            &challenge.challenge_id,
            &context.connection_nonce,
            &wrong_public,
            &credential_proof,
            &session_proof,
            NOW,
        ),
        Err(Error::AuthFailed)
    ));
    assert!(matches!(
        server.verify(
            &challenge.challenge_id,
            &context.connection_nonce,
            &credential_public,
            &credential_proof,
            &session_proof,
            NOW,
        ),
        Err(Error::AuthFailed)
    ));
    assert!(!server.has_pending());
}

#[test]
fn second_begin_invalidates_first_challenge() {
    let (mut server, hello, context, first, identity, session_key, credential_key) = begin_case();
    let (credential_proof, session_proof, _) =
        proofs_for(&hello, &context, &first, &credential_key, &session_key);
    let second = server
        .begin(hello.clone(), &context, &identity, NOW + 1)
        .unwrap();
    assert_ne!(first.challenge_id, second.challenge_id);
    let credential_public = UserPublicKey::from_bytes(credential_key.public_bytes());
    assert!(matches!(
        server.verify(
            &first.challenge_id,
            &context.connection_nonce,
            &credential_public,
            &credential_proof,
            &session_proof,
            NOW + 2,
        ),
        Err(Error::AuthFailed)
    ));
    assert!(!server.has_pending());

    let (mut server, hello, context, _first, identity, session_key, credential_key) = begin_case();
    let second = server
        .begin(hello.clone(), &context, &identity, NOW + 1)
        .unwrap();
    let (credential_proof, session_proof, _) =
        proofs_for(&hello, &context, &second, &credential_key, &session_key);
    let credential_public = UserPublicKey::from_bytes(credential_key.public_bytes());
    assert!(server
        .verify(
            &second.challenge_id,
            &context.connection_nonce,
            &credential_public,
            &credential_proof,
            &session_proof,
            NOW + 2,
        )
        .is_ok());
}

#[test]
fn verify_rejects_invalid_proofs_and_bindings() {
    let (mut server, hello, context, challenge, _identity, session_key, credential_key) =
        begin_case();
    let credential_public = UserPublicKey::from_bytes(credential_key.public_bytes());
    let (credential_proof, session_proof, _) =
        proofs_for(&hello, &context, &challenge, &credential_key, &session_key);
    assert!(matches!(
        server.verify(
            &challenge.challenge_id,
            &context.connection_nonce,
            &credential_public,
            &credential_proof,
            &session_proof,
            NOW + KEY_LOGIN_CHALLENGE_TTL_NS + 1,
        ),
        Err(Error::AuthFailed)
    ));

    let (mut server, hello, context, challenge, _identity, session_key, credential_key) =
        begin_case();
    let credential_public = UserPublicKey::from_bytes(credential_key.public_bytes());
    let (credential_proof, session_proof, _) =
        proofs_for(&hello, &context, &challenge, &credential_key, &session_key);
    let mut wrong_id = challenge.challenge_id;
    wrong_id[0] ^= 0x01;
    assert!(matches!(
        server.verify(
            &wrong_id,
            &context.connection_nonce,
            &credential_public,
            &credential_proof,
            &session_proof,
            NOW + 1,
        ),
        Err(Error::AuthFailed)
    ));

    let (mut server, hello, context, challenge, _identity, session_key, credential_key) =
        begin_case();
    let credential_public = UserPublicKey::from_bytes(credential_key.public_bytes());
    let (credential_proof, session_proof, _) =
        proofs_for(&hello, &context, &challenge, &credential_key, &session_key);
    assert!(matches!(
        server.verify(
            &challenge.challenge_id,
            &[0x99; 32],
            &credential_public,
            &credential_proof,
            &session_proof,
            NOW + 1,
        ),
        Err(Error::AuthFailed)
    ));

    let (mut server, hello, context, challenge, _identity, session_key, credential_key) =
        begin_case();
    let wrong_public = UserPublicKey::from_bytes(fixed_keypair(0x98).public_bytes());
    let (credential_proof, session_proof, _) =
        proofs_for(&hello, &context, &challenge, &credential_key, &session_key);
    assert!(matches!(
        server.verify(
            &challenge.challenge_id,
            &context.connection_nonce,
            &wrong_public,
            &credential_proof,
            &session_proof,
            NOW + 1,
        ),
        Err(Error::AuthFailed)
    ));

    let (mut server, hello, context, challenge, _identity, session_key, credential_key) =
        begin_case();
    let credential_public = UserPublicKey::from_bytes(credential_key.public_bytes());
    let (credential_proof, session_proof, _) =
        proofs_for(&hello, &context, &challenge, &credential_key, &session_key);
    let mut tampered_proof = *credential_proof.as_bytes();
    tampered_proof[0] ^= 0x01;
    let tampered_credential = UserSignature::from_bytes(tampered_proof);
    assert!(matches!(
        server.verify(
            &challenge.challenge_id,
            &context.connection_nonce,
            &credential_public,
            &tampered_credential,
            &session_proof,
            NOW + 1,
        ),
        Err(Error::AuthFailed)
    ));

    let (mut server, hello, context, challenge, _identity, _session_key, credential_key) =
        begin_case();
    let credential_public = UserPublicKey::from_bytes(credential_key.public_bytes());
    let other_session_key = fixed_keypair(0x77);
    let (credential_proof, session_proof, _) = proofs_for(
        &hello,
        &context,
        &challenge,
        &credential_key,
        &other_session_key,
    );
    assert!(matches!(
        server.verify(
            &challenge.challenge_id,
            &context.connection_nonce,
            &credential_public,
            &credential_proof,
            &session_proof,
            NOW + 1,
        ),
        Err(Error::AuthFailed)
    ));

    let (mut server, hello, context, challenge, _identity, session_key, credential_key) =
        begin_case();
    let credential_public = UserPublicKey::from_bytes(credential_key.public_bytes());
    let (credential_proof, _session_proof, _) =
        proofs_for(&hello, &context, &challenge, &credential_key, &session_key);
    let mac_proof = HolderProof::Mac([0x44; 32]);
    assert!(matches!(
        server.verify(
            &challenge.challenge_id,
            &context.connection_nonce,
            &credential_public,
            &credential_proof,
            &mac_proof,
            NOW + 1,
        ),
        Err(Error::AuthFailed)
    ));
}

#[test]
fn debug_output_redacts_pending_state() {
    let (server, _hello, _context, _challenge, _identity, _session_key, _credential_key) =
        begin_case();
    let debug = format!("{:?}", server);
    assert!(debug.contains("REDACTED"));
    assert!(!debug.contains("challenge_id"));
    assert!(!debug.contains("connection_nonce"));
}
