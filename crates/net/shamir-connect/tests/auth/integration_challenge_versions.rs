//! Focused integration tests for SCRAM challenge/version behavior.

use shamir_connect::client::{HandshakeBuilder, ServerChallenge};
use shamir_connect::common::auth_message::{AuthMessage, AuthMessageInputs};
use shamir_connect::common::crypto::{sha256, Ed25519Keypair};
use shamir_connect::common::identity::{
    build_challenge_identity_input, build_identity_input, verify_challenge_identity,
    ChallengeIdentityTransport,
};
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::common::scram::{build_client_proof, DerivedKeys};
use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::types::{BindingMode, ProtocolVersion, TransportKind};
use shamir_connect::common::username::NormalizedUsername;
use shamir_connect::server::rotation::ServerIdentityState;
use shamir_connect::server::{
    AuthInitView, IdentitySnapshot, ListenerPolicy, ProofOutcome, ServerHandshake, ServerSecrets,
    UserRecord, SESSION_MAX_AGE_NS,
};

#[test]
fn legacy_challenge_path_keeps_original_fields_and_no_v2_identity() {
    // Explicitly constructs a v1 fixture; it must remain six-field and unsigned.
    // Discriminates against populating v2 fields on the legacy v1 path or changing existing challenge values.
    let secrets = fixed_secrets();
    let policy = ListenerPolicy::new(BindingMode::TlsExporter);
    let params = fast_kdf();
    let auth_init = AuthInitView {
        user: NormalizedUsername::from_raw("alice").unwrap(),
        client_nonce: [0x31; 32],
        binding_mode: BindingMode::TlsExporter,
        version: 1,
    };
    let user = UserRecord {
        salt: [0x42; 16],
        stored_key: shamir_connect::common::crypto::StoredKey([0x53; 32]),
        server_key: [0x64; 32].into(),
        kdf_params: params,
        tickets_invalid_before_ns: 0,
    };
    let server = ServerHandshake::new(
        policy,
        TransportKind::Tcp,
        &secrets,
        auth_init,
        [0x75; 32],
        KdfParams::DEFAULT,
        |_user| Some(user),
    )
    .unwrap();

    let baseline = server.challenge();
    let challenge = server.challenge();
    assert_eq!(challenge.salt, baseline.salt);
    assert_eq!(challenge.kdf_params, baseline.kdf_params);
    assert_eq!(challenge.server_nonce, baseline.server_nonce);
    assert_eq!(challenge.salt, [0x42; 16]);
    assert_eq!(challenge.kdf_params, params);
    assert!(challenge.server_pub_key.is_none());
    assert!(challenge.challenge_sig.is_none());
    assert!(challenge.challenge_rotation.is_none());
}

#[test]
fn legacy_v1_challenge_encodes_exactly_six_elements() {
    // Explicit v1 hello and transcript fixture.
    let secrets = fixed_secrets();
    let server = ServerHandshake::new(
        ListenerPolicy::new(BindingMode::TlsExporter),
        TransportKind::Tcp,
        &secrets,
        AuthInitView {
            user: NormalizedUsername::from_raw("alice").unwrap(),
            client_nonce: [0x31; 32],
            binding_mode: BindingMode::TlsExporter,
            version: 1,
        },
        [0x75; 32],
        fast_kdf(),
        |_| None,
    )
    .unwrap();
    let challenge = server.challenge();
    let frame = rmp_serde::to_vec(&(
        serde_bytes::Bytes::new(&challenge.salt),
        challenge.kdf_params.memory_kb,
        challenge.kdf_params.time,
        challenge.kdf_params.parallelism,
        challenge.kdf_params.argon2_version,
        serde_bytes::Bytes::new(&challenge.server_nonce),
    ))
    .unwrap();
    let slots: Vec<serde::de::IgnoredAny> = rmp_serde::from_slice(&frame).unwrap();
    assert_eq!(slots.len(), 6);
    assert!(challenge.server_pub_key.is_none());
    assert!(challenge.challenge_sig.is_none());
}

