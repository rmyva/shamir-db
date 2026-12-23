use zeroize::Zeroizing;

use crate::common::credential::{
    build_auth_key_enrollment_transcript, verify_user_signature, CredentialAlgorithm, HolderKind,
    HolderProof, HolderSigner, HolderVerifier, UserPublicKey, UserSignature,
};
use crate::common::crypto::{sha256, Ed25519Keypair};
use crate::common::domain_tags::{
    AUTH_KEY_ENROLL_V1, AUTH_KEY_FINGERPRINT_V1, KEY_LOGIN_CREDENTIAL_PROOF_V1,
};
use crate::common::key_login::build_key_login_credential_proof_transcript;
use crate::common::username::NormalizedUsername;

fn fixed_keypair(seed_byte: u8) -> Ed25519Keypair {
    Ed25519Keypair::from_seed(&[seed_byte; 32])
}

#[test]
fn ed25519_verify_user_signature_happy_path_and_rejections() {
    let keypair = fixed_keypair(0x11);
    let public_key = UserPublicKey::from_bytes(keypair.public_bytes());
    let message = b"key-login-credential-transcript";
    let signature = UserSignature::from_bytes(keypair.sign(message));

    assert!(verify_user_signature(&public_key, message, &signature));

    let wrong_key = UserPublicKey::from_bytes(fixed_keypair(0x22).public_bytes());
    assert!(!verify_user_signature(&wrong_key, message, &signature));

    assert!(!verify_user_signature(&public_key, b"tampered", &signature));

    let mut tampered_sig = *signature.as_bytes();
    tampered_sig[0] ^= 0x01;
    assert!(!verify_user_signature(
        &public_key,
        message,
        &UserSignature::from_bytes(tampered_sig)
    ));

    let invalid_key = UserPublicKey::from_bytes([0xff; 32]);
    assert!(!verify_user_signature(&invalid_key, message, &signature));
}

#[test]
fn user_public_key_fingerprint_deterministic_and_domain_separated() {
    let key_a = UserPublicKey::from_bytes([0x11; 32]);
    let key_b = UserPublicKey::from_bytes([0x22; 32]);

    assert_eq!(key_a.fingerprint(), key_a.fingerprint());
    assert_ne!(key_a.fingerprint(), key_b.fingerprint());

    let mut input = Vec::new();
    input.extend_from_slice(AUTH_KEY_FINGERPRINT_V1);
    input.extend_from_slice(&[0x11; 32]);
    assert_eq!(key_a.fingerprint(), sha256(&input));
}

#[test]
fn credential_algorithm_round_trip() {
    assert_eq!(CredentialAlgorithm::Ed25519.as_u8(), 1);
    assert_eq!(
        CredentialAlgorithm::from_u8(1).unwrap(),
        CredentialAlgorithm::Ed25519
    );
    for byte in [0u8, 2, 0x7f, 0xff] {
        assert!(CredentialAlgorithm::from_u8(byte).is_err());
    }
}

#[test]
fn holder_ed25519_signer_prove_verify() {
    let signer = HolderSigner::Ed25519(fixed_keypair(0x33));
    assert_eq!(signer.kind(), HolderKind::Ed25519);

    let verifier = signer.verifying();
    assert_eq!(verifier.kind(), HolderKind::Ed25519);

    let transcript = b"holder-proof-transcript";
    let proof = signer.prove(transcript);
    assert_eq!(proof.kind(), HolderKind::Ed25519);
    assert!(verifier.verify(transcript, &proof));
    assert!(!verifier.verify(b"other-transcript", &proof));
}

#[test]
fn holder_mac_signer_prove_verify() {
    let signer = HolderSigner::Mac(Zeroizing::new([0x44; 32]));
    assert_eq!(signer.kind(), HolderKind::Mac);

    let verifier = signer.verifying();
    assert_eq!(verifier.kind(), HolderKind::Mac);

    let transcript = b"holder-mac-transcript";
    let proof = signer.prove(transcript);
    assert_eq!(proof.kind(), HolderKind::Mac);
    assert!(verifier.verify(transcript, &proof));
    assert!(!verifier.verify(b"other-transcript", &proof));
}

