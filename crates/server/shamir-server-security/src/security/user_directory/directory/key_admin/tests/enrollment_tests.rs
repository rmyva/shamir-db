//! Enrollment behavior: persistence shape, idempotent retry, the
//! per-user cap, disabled-user refusal, input validation, and usage
//! timestamp monotonicity.

use shamir_connect::common::error::Error;
use shamir_connect::server::admin::UserDirectory;
use shamir_query_types::auth::auth_key::AuthKeyAlgorithm;

use crate::auth_keys::record::{auth_key_fingerprint, is_valid_kid, AUTH_KEY_RECORD_VERSION};
use crate::auth_keys::{
    AuthKeyAuditAction, AuthKeyEnrollError, AuthKeyEnrollment,
    MAX_REVOKED_AUTH_KEY_HISTORY_PER_USER,
};
use crate::user_directory::FjallUserDirectory;

use super::support::{
    audit_len, enroll, keypair, new_directory, seed_revoked_legacy_records, seed_user,
};
#[test]
fn enroll_persists_key_shape_and_audit() {
    let (_tmp, directory) = new_directory();
    let user_id = seed_user(&directory, "u");
    let public_key = keypair(3).public_bytes();
    let fingerprint =
        auth_key_fingerprint(AuthKeyAlgorithm::Ed25519, &public_key).expect("fingerprint");

    let outcome = directory
        .enroll_auth_key(
            "u",
            AuthKeyAlgorithm::Ed25519,
            &public_key,
            "laptop",
            "alice",
            100,
        )
        .expect("enroll");
    assert!(outcome.created);
    let record = &outcome.key;
    assert_eq!(record.record_version, AUTH_KEY_RECORD_VERSION);
    assert_eq!(record.record_version, 1);
    assert!(is_valid_kid(&record.kid));
    assert!(record.kid.starts_with("k-"));
    assert_eq!(record.algorithm, AuthKeyAlgorithm::Ed25519);
    assert_eq!(record.public_key, public_key.to_vec());
    assert_eq!(record.fingerprint, fingerprint);
    assert_eq!(record.label, "laptop");
    assert_eq!(record.created_at_ns, 100);
    assert_eq!(record.last_used_at_ns, None);
    assert_eq!(record.revoked_at_ns, None);
    assert_eq!(record.credential_version, 0);

    let listed = directory.list_auth_keys("u").expect("list");
    assert_eq!(listed.len(), 1);
    let by_id = directory
        .list_auth_keys_by_user_id(&user_id)
        .expect("list by id");
    assert_eq!(by_id.len(), 1);
    let lookup = directory
        .lookup_auth_key(&user_id, &record.kid)
        .expect("lookup")
        .expect("present");
    let view = lookup.to_view();
    assert_eq!(view.kid, record.kid);
    assert_eq!(view.algorithm, AuthKeyAlgorithm::Ed25519);
    assert_eq!(view.public_key, public_key.to_vec());
    assert_eq!(view.fingerprint, fingerprint);
    assert_eq!(view.label, "laptop");
    assert_eq!(view.created_at_ns, 100);
    assert_eq!(view.revoked_at_ns, None);
    assert_eq!(view.credential_version, 0);

    // Durability: drop and reopen the same path.
    let path = _tmp.path().to_path_buf();
    drop(directory);
    let reopened = FjallUserDirectory::open(&path).expect("reopen");
    assert_eq!(reopened.list_auth_keys("u").expect("list").len(), 1);
    let audit = reopened.list_auth_key_audit_records().expect("audit");
    assert_eq!(audit.len(), 1);
    let entry = &audit[0];
    assert_eq!(entry.seq, 1);
    assert_eq!(entry.action, AuthKeyAuditAction::EnrollAuthKey);
    assert_eq!(entry.actor, "alice");
    assert_eq!(entry.target_user_id, user_id);
    assert_eq!(entry.target_username, "u");
    assert_eq!(entry.kid, Some(record.kid.clone()));
    assert_eq!(entry.fingerprint, Some(fingerprint.clone()));
    assert_eq!(entry.result, "ok");
    assert_eq!(entry.at_ns, 100);
}

