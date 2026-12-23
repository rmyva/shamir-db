use crate::client::key_login::KeyLoginClient;
use crate::client::rotation::ROTATION_MAX_TRANSITION_NS;
use crate::common::credential::{
    verify_user_signature, CredentialAlgorithm, HolderKind, HolderProof, UserPublicKey,
    UserSignature,
};
use crate::common::crypto::{sha256, Ed25519Keypair};
use crate::common::error::Error;
use crate::common::key_login::{
    build_key_login_challenge_transcript, build_key_login_credential_proof_transcript,
    build_key_login_hello_transcript, build_key_login_session_key_transcript, KeyLoginChallenge,
    KeyLoginContext, KeyLoginHello,
};
use crate::common::rotation::build_rotation_proof_input;
use crate::common::time::ns;
use crate::common::transcript::SessionBindingProfile;
use crate::common::types::{BindingMode, TransportKind};
use crate::common::wire::ChallengeRotationPayload;

const NOW: u64 = 1_000_000;
const EXPECTED_AUTHORITY: &str = "shamir.example:443";
const ORIGIN: Option<&str> = Some("https://shamir.example");
const CONNECTION_NONCE: [u8; 32] = [0x44; 32];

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

struct ChallengeSpec<'a> {
    identity: &'a Ed25519Keypair,
    hello: &'a KeyLoginHello,
    authority: &'a str,
    origin: Option<&'a str>,
    binding: &'a SessionBindingProfile,
    connection_nonce: &'a [u8; 32],
    server_nonce: [u8; 32],
    challenge_id: [u8; 16],
    expires_at_ns: u64,
    rotation: Option<ChallengeRotationPayload>,
}

fn signed_challenge(spec: ChallengeSpec<'_>) -> (KeyLoginChallenge, Vec<u8>, Vec<u8>, [u8; 32]) {
    let ChallengeSpec {
        identity,
        hello,
        authority,
        origin,
        binding,
        connection_nonce,
        server_nonce,
        challenge_id,
        expires_at_ns,
        rotation,
    } = spec;
    let context = KeyLoginContext {
        server_identity_key: identity.public_bytes(),
        server_identity_version: 3,
        connection_nonce: *connection_nonce,
        canonical_authority: authority.to_owned(),
        origin: origin.map(str::to_owned),
        binding: binding.clone(),
    };
    let hello_transcript = build_key_login_hello_transcript(hello, &context);
    let challenge_transcript = build_key_login_challenge_transcript(
        &hello_transcript,
        &server_nonce,
        &challenge_id,
        expires_at_ns,
    );
    let challenge_sig = identity.sign(&challenge_transcript);
    let challenge = KeyLoginChallenge {
        server_nonce,
        challenge_id,
        expires_at_ns,
        server_identity_key: context.server_identity_key,
        server_identity_version: context.server_identity_version,
        challenge_rotation: rotation,
        challenge_sig,
    };
    let hash = sha256(&challenge_transcript);
    (challenge, hello_transcript, challenge_transcript, hash)
}

fn base_client(hello: &KeyLoginHello, identity: &Ed25519Keypair) -> KeyLoginClient {
    KeyLoginClient::new(
        hello.clone(),
        EXPECTED_AUTHORITY.to_owned(),
        ORIGIN.map(str::to_owned),
        profile(),
        CONNECTION_NONCE,
        sha256(&identity.public_bytes()),
    )
}

fn base_challenge(
    identity: &Ed25519Keypair,
    hello: &KeyLoginHello,
) -> (KeyLoginChallenge, Vec<u8>, Vec<u8>, [u8; 32]) {
    signed_challenge(ChallengeSpec {
        identity,
        hello,
        authority: EXPECTED_AUTHORITY,
        origin: ORIGIN,
        binding: &profile(),
        connection_nonce: &CONNECTION_NONCE,
        server_nonce: [0x21; 32],
        challenge_id: [0x22; 16],
        expires_at_ns: NOW + 60_000,
        rotation: None,
    })
}

