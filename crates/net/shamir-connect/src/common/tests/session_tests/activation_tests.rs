use crate::common::activation::{
    activation_transcript_hash, build_activation_mac, build_activation_transcript,
    derive_activation_holder_key, ActivationChallenge, ActivationClient,
    ACTIVATION_CHALLENGE_BYTES, ACTIVATION_TTL_NS,
};
use crate::common::crypto::{hkdf_sha256, sha256};
use crate::common::domain_tags::SESSION_ACTIVATION_HOLDER_V1;
use crate::common::handle::SessionIdentity;
use crate::common::time::ns;
use crate::common::transcript::SessionBindingProfile;
use crate::common::types::{BindingMode, TransportKind};

fn base_profile() -> SessionBindingProfile {
    SessionBindingProfile::new(
        "listener-tcp".to_owned(),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0x5a; 32],
    )
}

#[test]
fn activation_constants_are_pinned() {
    assert_eq!(ACTIVATION_CHALLENGE_BYTES, 32);
    assert_eq!(ACTIVATION_TTL_NS, 15 * ns::SECOND);
}

#[test]
fn activation_transcript_hash_is_sha256() {
    assert_eq!(
        activation_transcript_hash(b"auth-message"),
        sha256(b"auth-message")
    );
}

#[test]
fn holder_key_derivation_is_deterministic_and_matches_hkdf() {
    let client_key = [0x11; 32];
    let transcript_hash = [0x22; 32];

    let derived = derive_activation_holder_key(&client_key, &transcript_hash).unwrap();
    let again = derive_activation_holder_key(&client_key, &transcript_hash).unwrap();
    assert_eq!(&derived[..], &again[..]);

    let mut direct = [0u8; 32];
    hkdf_sha256(
        &client_key,
        &transcript_hash,
        SESSION_ACTIVATION_HOLDER_V1,
        &mut direct,
    )
    .unwrap();
    assert_eq!(&derived[..], &direct[..]);

    let other_client_key = [0x12; 32];
    let other_transcript_hash = [0x23; 32];
    let changed_client = derive_activation_holder_key(&other_client_key, &transcript_hash).unwrap();
    let changed_hash = derive_activation_holder_key(&client_key, &other_transcript_hash).unwrap();
    assert_ne!(&derived[..], &changed_client[..]);
    assert_ne!(&derived[..], &changed_hash[..]);
}

#[test]
fn activation_transcript_changes_with_each_field() {
    let challenge = [0x01; 32];
    let identity = SessionIdentity::from_bytes([0x02; 32]);
    let audience = "shamir-db";
    let origin = Some("https://origin.example");
    let profile = base_profile();

    let baseline = build_activation_transcript(&challenge, &identity, audience, origin, &profile);
    assert!(baseline.starts_with(b"SHAMIR-SESSION-ACTIVATION-v1"));

    let mut changed_challenge = challenge;
    changed_challenge[0] ^= 0xff;
    let changed_identity = SessionIdentity::from_bytes([0x03; 32]);
    let changed_origin = Some("https://other.example");
    let mut changed_profile_listener = profile.clone();
    changed_profile_listener.listener_profile = "listener-ws".to_owned();
    let mut changed_profile_transport = profile.clone();
    changed_profile_transport.transport_kind = TransportKind::WebSocket;
    let mut changed_profile_mode = profile.clone();
    changed_profile_mode.binding_mode = BindingMode::None;
    let mut changed_profile_exporter = profile.clone();
    changed_profile_exporter.tls_exporter_or_zeros = [0x9b; 32];

    let variants = [
        build_activation_transcript(&changed_challenge, &identity, audience, origin, &profile),
        build_activation_transcript(&challenge, &changed_identity, audience, origin, &profile),
        build_activation_transcript(&challenge, &identity, "other-audience", origin, &profile),
        build_activation_transcript(&challenge, &identity, audience, None, &profile),
        build_activation_transcript(&challenge, &identity, audience, changed_origin, &profile),
        build_activation_transcript(
            &challenge,
            &identity,
            audience,
            origin,
            &changed_profile_listener,
        ),
        build_activation_transcript(
            &challenge,
            &identity,
            audience,
            origin,
            &changed_profile_transport,
        ),
        build_activation_transcript(
            &challenge,
            &identity,
            audience,
            origin,
            &changed_profile_mode,
        ),
        build_activation_transcript(
            &challenge,
            &identity,
            audience,
            origin,
            &changed_profile_exporter,
        ),
    ];

    for variant in variants {
        assert_ne!(variant, baseline);
    }
}

#[test]
fn activation_client_confirm_matches_holder_mac() {
    let client_key = [0x33; 32];
    let auth_message = b"auth-message-bytes";
    let transcript_hash = activation_transcript_hash(auth_message);
    let challenge = [0x44; 32];
    let identity = SessionIdentity::from_bytes([0x55; 32]);
    let audience = "shamir-db";
    let origin = Some("https://origin.example");
    let profile = base_profile();

    let client = ActivationClient::new(&client_key, &transcript_hash).unwrap();
    let holder_key = derive_activation_holder_key(&client_key, &transcript_hash).unwrap();
    let transcript = build_activation_transcript(&challenge, &identity, audience, origin, &profile);
    let expected = build_activation_mac(&holder_key, &transcript);
    assert_eq!(
        client.confirm(&challenge, &identity, audience, origin, &profile),
        expected
    );
}

#[test]
fn activation_client_from_auth_message_matches_new() {
    let client_key = [0x66; 32];
    let auth_message = b"another-auth-message";
    let challenge = [0x77; 32];
    let identity = SessionIdentity::from_bytes([0x88; 32]);
    let audience = "shamir-db";
    let origin = None;
    let profile = base_profile();

    let from_auth = ActivationClient::from_auth_message(&client_key, auth_message).unwrap();
    let explicit =
        ActivationClient::new(&client_key, &activation_transcript_hash(auth_message)).unwrap();

    assert_eq!(
        from_auth.confirm(&challenge, &identity, audience, origin, &profile),
        explicit.confirm(&challenge, &identity, audience, origin, &profile)
    );
}

#[test]
fn debug_outputs_redact_activation_material() {
    let client = ActivationClient::new(&[0xef; 32], &[0x12; 32]).unwrap();
    let client_debug = format!("{:?}", client);
    assert!(client_debug.contains("REDACTED"));
    assert!(!client_debug.contains("efef"));
    assert!(!client_debug.contains("239, 239"));

    let challenge = ActivationChallenge {
        challenge: [0xcd; 32],
        expires_at_ns: 123,
    };
    let challenge_debug = format!("{:?}", challenge);
    assert!(challenge_debug.contains("REDACTED"));
    assert!(!challenge_debug.contains("cdcd"));
    assert!(!challenge_debug.contains("205, 205"));
}