#[test]
fn enroll_is_idempotent_under_retry() {
    let (_tmp, directory) = new_directory();
    seed_user(&directory, "u");
    let public_key = keypair(5).public_bytes();

    let first = directory
        .enroll_auth_key(
            "u",
            AuthKeyAlgorithm::Ed25519,
            &public_key,
            "laptop",
            "alice",
            100,
        )
        .expect("first enroll");
    assert!(first.created);
    let retry = directory
        .enroll_auth_key(
            "u",
            AuthKeyAlgorithm::Ed25519,
            &public_key,
            "laptop",
            "alice",
            200,
        )
        .expect("retry enroll");
    assert!(!retry.created);
    assert_eq!(retry.key.kid, first.key.kid);
    assert_eq!(directory.list_auth_keys("u").expect("list").len(), 1);
    assert_eq!(audit_len(&directory), 1);

    let other = directory
        .enroll_auth_key(
            "u",
            AuthKeyAlgorithm::Ed25519,
            &keypair(6).public_bytes(),
            "phone",
            "alice",
            300,
        )
        .expect("second key");
    assert!(other.created);
    assert_ne!(other.key.kid, first.key.kid);
    let audit = directory.list_auth_key_audit_records().expect("audit");
    assert_eq!(audit.len(), 2);
    assert_eq!(audit[1].seq, 2);
}

#[test]
fn enroll_enforces_cap_of_eight_active_keys() {
    let (_tmp, directory) = new_directory();
    seed_user(&directory, "u");
    for seed in 1..=8u8 {
        let outcome = directory
            .enroll_auth_key(
                "u",
                AuthKeyAlgorithm::Ed25519,
                &keypair(seed).public_bytes(),
                "key",
                "alice",
                100,
            )
            .expect("enroll up to cap");
        assert!(outcome.created);
    }
    assert!(matches!(
        directory.enroll_auth_key(
            "u",
            AuthKeyAlgorithm::Ed25519,
            &keypair(9).public_bytes(),
            "key",
            "alice",
            100,
        ),
        Err(Error::InvalidInput(_))
    ));
    assert_eq!(directory.list_auth_keys("u").expect("list").len(), 8);
    assert_eq!(audit_len(&directory), 8);

    let first_kid = directory.list_auth_keys("u").expect("list")[0].kid.clone();
    directory
        .revoke_auth_key("u", &first_kid, "alice", 500)
        .expect("revoke first key");
    let ninth = directory
        .enroll_auth_key(
            "u",
            AuthKeyAlgorithm::Ed25519,
            &keypair(9).public_bytes(),
            "key",
            "alice",
            600,
        )
        .expect("enroll after revoke");
    assert!(ninth.created);
    let stored = directory.list_auth_keys("u").expect("list");
    assert_eq!(stored.len(), 9);
    assert_eq!(stored.iter().filter(|k| k.is_active()).count(), 8);
    assert_eq!(audit_len(&directory), 10);
}