#[test]
fn holder_verifier_rejects_wrong_kind_and_substitution() {
    let ed_signer = HolderSigner::Ed25519(fixed_keypair(0x55));
    let mac_signer = HolderSigner::Mac(Zeroizing::new([0x66; 32]));
    let transcript = b"substitution-transcript";

    let ed_proof = ed_signer.prove(transcript);
    let mac_proof = mac_signer.prove(transcript);

    assert!(!mac_signer.verifying().verify(transcript, &ed_proof));
    assert!(!ed_signer.verifying().verify(transcript, &mac_proof));

    let other_mac = HolderSigner::Mac(Zeroizing::new([0x77; 32]));
    assert!(!other_mac.verifying().verify(transcript, &mac_proof));

    let other_ed = HolderSigner::Ed25519(fixed_keypair(0x88));
    assert!(!other_ed.verifying().verify(transcript, &ed_proof));
}

#[test]
fn holder_proof_encode_decode_strict() {
    let ed_signer = HolderSigner::Ed25519(fixed_keypair(0x99));
    let ed_proof = ed_signer.prove(b"encode");
    let ed_encoded = ed_proof.encode();
    assert_eq!(ed_encoded.len(), 65);
    assert_eq!(ed_encoded[0], HolderKind::Ed25519.as_u8());
    assert_eq!(HolderProof::decode(&ed_encoded).unwrap(), ed_proof);

    let mac_signer = HolderSigner::Mac(Zeroizing::new([0xaa; 32]));
    let mac_proof = mac_signer.prove(b"encode");
    let mac_encoded = mac_proof.encode();
    assert_eq!(mac_encoded.len(), 33);
    assert_eq!(mac_encoded[0], HolderKind::Mac.as_u8());
    assert_eq!(HolderProof::decode(&mac_encoded).unwrap(), mac_proof);

    assert!(HolderProof::from_bytes(HolderKind::Ed25519, &[0u8; 63]).is_err());
    assert!(HolderProof::from_bytes(HolderKind::Mac, &[0u8; 31]).is_err());
    assert!(HolderProof::from_bytes(HolderKind::Mac, &[0u8; 64]).is_err());
    assert!(HolderProof::decode(&[]).is_err());

    let mut unknown_kind = ed_encoded.clone();
    unknown_kind[0] = 0xff;
    assert!(HolderProof::decode(&unknown_kind).is_err());

    let mut trailing = mac_encoded.clone();
    trailing.push(0x00);
    assert!(HolderProof::decode(&trailing).is_err());
}

#[test]
fn debug_outputs_redact_secrets() {
    let signature = UserSignature::from_bytes([0xcd; 64]);
    let signature_debug = format!("{:?}", signature);
    assert!(signature_debug.contains("REDACTED"));
    assert!(!signature_debug.contains("cdcd"));
    assert!(!signature_debug.contains("205, 205"));

    let ed_proof = HolderProof::Ed25519([0xcd; 64]);
    let ed_proof_debug = format!("{:?}", ed_proof);
    assert!(ed_proof_debug.contains("REDACTED"));
    assert!(!ed_proof_debug.contains("cdcd"));
    assert!(!ed_proof_debug.contains("205, 205"));

    let mac_proof = HolderProof::Mac([0xcd; 32]);
    let mac_proof_debug = format!("{:?}", mac_proof);
    assert!(mac_proof_debug.contains("REDACTED"));
    assert!(!mac_proof_debug.contains("cdcd"));
    assert!(!mac_proof_debug.contains("205, 205"));

    let mac_signer = HolderSigner::Mac(Zeroizing::new([0xef; 32]));
    let mac_signer_debug = format!("{:?}", mac_signer);
    assert!(mac_signer_debug.contains("REDACTED"));
    assert!(!mac_signer_debug.contains("efef"));
    assert!(!mac_signer_debug.contains("239, 239"));

    let ed_signer = HolderSigner::Ed25519(fixed_keypair(0xef));
    let ed_signer_debug = format!("{:?}", ed_signer);
    assert!(ed_signer_debug.contains("REDACTED"));
    assert!(!ed_signer_debug.contains("efef"));

    let mac_verifier = HolderVerifier::Mac(Zeroizing::new([0xef; 32]));
    let mac_verifier_debug = format!("{:?}", mac_verifier);
    assert!(mac_verifier_debug.contains("REDACTED"));
    assert!(!mac_verifier_debug.contains("efef"));
    assert!(!mac_verifier_debug.contains("239, 239"));

    let ed_verifier = HolderVerifier::Ed25519(UserPublicKey::from_bytes([0xef; 32]));
    let ed_verifier_debug = format!("{:?}", ed_verifier);
    assert!(ed_verifier_debug.contains("REDACTED"));
    assert!(!ed_verifier_debug.contains("efef"));
}

