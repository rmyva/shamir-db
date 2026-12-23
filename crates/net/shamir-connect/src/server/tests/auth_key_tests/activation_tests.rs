use zeroize::Zeroizing;

use crate::common::activation::{
    build_activation_transcript, ActivationChallenge, ActivationClient, ACTIVATION_TTL_NS,
};
use crate::common::auth_message::{AuthMessage, AuthMessageInputs};
use crate::common::credential::{HolderProof, HolderVerifier};
use crate::common::crypto::{sha256, StoredKey};
use crate::common::error::Error;
use crate::common::handle::SessionIdentity;
use crate::common::kdf_params::KdfParams;
use crate::common::scram::{
    build_client_proof, verify_client_proof, verify_client_proof_recover_key,
};
use crate::common::transcript::SessionBindingProfile;
use crate::common::types::{BindingMode, ProtocolVersion, TransportKind};
use crate::common::username::NormalizedUsername;
use crate::server::activation::{ActivationBinding, ActivationServer};

const AUTH_MESSAGE: &[u8] = b"fixed-auth-message-bytes";
const AUDIENCE: &str = "shamir-db";
const ORIGIN: Option<&str> = Some("https://shamir.example");
const NOW: u64 = 10_000;

fn fixed_client_key() -> [u8; 32] {
    [0x41; 32]
}

fn fixed_identity() -> SessionIdentity {
    SessionIdentity::from_bytes([0x51; 32])
}

fn profile() -> SessionBindingProfile {
    SessionBindingProfile::new(
        "listener-tcp".to_owned(),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0x5a; 32],
    )
}

fn activation_binding<'a>(
    identity: &'a SessionIdentity,
    audience: &'a str,
    origin: Option<&'a str>,
    profile: &'a SessionBindingProfile,
) -> ActivationBinding<'a> {
    ActivationBinding {
        session_identity: identity,
        audience,
        origin,
        profile,
    }
}

fn begin_case() -> (ActivationServer, ActivationChallenge) {
    let mut server = ActivationServer::new();
    let challenge = server
        .begin(
            &fixed_client_key(),
            AUTH_MESSAGE,
            &activation_binding(&fixed_identity(), AUDIENCE, ORIGIN, &profile()),
            NOW,
        )
        .unwrap();
    (server, challenge)
}

fn client_mac(
    challenge: &ActivationChallenge,
    identity: &SessionIdentity,
    audience: &str,
    origin: Option<&str>,
    profile: &SessionBindingProfile,
) -> [u8; 32] {
    ActivationClient::from_auth_message(&fixed_client_key(), AUTH_MESSAGE)
        .unwrap()
        .confirm(&challenge.challenge, identity, audience, origin, profile)
}

#[test]
fn begin_and_confirm_happy_path() {
    let (mut server, challenge) = begin_case();
    assert!(server.has_pending());
    assert_eq!(challenge.expires_at_ns, NOW + ACTIVATION_TTL_NS);
    assert!(challenge.challenge.iter().any(|&b| b != 0));

    let identity = fixed_identity();
    let mac = client_mac(&challenge, &identity, AUDIENCE, ORIGIN, &profile());
    let verifier = server.confirm(&challenge.challenge, &mac, NOW + 1).unwrap();
    assert!(!server.has_pending());
    assert!(matches!(&verifier, HolderVerifier::Mac(_)));

    let transcript = build_activation_transcript(
        &challenge.challenge,
        &identity,
        AUDIENCE,
        ORIGIN,
        &profile(),
    );
    assert!(verifier.verify(&transcript, &HolderProof::Mac(mac)));
    assert!(!verifier.verify(&transcript, &HolderProof::Mac([0u8; 32])));
    assert!(!verifier.verify(&transcript, &HolderProof::Ed25519([0u8; 64])));
    let other_transcript = build_activation_transcript(
        &challenge.challenge,
        &identity,
        "other-audience",
        ORIGIN,
        &profile(),
    );
    assert!(!verifier.verify(&other_transcript, &HolderProof::Mac(mac)));
}