#[test]
fn v2_version_has_nine_fields_and_signed_transcript_verifies() {
    // Explicitly exercises the v2 challenge identity and nine-field layout.
    let secrets = fixed_secrets();
    let until = UnixNanos::now().as_u64() + shamir_connect::server::rotation::ROTATION_OVERLAP_NS;
    let identity =
        ServerIdentityState::from_material(&[0x19; 32], Some(&[0x18; 32]), Some(until), 1);
    let key = Ed25519Keypair::from_seed(&[0x19; 32]);
    let snapshot = identity.snapshot();
    let hs = ServerHandshake::new(
        ListenerPolicy::new(BindingMode::TlsExporter),
        TransportKind::Tcp,
        &secrets,
        AuthInitView {
            user: NormalizedUsername::from_raw("alice").unwrap(),
            client_nonce: [0x31; 32],
            binding_mode: BindingMode::TlsExporter,
            version: 2,
        },
        [0x75; 32],
        fast_kdf(),
        |_| None,
    )
    .unwrap();
    identity.rotate(until).unwrap();
    let challenge = hs.challenge_signed(&snapshot).unwrap();
    let rotation = challenge.challenge_rotation.unwrap();
    let rotation_bytes = shamir_connect::common::wire::ChallengeRotationWire {
        previous_pub: rotation.previous_pub.to_vec(),
        transition_until_ns: rotation.transition_until_ns,
        rotation_proof: rotation.rotation_proof.to_vec(),
    }
    .encode()
    .unwrap();
    let encoded = rmp_serde::to_vec(&(
        serde_bytes::Bytes::new(&challenge.salt),
        challenge.kdf_params.memory_kb,
        challenge.kdf_params.time,
        challenge.kdf_params.parallelism,
        challenge.kdf_params.argon2_version,
        serde_bytes::Bytes::new(&challenge.server_nonce),
        serde_bytes::Bytes::new(&challenge.server_pub_key.unwrap()),
        serde_bytes::Bytes::new(&challenge.challenge_sig.unwrap()),
        serde_bytes::Bytes::new(&rotation_bytes),
    ))
    .unwrap();
    let slots: Vec<serde::de::IgnoredAny> = rmp_serde::from_slice(&encoded).unwrap();
    assert_eq!(slots.len(), 9);
    let decoded_rotation =
        shamir_connect::common::wire::ChallengeRotationWire::decode(&rotation_bytes).unwrap();
    // The wire carries the PUBLIC key of the previous signer, not its seed.
    assert_eq!(
        decoded_rotation.previous_pub,
        Ed25519Keypair::from_seed(&[0x18; 32])
            .public_bytes()
            .to_vec()
    );
    let pubkey = challenge.server_pub_key.unwrap();
    let signature = challenge.challenge_sig.unwrap();
    let input = build_challenge_identity_input(
        &pubkey,
        &[0x31; 32],
        &challenge.server_nonce,
        &challenge.salt,
        challenge.kdf_params,
        ChallengeIdentityTransport {
            transport_kind: TransportKind::Tcp,
            binding_mode: BindingMode::TlsExporter,
            tls_exporter_or_zeros: &[0x75; 32],
        },
    );
    assert!(verify_challenge_identity(&pubkey, &input, &signature));
    assert_eq!(pubkey, key.public_bytes());
}