#[derive(serde::Deserialize)]
struct CredentialVector {
    fixed: CredentialVectorFixed,
    expected: CredentialVectorExpected,
}

#[derive(serde::Deserialize)]
struct CredentialVectorFixed {
    user_credential_seed_hex: String,
    user_credential_public_hex: String,
}

#[derive(serde::Deserialize)]
struct CredentialVectorExpected {
    fingerprint_hex: String,
    credential_proof_transcript_hex: String,
    credential_sig_hex: String,
}

#[test]
fn auth_key_session_vector_pins_fingerprint_and_credential_signature() {
    let vector: CredentialVector = toml::from_str(include_str!(
        "../../../../test-vectors/auth_key_session_v1.toml"
    ))
    .unwrap();
    let seed: [u8; 32] = hex::decode(&vector.fixed.user_credential_seed_hex)
        .unwrap()
        .try_into()
        .unwrap();
    let keypair = Ed25519Keypair::from_seed(&seed);
    let public: [u8; 32] = hex::decode(&vector.fixed.user_credential_public_hex)
        .unwrap()
        .try_into()
        .unwrap();
    assert_eq!(keypair.public_bytes(), public);

    let public_key = UserPublicKey::from_bytes(public);
    let fingerprint: [u8; 32] = hex::decode(&vector.expected.fingerprint_hex)
        .unwrap()
        .try_into()
        .unwrap();
    assert_eq!(public_key.fingerprint(), fingerprint);

    let transcript = hex::decode(&vector.expected.credential_proof_transcript_hex).unwrap();
    let signature: [u8; 64] = hex::decode(&vector.expected.credential_sig_hex)
        .unwrap()
        .try_into()
        .unwrap();
    assert!(verify_user_signature(
        &public_key,
        &transcript,
        &UserSignature::from_bytes(signature)
    ));
}

#[derive(serde::Deserialize)]
struct EnrollmentVector {
    fixed: EnrollmentVectorFixed,
    domain_tags: EnrollmentVectorTags,
    expected: EnrollmentVectorExpected,
    username_forms: Vec<UsernameForm>,
}

#[derive(serde::Deserialize)]
struct UsernameForm {
    raw: String,
    normalized: String,
}

#[derive(serde::Deserialize)]
struct EnrollmentVectorFixed {
    server_identity_public_hex: String,
    user_credential_seed_hex: String,
    user_credential_public_hex: String,
    account: String,
    challenge_id: String,
    nonce_hex: String,
    expires_at_ns: u64,
}

#[derive(serde::Deserialize)]
struct EnrollmentVectorTags {
    auth_key_enroll_v1: String,
}

#[derive(serde::Deserialize)]
struct EnrollmentVectorExpected {
    server_identity_pin_hex: String,
    fingerprint_hex: String,
    transcript_hex: String,
    signature_hex: String,
}

