//! Numeric wire round-trip tests for the key-admin request builders.

use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{AuthKeyAlgorithm, DbRequest};

use crate::wire::admin::auth_key::{
    add_auth_key, begin_auth_key_enrollment, list_auth_keys, revoke_auth_key,
};

#[test]
fn list_auth_keys_roundtrip() {
    let built = list_auth_keys().for_user("alice").build();
    let literal = DbRequest::ListAuthKeys {
        for_user: Some("alice".into()),
    };
    let bytes = wire_encode(&built).unwrap();
    assert_eq!(bytes, wire_encode(&literal).unwrap());
    assert!(bytes.starts_with(&[0x81, 28]), "prefix: {bytes:02x?}");
    match wire_decode::<DbRequest>(&bytes).unwrap() {
        DbRequest::ListAuthKeys { for_user } => assert_eq!(for_user, Some("alice".into())),
        other => panic!("wrong variant: {other:?}"),
    }
    // Default (None) for_user is preserved.
    let bytes = wire_encode(&list_auth_keys().build()).unwrap();
    match wire_decode::<DbRequest>(&bytes).unwrap() {
        DbRequest::ListAuthKeys { for_user } => assert_eq!(for_user, None),
        other => panic!("wrong variant: {other:?}"),
    }
}

#[test]
fn begin_auth_key_enrollment_roundtrip() {
    let built = begin_auth_key_enrollment(AuthKeyAlgorithm::Ed25519, vec![1, 2, 3], "lab")
        .for_user("bob")
        .build();
    let literal = DbRequest::BeginAuthKeyEnrollment {
        for_user: Some("bob".into()),
        algorithm: AuthKeyAlgorithm::Ed25519,
        public_key: vec![1, 2, 3],
        label: "lab".into(),
    };
    let bytes = wire_encode(&built).unwrap();
    assert_eq!(bytes, wire_encode(&literal).unwrap());
    assert!(bytes.starts_with(&[0x81, 29]), "prefix: {bytes:02x?}");
    match wire_decode::<DbRequest>(&bytes).unwrap() {
        DbRequest::BeginAuthKeyEnrollment {
            for_user,
            algorithm,
            public_key,
            label,
        } => {
            assert_eq!(for_user, Some("bob".into()));
            assert_eq!(algorithm, AuthKeyAlgorithm::Ed25519);
            assert_eq!(public_key, vec![1, 2, 3]);
            assert_eq!(label, "lab");
        }
        other => panic!("wrong variant: {other:?}"),
    }
    let bytes =
        wire_encode(&begin_auth_key_enrollment(AuthKeyAlgorithm::Ed25519, [9u8], "l").build())
            .unwrap();
    match wire_decode::<DbRequest>(&bytes).unwrap() {
        DbRequest::BeginAuthKeyEnrollment { for_user, .. } => assert_eq!(for_user, None),
        other => panic!("wrong variant: {other:?}"),
    }
}

#[test]
fn add_auth_key_roundtrip() {
    let built = add_auth_key("ch-1", vec![4, 5], vec![6, 7, 8])
        .for_user("carol")
        .build();
    let literal = DbRequest::AddAuthKey {
        for_user: Some("carol".into()),
        challenge_id: "ch-1".into(),
        public_key: vec![4, 5],
        signature: vec![6, 7, 8],
    };
    let bytes = wire_encode(&built).unwrap();
    assert_eq!(bytes, wire_encode(&literal).unwrap());
    assert!(bytes.starts_with(&[0x81, 30]), "prefix: {bytes:02x?}");
    match wire_decode::<DbRequest>(&bytes).unwrap() {
        DbRequest::AddAuthKey {
            for_user,
            challenge_id,
            public_key,
            signature,
        } => {
            assert_eq!(for_user, Some("carol".into()));
            assert_eq!(challenge_id, "ch-1");
            assert_eq!(public_key, vec![4, 5]);
            assert_eq!(signature, vec![6, 7, 8]);
        }
        other => panic!("wrong variant: {other:?}"),
    }
    let bytes =
        wire_encode(&add_auth_key("c", Vec::<u8>::new(), Vec::<u8>::new()).build()).unwrap();
    match wire_decode::<DbRequest>(&bytes).unwrap() {
        DbRequest::AddAuthKey { for_user, .. } => assert_eq!(for_user, None),
        other => panic!("wrong variant: {other:?}"),
    }
}

#[test]
fn revoke_auth_key_roundtrip() {
    let built = revoke_auth_key("k-9").for_user("dave").build();
    let literal = DbRequest::RevokeAuthKey {
        for_user: Some("dave".into()),
        kid: "k-9".into(),
    };
    let bytes = wire_encode(&built).unwrap();
    assert_eq!(bytes, wire_encode(&literal).unwrap());
    assert!(bytes.starts_with(&[0x81, 31]), "prefix: {bytes:02x?}");
    match wire_decode::<DbRequest>(&bytes).unwrap() {
        DbRequest::RevokeAuthKey { for_user, kid } => {
            assert_eq!(for_user, Some("dave".into()));
            assert_eq!(kid, "k-9");
        }
        other => panic!("wrong variant: {other:?}"),
    }
    let bytes = wire_encode(&revoke_auth_key("k").build()).unwrap();
    match wire_decode::<DbRequest>(&bytes).unwrap() {
        DbRequest::RevokeAuthKey { for_user, kid } => {
            assert_eq!(for_user, None);
            assert_eq!(kid, "k");
        }
        other => panic!("wrong variant: {other:?}"),
    }
}