#[test]
fn verify_and_sign_happy_path() {
    let identity = fixed_keypair(0x31);
    let session_key = fixed_keypair(0x32);
    let credential_key = fixed_keypair(0x33);
    let hello = hello_for(UserPublicKey::from_bytes(session_key.public_bytes()));
    let client = base_client(&hello, &identity);
    assert_eq!(client.hello(), &hello);

    let (challenge, hello_transcript, challenge_transcript, hash) =
        base_challenge(&identity, &hello);
    let verified = client.verify_challenge(&challenge, NOW).unwrap();
    assert_eq!(verified.server_identity_key, identity.public_bytes());
    assert_eq!(verified.hello_transcript, hello_transcript);
    assert_eq!(verified.challenge_transcript, challenge_transcript);
    assert_eq!(verified.challenge_transcript_hash, hash);

    let proofs = client
        .sign_verified(&verified, &credential_key, &session_key)
        .unwrap();
    assert_eq!(proofs.server_identity_key, identity.public_bytes());
    assert_eq!(proofs.challenge_transcript_hash, hash);

    let credential_transcript =
        build_key_login_credential_proof_transcript(&verified.challenge_transcript);
    let session_transcript = build_key_login_session_key_transcript(&verified.challenge_transcript);
    assert!(verify_user_signature(
        &UserPublicKey::from_bytes(credential_key.public_bytes()),
        &credential_transcript,
        &proofs.credential_proof
    ));
    match &proofs.session_key_proof {
        HolderProof::Ed25519(signature) => assert!(verify_user_signature(
            &hello.session_signing_key,
            &session_transcript,
            &UserSignature::from_bytes(*signature)
        )),
        _ => panic!("expected Ed25519 session proof"),
    }
    assert_eq!(proofs.session_key_proof.kind(), HolderKind::Ed25519);

    let accepted = client
        .accept_challenge(&challenge, &credential_key, &session_key, NOW)
        .unwrap();
    assert_eq!(accepted, proofs);
}

#[test]
fn bad_pin_fails_before_proof_generation() {
    let identity = fixed_keypair(0x41);
    let session_key = fixed_keypair(0x42);
    let credential_key = fixed_keypair(0x43);
    let hello = hello_for(UserPublicKey::from_bytes(session_key.public_bytes()));
    let (challenge, _hello_transcript, _challenge_transcript, _hash) =
        base_challenge(&identity, &hello);

    let client = KeyLoginClient::new(
        hello,
        EXPECTED_AUTHORITY.to_owned(),
        ORIGIN.map(str::to_owned),
        profile(),
        CONNECTION_NONCE,
        sha256(&[0x99; 32]),
    );
    assert!(matches!(
        client.verify_challenge(&challenge, NOW),
        Err(Error::ServerIdentityChanged)
    ));
    assert!(matches!(
        client.accept_challenge(&challenge, &credential_key, &session_key, NOW),
        Err(Error::ServerIdentityChanged)
    ));
}