#[test]
fn confirm_rejects_wrong_mac_and_consumes_pending() {
    let (mut server, challenge) = begin_case();
    let identity = fixed_identity();
    let good_mac = client_mac(&challenge, &identity, AUDIENCE, ORIGIN, &profile());
    let mut bad_mac = good_mac;
    bad_mac[0] ^= 0x01;
    assert!(matches!(
        server.confirm(&challenge.challenge, &bad_mac, NOW + 1),
        Err(Error::AuthFailed)
    ));
    assert!(!server.has_pending());
    assert!(matches!(
        server.confirm(&challenge.challenge, &good_mac, NOW + 1),
        Err(Error::AuthFailed)
    ));
}

#[test]
fn confirm_is_single_use() {
    let (mut server, challenge) = begin_case();
    let identity = fixed_identity();
    let mac = client_mac(&challenge, &identity, AUDIENCE, ORIGIN, &profile());
    assert!(server.confirm(&challenge.challenge, &mac, NOW + 1).is_ok());
    assert!(matches!(
        server.confirm(&challenge.challenge, &mac, NOW + 1),
        Err(Error::AuthFailed)
    ));
}

#[test]
fn confirm_rejects_expired_wrong_challenge_and_no_pending() {
    let (mut server, challenge) = begin_case();
    let identity = fixed_identity();
    let mac = client_mac(&challenge, &identity, AUDIENCE, ORIGIN, &profile());
    assert!(matches!(
        server.confirm(&challenge.challenge, &mac, NOW + ACTIVATION_TTL_NS + 1),
        Err(Error::AuthFailed)
    ));

    let (mut server, challenge) = begin_case();
    let identity = fixed_identity();
    let mac = client_mac(&challenge, &identity, AUDIENCE, ORIGIN, &profile());
    let mut wrong_challenge = challenge.challenge;
    wrong_challenge[0] ^= 0x01;
    assert!(matches!(
        server.confirm(&wrong_challenge, &mac, NOW + 1),
        Err(Error::AuthFailed)
    ));
    assert!(!server.has_pending());

    let mut server = ActivationServer::new();
    assert!(!server.has_pending());
    assert!(matches!(
        server.confirm(&[0u8; 32], &[0u8; 32], NOW),
        Err(Error::AuthFailed)
    ));
    assert!(!ActivationServer::default().has_pending());
}

#[test]
fn second_begin_invalidates_first_challenge() {
    let (mut server, first) = begin_case();
    let identity = fixed_identity();
    let first_mac = client_mac(&first, &identity, AUDIENCE, ORIGIN, &profile());
    let second = server
        .begin(
            &fixed_client_key(),
            AUTH_MESSAGE,
            &activation_binding(&identity, AUDIENCE, ORIGIN, &profile()),
            NOW + 1,
        )
        .unwrap();
    assert_ne!(first.challenge, second.challenge);
    assert!(matches!(
        server.confirm(&first.challenge, &first_mac, NOW + 2),
        Err(Error::AuthFailed)
    ));
    assert!(!server.has_pending());

    let (mut server, _first) = begin_case();
    let second = server
        .begin(
            &fixed_client_key(),
            AUTH_MESSAGE,
            &activation_binding(&identity, AUDIENCE, ORIGIN, &profile()),
            NOW + 1,
        )
        .unwrap();
    let second_mac = client_mac(&second, &identity, AUDIENCE, ORIGIN, &profile());
    assert!(server
        .confirm(&second.challenge, &second_mac, NOW + 2)
        .is_ok());
}