/// Bounded listing and atomic cleanup of legacy revoked records, ordered by
/// revocation time while preserving active keys and append-only audit records.
#[test]
fn enrollment_bounds_legacy_history_without_losing_active_keys_or_audit() {
    let (_tmp, directory) = new_directory();
    let user_id = seed_user(&directory, "u");
    let active = enroll(&directory, "u", 250, "active", 10_000);
    let legacy =
        seed_revoked_legacy_records(&directory, "u", MAX_REVOKED_AUTH_KEY_HISTORY_PER_USER + 3);

    let listed = directory.list_auth_keys("u").expect("bounded legacy list");
    assert_eq!(listed.len(), MAX_REVOKED_AUTH_KEY_HISTORY_PER_USER + 1);
    assert!(listed
        .iter()
        .any(|key| key.kid == active.kid && key.is_active()));
    assert_eq!(
        listed.iter().filter(|key| !key.is_active()).count(),
        MAX_REVOKED_AUTH_KEY_HISTORY_PER_USER
    );
    assert!(listed.iter().all(|key| key.kid != legacy[0].kid));
    assert!(directory
        .lookup_auth_key(&user_id, &legacy[0].kid)
        .expect("oldest record is still stored before cleanup")
        .is_some());
    assert!(directory
        .list_auth_key_audit_records()
        .expect("audit survives history eviction")
        .iter()
        .any(|entry| entry.action == AuthKeyAuditAction::EnrollAuthKey));

    let added = directory
        .enroll_auth_key(
            "u",
            AuthKeyAlgorithm::Ed25519,
            &keypair(253).public_bytes(),
            "new active",
            "actor",
            20_000,
        )
        .expect("enroll and trim legacy history");
    let listed = directory
        .list_auth_keys("u")
        .expect("bounded persisted list");
    assert_eq!(listed.len(), 34);
    assert!(listed
        .iter()
        .any(|key| key.kid == active.kid && key.is_active()));
    assert!(listed
        .iter()
        .any(|key| key.kid == added.key.kid && key.is_active()));
    assert_eq!(
        listed.iter().filter(|key| !key.is_active()).count(),
        MAX_REVOKED_AUTH_KEY_HISTORY_PER_USER
    );
    assert!(directory
        .lookup_auth_key(&user_id, &legacy[0].kid)
        .expect("lookup trimmed oldest")
        .is_none());
    assert!(directory
        .lookup_auth_key(&user_id, &legacy[3].kid)
        .expect("lookup retained")
        .is_some());
    assert_eq!(audit_len(&directory), 2, "both enrollments are audited");
}

/// A lifecycle write trims persisted records outside the newest revoked-key
/// window while retaining the newest legacy key.
#[test]
fn revoke_order_uses_revocation_time_not_enrollment_time() {
    let (_tmp, directory) = new_directory();
    let user_id = seed_user(&directory, "u");
    let legacy =
        seed_revoked_legacy_records(&directory, "u", MAX_REVOKED_AUTH_KEY_HISTORY_PER_USER + 1);
    let newest_legacy_kid = legacy[legacy.len() - 1].kid.clone();
    let oldest_legacy_kid = legacy[0].kid.clone();

    let new_active = directory
        .enroll_auth_key(
            "u",
            AuthKeyAlgorithm::Ed25519,
            &keypair(254).public_bytes(),
            "new active",
            "actor",
            20_000,
        )
        .expect("enroll and trim history");
    let listed = directory.list_auth_keys("u").expect("bounded list");
    assert_eq!(listed.len(), MAX_REVOKED_AUTH_KEY_HISTORY_PER_USER + 1);
    assert!(listed.iter().all(|record| record.kid != oldest_legacy_kid));
    assert!(listed.iter().any(|record| record.kid == newest_legacy_kid));
    assert!(listed
        .iter()
        .any(|record| record.kid == new_active.key.kid && record.is_active()));
    assert!(directory
        .lookup_auth_key(&user_id, &oldest_legacy_kid)
        .expect("oldest record trimmed by enrollment")
        .is_none());
    assert_eq!(
        audit_len(&directory),
        1,
        "the lifecycle enrollment is audited"
    );
}

#[test]
fn enroll_rejects_disabled_imported_user() {
    let (_tmp, directory) = new_directory();
    directory
        .insert_disabled_import("imported".to_string(), None)
        .expect("insert disabled import");
    assert!(matches!(
        directory.enroll_auth_key(
            "imported",
            AuthKeyAlgorithm::Ed25519,
            &keypair(1).public_bytes(),
            "key",
            "alice",
            100,
        ),
        Err(Error::InvalidInput(_))
    ));
    assert!(directory
        .list_auth_keys("imported")
        .expect("list")
        .is_empty());
    assert!(directory.lookup_by_name("imported").is_none());
    assert_eq!(audit_len(&directory), 0);
}