#[test]
fn rotation_chain_verifies_and_rejects_bad_chains() {
    let old_identity = fixed_keypair(0x51);
    let new_identity = fixed_keypair(0x52);
    let session_key = fixed_keypair(0x53);
    let credential_key = fixed_keypair(0x54);
    let hello = hello_for(UserPublicKey::from_bytes(session_key.public_bytes()));
    let old_pub = old_identity.public_bytes();
    let new_pub = new_identity.public_bytes();
    let transition_until = NOW + ns::HOUR;
    let proof_input = build_rotation_proof_input(&old_pub, &new_pub, transition_until);
    let rotation_proof = old_identity.sign(&proof_input);
    let chain = ChallengeRotationPayload {
        previous_pub: old_pub,
        transition_until_ns: transition_until,
        rotation_proof,
    };
    let (challenge, hello_transcript, _challenge_transcript, hash) =
        signed_challenge(ChallengeSpec {
            identity: &new_identity,
            hello: &hello,
            authority: EXPECTED_AUTHORITY,
            origin: ORIGIN,
            binding: &profile(),
            connection_nonce: &CONNECTION_NONCE,
            server_nonce: [0x21; 32],
            challenge_id: [0x22; 16],
            expires_at_ns: NOW + 60_000,
            rotation: Some(chain),
        });
    let client = KeyLoginClient::new(
        hello.clone(),
        EXPECTED_AUTHORITY.to_owned(),
        ORIGIN.map(str::to_owned),
        profile(),
        CONNECTION_NONCE,
        sha256(&old_pub),
    );
    let verified = client.verify_challenge(&challenge, NOW).unwrap();
    assert_eq!(verified.server_identity_key, new_pub);
    assert_eq!(verified.hello_transcript, hello_transcript);
    assert_eq!(verified.challenge_transcript_hash, hash);
    let proofs = client
        .accept_challenge(&challenge, &credential_key, &session_key, NOW)
        .unwrap();
    assert_eq!(proofs.server_identity_key, new_pub);

    let mut bad_chain = chain;
    bad_chain.rotation_proof[0] ^= 0x01;
    let (bad_rotation_challenge, _hello, _challenge, _hash) = signed_challenge(ChallengeSpec {
        identity: &new_identity,
        hello: &hello,
        authority: EXPECTED_AUTHORITY,
        origin: ORIGIN,
        binding: &profile(),
        connection_nonce: &CONNECTION_NONCE,
        server_nonce: [0x21; 32],
        challenge_id: [0x22; 16],
        expires_at_ns: NOW + 60_000,
        rotation: Some(bad_chain),
    });
    assert!(matches!(
        client.verify_challenge(&bad_rotation_challenge, NOW),
        Err(Error::ServerIdentityChanged)
    ));
    assert!(matches!(
        client.accept_challenge(&bad_rotation_challenge, &credential_key, &session_key, NOW),
        Err(Error::ServerIdentityChanged)
    ));

    let expired_transition = NOW;
    let expired_proof = old_identity.sign(&build_rotation_proof_input(
        &old_pub,
        &new_pub,
        expired_transition,
    ));
    let expired_chain = ChallengeRotationPayload {
        previous_pub: old_pub,
        transition_until_ns: expired_transition,
        rotation_proof: expired_proof,
    };
    let (expired_challenge, _hello, _challenge, _hash) = signed_challenge(ChallengeSpec {
        identity: &new_identity,
        hello: &hello,
        authority: EXPECTED_AUTHORITY,
        origin: ORIGIN,
        binding: &profile(),
        connection_nonce: &CONNECTION_NONCE,
        server_nonce: [0x21; 32],
        challenge_id: [0x22; 16],
        expires_at_ns: NOW + 60_000,
        rotation: Some(expired_chain),
    });
    assert!(matches!(
        client.verify_challenge(&expired_challenge, NOW),
        Err(Error::ServerIdentityChanged)
    ));

    let far_transition = NOW + ROTATION_MAX_TRANSITION_NS + 1;
    let far_proof = old_identity.sign(&build_rotation_proof_input(
        &old_pub,
        &new_pub,
        far_transition,
    ));
    let far_chain = ChallengeRotationPayload {
        previous_pub: old_pub,
        transition_until_ns: far_transition,
        rotation_proof: far_proof,
    };
    let (far_challenge, _hello, _challenge, _hash) = signed_challenge(ChallengeSpec {
        identity: &new_identity,
        hello: &hello,
        authority: EXPECTED_AUTHORITY,
        origin: ORIGIN,
        binding: &profile(),
        connection_nonce: &CONNECTION_NONCE,
        server_nonce: [0x21; 32],
        challenge_id: [0x22; 16],
        expires_at_ns: NOW + 60_000,
        rotation: Some(far_chain),
    });
    assert!(matches!(
        client.verify_challenge(&far_challenge, NOW),
        Err(Error::ServerIdentityChanged)
    ));

    let unrelated_client = KeyLoginClient::new(
        hello,
        EXPECTED_AUTHORITY.to_owned(),
        ORIGIN.map(str::to_owned),
        profile(),
        CONNECTION_NONCE,
        sha256(&[0x77; 32]),
    );
    assert!(matches!(
        unrelated_client.accept_challenge(&challenge, &credential_key, &session_key, NOW),
        Err(Error::ServerIdentityChanged)
    ));
}