#[test]
fn mac_binds_identity_audience_origin_and_profile() {
    let identity = fixed_identity();
    for variant in 0u8..4 {
        let (mut server, challenge) = begin_case();
        let mut altered_profile = profile();
        altered_profile.tls_exporter_or_zeros = [0x9b; 32];
        let mac = match variant {
            0 => client_mac(
                &challenge,
                &SessionIdentity::from_bytes([0x99; 32]),
                AUDIENCE,
                ORIGIN,
                &profile(),
            ),
            1 => client_mac(&challenge, &identity, "other-audience", ORIGIN, &profile()),
            2 => client_mac(&challenge, &identity, AUDIENCE, None, &profile()),
            _ => client_mac(&challenge, &identity, AUDIENCE, ORIGIN, &altered_profile),
        };
        assert!(matches!(
            server.confirm(&challenge.challenge, &mac, NOW + 1),
            Err(Error::AuthFailed)
        ));
    }
}

#[test]
fn scram_proof_recovery_feeds_activation() {
    let username = NormalizedUsername::from_raw("alice").unwrap();
    let client_nonce = [0x11; 32];
    let server_nonce = [0x12; 32];
    let salt = [0x13; 16];
    let exporter = [0x14; 32];
    let auth_message = AuthMessage::build(AuthMessageInputs {
        username: &username,
        client_nonce: &client_nonce,
        server_nonce: &server_nonce,
        salt: &salt,
        kdf_params: KdfParams::DEFAULT,
        transport_kind: TransportKind::Tcp,
        binding_mode: BindingMode::TlsExporter,
        tls_exporter_or_zeros: &exporter,
        supported_version: ProtocolVersion::V1,
    })
    .unwrap();

    let client_key_bytes = [0x21; 32];
    let client_key = Zeroizing::new(client_key_bytes);
    let stored_key = StoredKey(sha256(&client_key_bytes));
    let proof = build_client_proof(&client_key, &stored_key, &auth_message);
    assert!(verify_client_proof(&proof, &stored_key, &auth_message));

    let recovered = verify_client_proof_recover_key(&proof, &stored_key, &auth_message)
        .expect("valid proof recovers client key");
    let mut recovered_bytes = [0u8; 32];
    recovered_bytes.copy_from_slice(&recovered[..]);
    assert_eq!(recovered_bytes, client_key_bytes);

    let mut mutated = proof;
    mutated[0] ^= 0x01;
    assert!(!verify_client_proof(&mutated, &stored_key, &auth_message));
    assert!(verify_client_proof_recover_key(&mutated, &stored_key, &auth_message).is_none());

    let identity = fixed_identity();
    let mut server = ActivationServer::new();
    let challenge = server
        .begin(
            &recovered_bytes,
            auth_message.as_bytes(),
            &activation_binding(&identity, AUDIENCE, ORIGIN, &profile()),
            NOW,
        )
        .unwrap();
    let client =
        ActivationClient::from_auth_message(&recovered_bytes, auth_message.as_bytes()).unwrap();
    let mac = client.confirm(
        &challenge.challenge,
        &identity,
        AUDIENCE,
        ORIGIN,
        &profile(),
    );
    let verifier = server.confirm(&challenge.challenge, &mac, NOW + 1).unwrap();
    assert!(matches!(&verifier, HolderVerifier::Mac(_)));
    let transcript = build_activation_transcript(
        &challenge.challenge,
        &identity,
        AUDIENCE,
        ORIGIN,
        &profile(),
    );
    assert!(verifier.verify(&transcript, &HolderProof::Mac(mac)));
}

#[test]
fn debug_output_redacts_pending_state() {
    let mut server = ActivationServer::new();
    let empty_debug = format!("{:?}", server);
    assert!(empty_debug.contains("REDACTED"));
    assert!(!empty_debug.contains("Some("));

    let _challenge = server
        .begin(
            &fixed_client_key(),
            AUTH_MESSAGE,
            &activation_binding(&fixed_identity(), AUDIENCE, ORIGIN, &profile()),
            NOW,
        )
        .unwrap();
    let pending_debug = format!("{:?}", server);
    assert!(pending_debug.contains("REDACTED"));
    assert!(!pending_debug.contains("Some("));
    assert!(!pending_debug.contains("expected_mac"));
}
