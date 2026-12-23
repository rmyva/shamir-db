//! Numeric wire round-trip tests for the auth-key DTOs.

use crate::auth::auth_key::{AuthKeyAlgorithm, AuthKeyView};
use crate::wire::codec::{wire_decode, wire_encode};

fn sample_view(revoked_at_ns: Option<u64>) -> AuthKeyView {
    AuthKeyView {
        kid: "k-1".into(),
        algorithm: AuthKeyAlgorithm::Ed25519,
        public_key: vec![1, 2, 3],
        fingerprint: "fp".into(),
        label: "enroll".into(),
        created_at_ns: 1000,
        revoked_at_ns,
        credential_version: 4,
    }
}

#[test]
fn auth_key_algorithm_encodes_as_bare_zero() {
    let bytes = wire_encode(&AuthKeyAlgorithm::Ed25519).unwrap();
    assert_eq!(bytes, vec![0u8]);
    let decoded: AuthKeyAlgorithm = wire_decode(&bytes).unwrap();
    assert_eq!(decoded, AuthKeyAlgorithm::Ed25519);
}

#[test]
fn auth_key_view_roundtrip_not_revoked() {
    let view = sample_view(None);
    let bytes = wire_encode(&view).unwrap();
    // public_key is emitted as a msgpack bin (bin8 marker + length + bytes).
    assert!(
        bytes.windows(5).any(|w| w == [0xc4, 0x03, 1, 2, 3]),
        "public_key must be msgpack bin, bytes: {bytes:02x?}"
    );
    let decoded: AuthKeyView = wire_decode(&bytes).unwrap();
    assert_eq!(decoded, view);
}

#[test]
fn auth_key_view_roundtrip_revoked() {
    let view = sample_view(Some(9999));
    let bytes = wire_encode(&view).unwrap();
    let decoded: AuthKeyView = wire_decode(&bytes).unwrap();
    assert_eq!(decoded, view);
    assert_eq!(decoded.revoked_at_ns, Some(9999));
}