#[test]
fn bad_signature_expiry_and_binding_mismatch_rejected() {
    let identity = fixed_keypair(0x61);
    let session_key = fixed_keypair(0x62);
    let credential_key = fixed_keypair(0x63);
    let hello = hello_for(UserPublicKey::from_bytes(session_key.public_bytes()));
    let client = base_client(&hello, &identity);
    let (challenge, _hello_transcript, _challenge_transcript, _hash) =
        base_challenge(&identity, &hello);

    let mut bad_sig_challenge = challenge.clone();
    bad_sig_challenge.challenge_sig[0] ^= 0x01;
    assert!(matches!(
        client.verify_challenge(&bad_sig_challenge, NOW),
        Err(Error::ServerIdentityChanged)
    ));
    assert!(matches!(
        client.accept_challenge(&bad_sig_challenge, &credential_key, &session_key, NOW),
        Err(Error::ServerIdentityChanged)
    ));

    let (expired_challenge, _hello, _challenge, _hash) = signed_challenge(ChallengeSpec {
        identity: &identity,
        hello: &hello,
        authority: EXPECTED_AUTHORITY,
        origin: ORIGIN,
        binding: &profile(),
        connection_nonce: &CONNECTION_NONCE,
        server_nonce: [0x21; 32],
        challenge_id: [0x22; 16],
        expires_at_ns: NOW - 1,
        rotation: None,
    });
    assert!(matches!(
        client.verify_challenge(&expired_challenge, NOW),
        Err(Error::AuthFailed)
    ));

    let pin_hash = sha256(&identity.public_bytes());
    let mut changed_listener = profile();
    changed_listener.listener_profile = "listener-ws".to_owned();
    let mut changed_transport = profile();
    changed_transport.transport_kind = TransportKind::WebSocket;
    let mut changed_mode = profile();
    changed_mode.binding_mode = BindingMode::None;
    let mut changed_exporter = profile();
    changed_exporter.tls_exporter_or_zeros = [0x9b; 32];

    let variants = [
        KeyLoginClient::new(
            hello.clone(),
            "other.example:443".to_owned(),
            ORIGIN.map(str::to_owned),
            profile(),
            CONNECTION_NONCE,
            pin_hash,
        ),
        KeyLoginClient::new(
            hello.clone(),
            EXPECTED_AUTHORITY.to_owned(),
            Some("https://other.example".to_owned()),
            profile(),
            CONNECTION_NONCE,
            pin_hash,
        ),
        KeyLoginClient::new(
            hello.clone(),
            EXPECTED_AUTHORITY.to_owned(),
            None,
            profile(),
            CONNECTION_NONCE,
            pin_hash,
        ),
        KeyLoginClient::new(
            hello.clone(),
            EXPECTED_AUTHORITY.to_owned(),
            ORIGIN.map(str::to_owned),
            changed_listener,
            CONNECTION_NONCE,
            pin_hash,
        ),
        KeyLoginClient::new(
            hello.clone(),
            EXPECTED_AUTHORITY.to_owned(),
            ORIGIN.map(str::to_owned),
            changed_transport,
            CONNECTION_NONCE,
            pin_hash,
        ),
        KeyLoginClient::new(
            hello.clone(),
            EXPECTED_AUTHORITY.to_owned(),
            ORIGIN.map(str::to_owned),
            changed_mode,
            CONNECTION_NONCE,
            pin_hash,
        ),
        KeyLoginClient::new(
            hello.clone(),
            EXPECTED_AUTHORITY.to_owned(),
            ORIGIN.map(str::to_owned),
            changed_exporter,
            CONNECTION_NONCE,
            pin_hash,
        ),
        KeyLoginClient::new(
            hello.clone(),
            EXPECTED_AUTHORITY.to_owned(),
            ORIGIN.map(str::to_owned),
            profile(),
            [0x45; 32],
            pin_hash,
        ),
    ];
    for variant in variants {
        assert!(matches!(
            variant.verify_challenge(&challenge, NOW),
            Err(Error::ServerIdentityChanged)
        ));
        assert!(matches!(
            variant.accept_challenge(&challenge, &credential_key, &session_key, NOW),
            Err(Error::ServerIdentityChanged)
        ));
    }

    let verified = client.verify_challenge(&challenge, NOW).unwrap();
    let wrong_session_key = fixed_keypair(0x64);
    assert!(matches!(
        client.sign_verified(&verified, &credential_key, &wrong_session_key),
        Err(Error::InvalidInput(_))
    ));
    assert!(matches!(
        client.accept_challenge(&challenge, &credential_key, &wrong_session_key, NOW),
        Err(Error::InvalidInput(_))
    ));
}

#[test]
fn debug_output_redacts_pin_and_connection_nonce() {
    let session_key = fixed_keypair(0x72);
    let hello = hello_for(UserPublicKey::from_bytes(session_key.public_bytes()));
    let mut binding = profile();
    binding.tls_exporter_or_zeros = [0xab; 32];
    let client = KeyLoginClient::new(
        hello,
        EXPECTED_AUTHORITY.to_owned(),
        ORIGIN.map(str::to_owned),
        binding,
        [0xab; 32],
        [0xab; 32],
    );
    let debug = format!("{:?}", client);
    assert!(debug.contains("REDACTED"));
    assert!(!debug.contains("abab"));
    assert!(!debug.contains("171, 171"));
}