fn hex32(text: &str) -> [u8; 32] {
    hex::decode(text).unwrap().try_into().unwrap()
}

#[test]
fn auth_key_enrollment_vector_pins_transcript_and_signature() {
    let vector: EnrollmentVector = toml::from_str(include_str!(
        "../../../../test-vectors/auth_key_enrollment_v1.toml"
    ))
    .unwrap();
    assert_eq!(
        hex::encode(AUTH_KEY_ENROLL_V1),
        vector.domain_tags.auth_key_enroll_v1
    );

    let keypair = Ed25519Keypair::from_seed(&hex32(&vector.fixed.user_credential_seed_hex));
    assert_eq!(
        keypair.public_bytes(),
        hex32(&vector.fixed.user_credential_public_hex)
    );
    let public_key = UserPublicKey::from_bytes(keypair.public_bytes());
    assert_eq!(
        hex::encode(public_key.fingerprint()),
        vector.expected.fingerprint_hex
    );
    let pin = sha256(&hex32(&vector.fixed.server_identity_public_hex));
    assert_eq!(hex::encode(pin), vector.expected.server_identity_pin_hex);

    let transcript = build_auth_key_enrollment_transcript(
        &pin,
        &vector.fixed.account,
        &public_key,
        &vector.fixed.challenge_id,
        &hex32(&vector.fixed.nonce_hex),
        vector.fixed.expires_at_ns,
    );
    assert_eq!(hex::encode(&transcript), vector.expected.transcript_hex);
    assert_eq!(
        hex::encode(keypair.sign(&transcript)),
        vector.expected.signature_hex
    );
}

/// The raw spellings of the shared vector reach the names the TypeScript
/// client signs over.
#[test]
fn username_forms_of_the_vector_match_the_server_profile() {
    let vector: EnrollmentVector = toml::from_str(include_str!(
        "../../../../test-vectors/auth_key_enrollment_v1.toml"
    ))
    .unwrap();
    assert!(!vector.username_forms.is_empty());
    for form in &vector.username_forms {
        let name = NormalizedUsername::from_raw(&form.raw).expect("accepted name");
        assert_eq!(name.as_str(), form.normalized, "raw {:?}", form.raw);
    }
}

#[test]
fn enrollment_and_login_credential_signatures_never_cross_verify() {
    let keypair = fixed_keypair(0x42);
    let public_key = UserPublicKey::from_bytes(keypair.public_bytes());
    let login = build_key_login_credential_proof_transcript(b"challenge transcript");
    // A hostile nonce: the hash another server's login proof would cover.
    let enrollment = build_auth_key_enrollment_transcript(
        &[1; 32],
        "alice",
        &public_key,
        "challenge",
        &sha256(b"challenge transcript"),
        7,
    );

    let login_signature = UserSignature::from_bytes(keypair.sign(&login));
    let enrollment_signature = UserSignature::from_bytes(keypair.sign(&enrollment));
    assert!(verify_user_signature(&public_key, &login, &login_signature));
    assert!(verify_user_signature(
        &public_key,
        &enrollment,
        &enrollment_signature
    ));
    assert!(!verify_user_signature(
        &public_key,
        &login,
        &enrollment_signature
    ));
    assert!(!verify_user_signature(
        &public_key,
        &enrollment,
        &login_signature
    ));
    // The tags diverge inside their common length, so no choice of fields can
    // make the two transcripts equal.
    assert!(enrollment.starts_with(AUTH_KEY_ENROLL_V1));
    assert!(login.starts_with(KEY_LOGIN_CREDENTIAL_PROOF_V1));
    let common = AUTH_KEY_ENROLL_V1
        .len()
        .min(KEY_LOGIN_CREDENTIAL_PROOF_V1.len());
    assert_ne!(
        AUTH_KEY_ENROLL_V1[..common],
        KEY_LOGIN_CREDENTIAL_PROOF_V1[..common]
    );
}