#[test]
fn enroll_rejects_invalid_inputs() {
    let (_tmp, directory) = new_directory();
    seed_user(&directory, "u");
    let public_key = keypair(1).public_bytes();

    assert!(matches!(
        directory.enroll_auth_key(
            "ghost",
            AuthKeyAlgorithm::Ed25519,
            &public_key,
            "key",
            "alice",
            100,
        ),
        Err(Error::UserNotFound)
    ));
    assert!(matches!(
        directory.enroll_auth_key(
            "u",
            AuthKeyAlgorithm::Ed25519,
            &[0u8; 31],
            "key",
            "alice",
            100,
        ),
        Err(Error::InvalidInput(_))
    ));
    assert!(matches!(
        directory.enroll_auth_key(
            "u",
            AuthKeyAlgorithm::Ed25519,
            &public_key,
            &"a".repeat(129),
            "alice",
            100,
        ),
        Err(Error::InvalidInput(_))
    ));
    assert!(matches!(
        directory.enroll_auth_key(
            "u",
            AuthKeyAlgorithm::Ed25519,
            &public_key,
            "bad\nlabel",
            "alice",
            100,
        ),
        Err(Error::InvalidInput(_))
    ));
    assert!(matches!(
        directory.enroll_auth_key("u", AuthKeyAlgorithm::Ed25519, &public_key, "key", "", 100,),
        Err(Error::InvalidInput(_))
    ));
    assert!(directory.list_auth_keys("u").expect("list").is_empty());
    assert_eq!(audit_len(&directory), 0);
}

#[test]
fn record_auth_key_use_updates_last_used_monotonically() {
    let (_tmp, directory) = new_directory();
    let user_id = seed_user(&directory, "u");
    let record = enroll(&directory, "u", 2, "key", 100);

    assert!(
        directory
            .record_auth_key_use(&user_id, &record.kid, 150)
            .expect("record use"),
        "first use must update"
    );
    let stored = directory
        .lookup_auth_key(&user_id, &record.kid)
        .expect("lookup")
        .expect("present");
    assert_eq!(stored.last_used_at_ns, Some(150));

    assert!(
        !directory
            .record_auth_key_use(&user_id, &record.kid, 120)
            .expect("record use"),
        "older timestamp must be a no-op"
    );

    directory
        .revoke_auth_key("u", &record.kid, "alice", 180)
        .expect("revoke");
    assert!(
        !directory
            .record_auth_key_use(&user_id, &record.kid, 200)
            .expect("record use"),
        "revoked key must not accept usage timestamps"
    );
}

#[test]
fn enrollment_at_a_stale_epoch_writes_nothing() {
    let (_tmp, directory) = new_directory();
    seed_user(&directory, "u");
    directory
        .set_superuser("u", true, 10)
        .expect("move the epoch");
    let public_key = keypair(1).public_bytes();
    let request = AuthKeyEnrollment {
        username: "u",
        algorithm: AuthKeyAlgorithm::Ed25519,
        public_key: &public_key,
        label: "key",
        actor: "u",
    };

    assert!(matches!(
        directory.enroll_auth_key_at_epoch(request, 0, 20),
        Err(AuthKeyEnrollError::CredentialsChanged)
    ));
    assert!(directory.list_auth_keys("u").expect("list").is_empty());
    assert_eq!(audit_len(&directory), 0, "nothing to roll back");

    let outcome = directory
        .enroll_auth_key_at_epoch(request, 1, 30)
        .expect("current epoch");
    assert!(outcome.created);
    assert_eq!(outcome.key.credential_version, 1);
}
