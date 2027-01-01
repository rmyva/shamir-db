//! Auth-key record format tests: fingerprint determinism/validation,
//! strict encode/decode round-trip with fail-closed corruptions, audit
//! round-trip, view projection, and Debug redaction of key bytes.

use shamir_connect::common::credential::UserPublicKey;
use shamir_connect::common::error::Error;
use shamir_query_types::auth::auth_key::AuthKeyAlgorithm;

use crate::auth_keys::audit::{
    decode_auth_key_audit, encode_auth_key_audit, AuthKeyAuditAction, AuthKeyAuditRecord,
    AuthKeyAuditTarget,
};
use crate::auth_keys::record::{
    auth_key_fingerprint, decode_auth_key, encode_auth_key, AuthKeyRecord, AUTH_KEY_RECORD_VERSION,
};
use crate::auth_keys::AuthCredentialMetadata;

#[derive(serde::Serialize)]
struct LegacyAudit<'a> {
    record_version: u32,
    seq: u64,
    at_ns: u64,
    actor: &'a str,
    action: AuthKeyAuditAction,
    target_user_id: [u8; 16],
    target_username: &'a str,
    kid: Option<&'a str>,
    fingerprint: Option<&'a str>,
    result: &'a str,
    revoked_keys: Option<u64>,
}

fn sample_record() -> AuthKeyRecord {
    AuthKeyRecord {
        record_version: AUTH_KEY_RECORD_VERSION,
        kid: "k-test".to_string(),
        algorithm: AuthKeyAlgorithm::Ed25519,
        public_key: [5u8; 32].to_vec(),
        fingerprint: auth_key_fingerprint(AuthKeyAlgorithm::Ed25519, &[5u8; 32])
            .expect("fingerprint"),
        label: "dev".to_string(),
        created_at_ns: 10,
        last_used_at_ns: Some(20),
        revoked_at_ns: None,
        credential_version: 3,
    }
}

#[test]
fn auth_key_fingerprint_is_deterministic_hex_and_rejects_bad_length() {
    let fingerprint =
        auth_key_fingerprint(AuthKeyAlgorithm::Ed25519, &[7u8; 32]).expect("fingerprint");
    assert_eq!(fingerprint.len(), 64);
    assert_eq!(fingerprint, fingerprint.to_ascii_lowercase());
    assert!(fingerprint.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_eq!(
        fingerprint,
        hex::encode(UserPublicKey::from_bytes([7u8; 32]).fingerprint())
    );
    assert_eq!(
        fingerprint,
        auth_key_fingerprint(AuthKeyAlgorithm::Ed25519, &[7u8; 32]).expect("fingerprint again")
    );
    assert!(matches!(
        auth_key_fingerprint(AuthKeyAlgorithm::Ed25519, &[0u8; 31]),
        Err(Error::InvalidInput(_))
    ));
    assert!(matches!(
        auth_key_fingerprint(AuthKeyAlgorithm::Ed25519, &[0u8; 33]),
        Err(Error::InvalidInput(_))
    ));
}

#[test]
fn auth_key_record_round_trips_and_validates() {
    let record = sample_record();
    let bytes = encode_auth_key(&record).expect("encode");
    let decoded = decode_auth_key("k-test", &bytes).expect("decode");
    assert_eq!(decoded.record_version, record.record_version);
    assert_eq!(decoded.kid, record.kid);
    assert_eq!(decoded.algorithm, record.algorithm);
    assert_eq!(decoded.public_key, record.public_key);
    assert_eq!(decoded.fingerprint, record.fingerprint);
    assert_eq!(decoded.label, record.label);
    assert_eq!(decoded.created_at_ns, record.created_at_ns);
    assert_eq!(decoded.last_used_at_ns, record.last_used_at_ns);
    assert_eq!(decoded.revoked_at_ns, record.revoked_at_ns);
    assert_eq!(decoded.credential_version, record.credential_version);

    // Corrupted fingerprint field fails closed.
    let mut corrupted = sample_record();
    corrupted.fingerprint = "0".repeat(64);
    let corrupted_bytes = encode_auth_key(&corrupted).expect("encode corrupted");
    assert!(matches!(
        decode_auth_key("k-test", &corrupted_bytes),
        Err(Error::Encoding(_))
    ));
    // Wrong expected kid fails closed.
    assert!(matches!(
        decode_auth_key("k-other", &bytes),
        Err(Error::Encoding(_))
    ));
    // Trailing byte fails closed.
    let mut trailing = bytes.clone();
    trailing.push(0xFF);
    assert!(matches!(
        decode_auth_key("k-test", &trailing),
        Err(Error::Encoding(_))
    ));

    // Audit records round-trip with their sequence number intact.
    let audit = AuthKeyAuditRecord::ok(
        7,
        100,
        "alice",
        AuthKeyAuditAction::EnrollAuthKey,
        AuthKeyAuditTarget {
            user_id: [1u8; 16],
            username: "u",
        },
        Some((record.kid.as_str(), record.fingerprint.as_str())),
    );
    let audit_bytes = encode_auth_key_audit(&audit).expect("encode audit");
    let decoded_audit = decode_auth_key_audit(&audit_bytes).expect("decode audit");
    assert_eq!(decoded_audit.seq, 7);
    assert_eq!(decoded_audit.seq, audit.seq);
    assert_eq!(decoded_audit.revoked_kids, None);
    assert_eq!(decoded_audit.revoked_keys, None);

    // Old persisted records omit the newly optional revoked-key id field.
    let legacy_audit = rmp_serde::to_vec_named(&LegacyAudit {
        record_version: audit.record_version,
        seq: audit.seq,
        at_ns: audit.at_ns,
        actor: &audit.actor,
        action: audit.action,
        target_user_id: audit.target_user_id,
        target_username: &audit.target_username,
        kid: audit.kid.as_deref(),
        fingerprint: audit.fingerprint.as_deref(),
        result: &audit.result,
        revoked_keys: audit.revoked_keys,
    })
    .expect("encode legacy audit shape");
    let decoded_legacy = decode_auth_key_audit(&legacy_audit).expect("legacy decode");
    assert_eq!(decoded_legacy.revoked_kids, None);
    assert_eq!(decoded_legacy.revoked_keys, None);
    assert_eq!(decoded_legacy.seq, audit.seq);

    // The view projection carries every public field.
    let view = record.to_view();
    assert_eq!(view.kid, "k-test");
    assert_eq!(view.algorithm, AuthKeyAlgorithm::Ed25519);
    assert_eq!(view.public_key, [5u8; 32].to_vec());
    assert_eq!(view.fingerprint, record.fingerprint);
    assert_eq!(view.label, "dev");
    assert_eq!(view.created_at_ns, 10);
    assert_eq!(view.revoked_at_ns, None);
    assert_eq!(view.credential_version, 3);
}

#[test]
fn debug_output_redacts_record_public_key() {
    let mut record = sample_record();
    record.public_key = [0xABu8; 32].to_vec();
    let hex_key = hex::encode([0xABu8; 32]);
    let debug = format!("{record:?}");
    assert!(!debug.contains(&hex_key), "record Debug leaks public key");
    assert!(debug.contains("<REDACTED>"));

    let metadata = AuthCredentialMetadata {
        credential_epoch: 0,
        password_login_disabled: false,
        credentials_quarantined: false,
        imported_disabled: false,
    };
    let metadata_debug = format!("{metadata:?}");
    assert!(!metadata_debug.contains(&hex_key));
    assert!(!metadata_debug.contains(&hex::encode([5u8; 32])));
}