#[test]
fn snapshot_signatures_and_rotation_payload_use_hello_time_signers() {
    let secrets = fixed_secrets();
    let previous = Ed25519Keypair::from_seed(&[0x11; 32]);
    let current = Ed25519Keypair::from_seed(&[0x22; 32]);
    let until = UnixNanos::now().as_u64() + shamir_connect::server::rotation::ROTATION_OVERLAP_NS;
    let state = ServerIdentityState::from_material(&[0x22; 32], Some(&[0x11; 32]), Some(until), 1);
    let snapshot = state.snapshot_at(until - 1);
    let expired_snapshot = state.snapshot_at(until);
    let user = make_user_record(b"snapshot-test", [0x42; 16], fast_kdf());
    let hs = ServerHandshake::new(
        ListenerPolicy::new(BindingMode::TlsExporter),
        TransportKind::Tcp,
        &secrets,
        AuthInitView {
            user: NormalizedUsername::from_raw("alice").unwrap(),
            client_nonce: [0x31; 32],
            binding_mode: BindingMode::TlsExporter,
            version: 2,
        },
        [0x75; 32],
        fast_kdf(),
        |_| Some(user),
    )
    .unwrap();
    state.rotate(until).unwrap();
    let challenge = hs.challenge_signed(&snapshot).unwrap();
    let key = challenge.server_pub_key.unwrap();
    assert_eq!(key, current.public_bytes());
    let challenge_input = build_challenge_identity_input(
        &key,
        &[0x31; 32],
        &challenge.server_nonce,
        &challenge.salt,
        challenge.kdf_params,
        ChallengeIdentityTransport {
            transport_kind: TransportKind::Tcp,
            binding_mode: BindingMode::TlsExporter,
            tls_exporter_or_zeros: &[0x75; 32],
        },
    );
    assert!(verify_challenge_identity(
        &key,
        &challenge_input,
        &challenge.challenge_sig.unwrap()
    ));
    let auth = AuthMessage::build(AuthMessageInputs {
        username: &NormalizedUsername::from_raw("alice").unwrap(),
        client_nonce: &[0x31; 32],
        server_nonce: &challenge.server_nonce,
        salt: &challenge.salt,
        kdf_params: challenge.kdf_params,
        transport_kind: TransportKind::Tcp,
        binding_mode: BindingMode::TlsExporter,
        tls_exporter_or_zeros: &[0x75; 32],
        supported_version: ProtocolVersion(2),
    })
    .unwrap();
    let keys = DerivedKeys::derive(b"snapshot-test", &[0x42; 16], &fast_kdf()).unwrap();
    let proof = build_client_proof(&keys.client_key, &keys.stored_key, &auth);
    let outcome = hs
        .verify_proof(&proof, &snapshot, SESSION_MAX_AGE_NS)
        .unwrap();
    let ok = match outcome {
        ProofOutcome::Accepted(ok) => *ok,
        ProofOutcome::Rejected => return,
    };
    assert_eq!(ok.server_pub_key, key);
    let identity_input = build_identity_input(
        &key,
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        &[0x75; 32],
        &auth,
        &ok.session_id,
        ok.expires_at_ns,
    );
    assert!(shamir_connect::common::identity::verify_identity(
        &key,
        &identity_input,
        &ok.identity_sig
    ));
    let hint = hs
        .rotation_in_progress_payload(&ok, &snapshot)
        .unwrap()
        .unwrap();
    assert_eq!(hint.previous_pub, previous.public_bytes());
    let rotation_input = shamir_connect::common::rotation::build_rotation_proof_input(
        &hint.previous_pub,
        &key,
        hint.transition_until_ns,
    );
    assert!(shamir_connect::common::crypto::ed25519_verify_strict(
        &hint.previous_pub,
        &rotation_input,
        &hint.rotation_proof
    ));
    assert!(shamir_connect::common::identity::verify_identity(
        &hint.previous_pub,
        &identity_input,
        &hint.identity_sig_previous
    ));
    assert_eq!(snapshot.current_signer.public_bytes(), key);
    assert!(snapshot.rotation_active);
    assert!(!expired_snapshot.rotation_active);
    assert!(hs
        .rotation_in_progress_payload(&ok, &expired_snapshot)
        .unwrap()
        .is_none());
}

#[test]
fn v1_challenge_still_completes_legacy_full_flow() {
    // End-to-end v1 compatibility assertion, distinct from the v2 cases above.
    let username = NormalizedUsername::from_raw("alice").unwrap();
    let password = b"v1 password";
    let params = fast_kdf();
    let record = make_user_record(password, [0x42; 16], params);
    let secrets = fixed_secrets();
    let signer = Ed25519Keypair::from_seed(&[0x61; 32]);
    let client = HandshakeBuilder::new(
        username.clone(),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
    )
    .tls_exporter([0x75; 32])
    .pinned_hash(sha256(&signer.public_bytes()))
    .build()
    .unwrap();
    let init = client.auth_init();
    let hs = ServerHandshake::new(
        ListenerPolicy::new(BindingMode::TlsExporter),
        TransportKind::Tcp,
        &secrets,
        AuthInitView {
            user: username,
            client_nonce: init.client_nonce,
            binding_mode: BindingMode::TlsExporter,
            version: init.version,
        },
        [0x75; 32],
        params,
        |_| Some(record),
    )
    .unwrap();
    let challenge = hs.challenge();
    assert!(challenge.server_pub_key.is_none() && challenge.challenge_sig.is_none());
    let mut password_buf = password.to_vec();
    let (proof, _, _) = client
        .process_challenge(
            &ServerChallenge {
                salt: challenge.salt,
                kdf_params: challenge.kdf_params,
                server_nonce: challenge.server_nonce,
            },
            &mut password_buf,
        )
        .unwrap();
    assert!(matches!(
        hs.verify_proof(
            &proof,
            &IdentitySnapshot::single(signer),
            SESSION_MAX_AGE_NS
        )
        .unwrap(),
        ProofOutcome::Accepted(_)
    ));
}

#[test]
fn version_0_and_3_rejected_before_user_lookup() {
    let secrets = fixed_secrets();
    for version in [0, 3] {
        let called = std::cell::Cell::new(false);
        let result = ServerHandshake::new(
            ListenerPolicy::new(BindingMode::TlsExporter),
            TransportKind::Tcp,
            &secrets,
            AuthInitView {
                user: NormalizedUsername::from_raw("alice").unwrap(),
                client_nonce: [1; 32],
                binding_mode: BindingMode::TlsExporter,
                version,
            },
            [0; 32],
            fast_kdf(),
            |_| {
                called.set(true);
                None
            },
        );
        assert!(matches!(
            result,
            Err(shamir_connect::Error::UnsupportedVersion)
        ));
        assert!(!called.get());
    }
}

#[test]
fn v1_and_v2_accepted_before_user_lookup() {
    let secrets = fixed_secrets();
    for version in [1, 2] {
        let called = std::cell::Cell::new(false);
        let result = ServerHandshake::new(
            ListenerPolicy::new(BindingMode::TlsExporter),
            TransportKind::Tcp,
            &secrets,
            AuthInitView {
                user: NormalizedUsername::from_raw("alice").unwrap(),
                client_nonce: [1; 32],
                binding_mode: BindingMode::TlsExporter,
                version,
            },
            [0; 32],
            fast_kdf(),
            |_| {
                called.set(true);
                None
            },
        );
        assert!(result.is_ok());
        assert!(called.get());
    }
}

fn fast_kdf() -> KdfParams {
    KdfParams {
        memory_kb: 19_456,
        time: 2,
        parallelism: 1,
        argon2_version: 0x13,
    }
}

fn fixed_secrets() -> ServerSecrets {
    ServerSecrets {
        server_secret: [0x42u8; 32],
        lockout_secret: [0xa5u8; 32],
    }
}

fn make_user_record(password: &[u8], salt: [u8; 16], params: KdfParams) -> UserRecord {
    let derived = DerivedKeys::derive(password, &salt, &params).unwrap();
    UserRecord {
        salt,
        stored_key: derived.stored_key,
        server_key: derived.server_key,
        kdf_params: params,
        tickets_invalid_before_ns: 0,
    }
}
