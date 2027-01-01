//! Enrollment behavior: persistence shape, idempotent retry, the
//! per-user cap, disabled-user refusal, input validation, and usage
//! timestamp monotonicity.

use shamir_connect::common::error::Error;
use shamir_connect::server::admin::UserDirectory;
use shamir_query_types::auth::auth_key::AuthKeyAlgorithm;
use shamir_query_types::wire::{codec::wire_encode, AuthKeyView, DbResponse};

use crate::auth_keys::record::{auth_key_fingerprint, is_valid_kid, AUTH_KEY_RECORD_VERSION};
use crate::auth_keys::{
    AuthKeyAuditAction, AuthKeyEnrollError, AuthKeyEnrollment, AUTH_KEY_FINGERPRINT_HEX_BYTES,
    MAX_ACTIVE_AUTH_KEYS_PER_USER, MAX_ACTIVE_AUTH_KEY_VIEW_ENCODED_BYTES, MAX_AUTH_KEY_KID_BYTES,
    MAX_AUTH_KEY_LABEL_BYTES, MAX_AUTH_KEY_LIST_ENCODED_BYTES, MAX_AUTH_KEY_LIST_ENTRIES_PER_USER,
    MAX_AUTH_KEY_LIST_RESPONSE_FRAME_BODY_BYTES, MAX_REVOKED_AUTH_KEY_HISTORY_PER_USER,
    MAX_REVOKED_AUTH_KEY_VIEW_ENCODED_BYTES,
};
use crate::user_directory::FjallUserDirectory;

use super::support::{
    audit_len, enroll, keypair, new_directory, new_password, seed_revocation_audit_records,
    seed_revoked_legacy_records, seed_user,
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
fn auth_key_list_transport_body_max_is_87_867_bytes() {
    assert_eq!(MAX_ACTIVE_AUTH_KEYS_PER_USER, 8);
    assert_eq!(
        MAX_REVOKED_AUTH_KEY_HISTORY_PER_USER, 256,
        "revoked-key history remains 256 regardless of current active admission"
    );
    assert_eq!(MAX_AUTH_KEY_LIST_ENTRIES_PER_USER, 264);

    let (_tmp, directory) = new_directory();
    seed_user(&directory, "u");
    for seed in 10_080..10_088u64 {
        enroll(&directory, "u", seed, "active", 10_000);
    }
    let legacy =
        seed_revoked_legacy_records(&directory, "u", MAX_REVOKED_AUTH_KEY_HISTORY_PER_USER + 8);
    seed_revocation_audit_records(
        &directory,
        directory.user_id("u").expect("user id"),
        "u",
        &legacy,
    );
    let listed = directory.list_auth_keys("u").expect("bounded key list");
    assert_eq!(
        listed.len(),
        MAX_AUTH_KEY_LIST_ENTRIES_PER_USER,
        "256 revoked + 8 active entries fit the normal response cap"
    );
    assert_eq!(
        audit_len(&directory),
        8 + MAX_REVOKED_AUTH_KEY_HISTORY_PER_USER + 8
    );
    assert_eq!(
        listed.iter().filter(|key| key.is_active()).count(),
        MAX_ACTIVE_AUTH_KEYS_PER_USER
    );
    assert_eq!(
        listed.iter().filter(|key| !key.is_active()).count(),
        MAX_REVOKED_AUTH_KEY_HISTORY_PER_USER
    );

    let max_active = AuthKeyView {
        kid: "k".repeat(MAX_AUTH_KEY_KID_BYTES),
        algorithm: AuthKeyAlgorithm::Ed25519,
        public_key: vec![0xA5; 32],
        fingerprint: "f".repeat(AUTH_KEY_FINGERPRINT_HEX_BYTES),
        label: "l".repeat(MAX_AUTH_KEY_LABEL_BYTES),
        created_at_ns: u64::MAX,
        revoked_at_ns: None,
        credential_version: u64::MAX,
    };
    let max_revoked = AuthKeyView {
        revoked_at_ns: Some(u64::MAX),
        ..max_active.clone()
    };
    assert_eq!(MAX_ACTIVE_AUTH_KEY_VIEW_ENCODED_BYTES, 325);
    assert_eq!(MAX_REVOKED_AUTH_KEY_VIEW_ENCODED_BYTES, 333);
    assert_eq!(
        wire_encode(&max_active)
            .expect("encode max active view")
            .len(),
        MAX_ACTIVE_AUTH_KEY_VIEW_ENCODED_BYTES
    );
    assert_eq!(
        wire_encode(&max_revoked)
            .expect("encode max revoked view")
            .len(),
        MAX_REVOKED_AUTH_KEY_VIEW_ENCODED_BYTES
    );

    let mut keys = vec![max_active; MAX_ACTIVE_AUTH_KEYS_PER_USER];
    keys.extend(vec![max_revoked; MAX_REVOKED_AUTH_KEY_HISTORY_PER_USER]);
    let response = DbResponse::AuthKeysListed { keys };
    let encoded = wire_encode(&response).expect("encode maximum key-list response");
    assert_eq!(encoded.len(), MAX_AUTH_KEY_LIST_ENCODED_BYTES);
    let request_id = Some(u32::MAX);
    let frame = shamir_connect::common::envelope::ResponseEnvelope::ok(request_id, encoded.clone())
        .to_msgpack()
        .expect("encode maximum transport response");
    assert_eq!(
        frame.len(),
        MAX_AUTH_KEY_LIST_RESPONSE_FRAME_BODY_BYTES,
        "bin32 envelope budget includes u32 request id"
    );
    assert_eq!(
        frame.len(),
        87_867,
        "full auth-key listing wire and bin32 envelope maximum"
    );
    assert!(
        frame.len() <= shamir_transport_tcp::MAX_FRAME_SIZE_DEFAULT,
        "maximum key-list frame body is {} bytes, frame limit is {}",
        frame.len(),
        shamir_transport_tcp::MAX_FRAME_SIZE_DEFAULT
    );
    assert_eq!(MAX_AUTH_KEY_LIST_RESPONSE_FRAME_BODY_BYTES, 87_867);
    assert_eq!(
        MAX_AUTH_KEY_LIST_ENCODED_BYTES, 87_855,
        "array16 count and bin32 payload sizing are part of the wire budget"
    );
}

#[test]
fn password_change_audit_records_revoked_key_ids() {
    let (_tmp, directory) = new_directory();
    seed_user(&directory, "u");
    let keys = [
        enroll(&directory, "u", 1, "a", 1),
        enroll(&directory, "u", 2, "b", 2),
    ];
    directory
        .update_credentials(
            "u",
            new_password(),
            shamir_connect::server::admin::ActiveKeys::Revoke,
            3,
        )
        .expect("revoke keys in password change");
    let audit = directory.list_auth_key_audit_records().expect("audit");
    let account = audit.last().expect("account audit");
    assert_eq!(
        account.revoked_keys,
        Some(u64::try_from(keys.len()).expect("count of revoked key ids"))
    );
    let archived_audit = encode_auth_key_audit(&account).expect("audit encoding round-trip");
    assert_eq!(
        decode_auth_key_audit(&archived_audit).expect("decode new audit"),
        account
    );
    let actual: std::collections::BTreeSet<_> = account
        .revoked_kids
        .clone()
        .expect("revoked ID set")
        .into_iter()
        .collect();
    let expected = std::collections::BTreeSet::from([keys[0].kid.clone(), keys[1].kid.clone()]);
    assert_eq!(actual, expected);
}

#[test]
fn enrollment_preserves_legacy_active_count_but_refuses_ninth_new_key() {
    let (_tmp, directory) = new_directory();
    seed_user(&directory, "u");
    for seed in 1..=8u64 {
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

/// A failed enrollment batch cannot persist the old revoked-key deletions.
#[test]
fn failed_enrollment_commit_preserves_all_legacy_history() {
    let (_tmp, directory) = new_directory();
    let user_id = seed_user(&directory, "u");
    let active = enroll(&directory, "u", 10_000, "active", 20_000);
    let legacy = seed_revoked_legacy_records(&directory, "u", 257);
    seed_revocation_audit_records(&directory, user_id, "u", &legacy);
    let audit_before = audit_len(&directory);

    directory.inject_commit_fault(true);
    let failed = directory.enroll_auth_key(
        "u",
        AuthKeyAlgorithm::Ed25519,
        &keypair(20_001).public_bytes(),
        "new",
        "actor",
        30_000,
    );
    assert!(matches!(failed, Err(Error::Encoding(_))));
    directory.inject_commit_fault(false);

    assert!(directory
        .lookup_auth_key(&user_id, &active.kid)
        .expect("active lookup")
        .is_some());
    assert_eq!(
        directory
            .list_auth_keys("u")
            .expect("list")
            .iter()
            .filter(|key| key.is_active())
            .count(),
        1
    );
    assert_eq!(audit_len(&directory), audit_before);
    assert_eq!(
        directory.list_auth_keys("u").expect("list").len(),
        MAX_AUTH_KEY_LIST_ENTRIES_PER_USER + 1,
        "a failed commit leaves all 257 legacy revokes plus the active key visible"
    );
}

#[test]
fn backwards_wall_clock_cannot_trim_the_just_revoked_key() {
    let (_tmp, directory) = new_directory();
    let user_id = seed_user(&directory, "u");
    let active = enroll(&directory, "u", 10_000, "active", 20_000);
    let legacy = seed_revoked_legacy_records(&directory, "u", 257);
    seed_revocation_audit_records(&directory, user_id, "u", &legacy);

    let oldest_before = directory
        .lookup_auth_key(&user_id, &legacy[0].kid)
        .expect("find oldest legacy revoke before trim")
        .expect("legacy revoked key");
    assert!(!oldest_before.is_active(), "legacy record is revoked");
    assert_eq!(oldest_before.revoked_at_ns, Some(100));
    let revoked = directory
        .revoke_auth_key("u", &active.kid, "actor", 1)
        .expect("revoke with a backwards clock");
    assert_eq!(revoked.key.revoked_at_ns, Some(357));
    assert_eq!(
        directory
            .lookup_auth_key(&user_id, &active.kid)
            .expect("new revoke survives trim")
            .and_then(|record| record.revoked_at_ns),
        Some(357)
    );
    assert_eq!(
        directory
            .list_auth_keys("u")
            .expect("list")
            .iter()
            .filter(|key| !key.is_active())
            .count(),
        MAX_REVOKED_AUTH_KEY_HISTORY_PER_USER
    );
    assert!(directory
        .lookup_auth_key(&user_id, &legacy[0].kid)
        .expect("oldest key lookup")
        .is_none());
}

#[test]
fn revoked_history_is_bounded_by_revocation_time_and_keeps_legacy_audits() {
    let (_tmp, directory) = new_directory();
    let user_id = seed_user(&directory, "u");
    let active = enroll(&directory, "u", 10_250, "active", 10_000);
    let legacy =
        seed_revoked_legacy_records(&directory, "u", MAX_REVOKED_AUTH_KEY_HISTORY_PER_USER + 3);
    seed_revocation_audit_records(&directory, user_id, "u", &legacy);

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
    assert_eq!(
        audit_len(&directory),
        legacy.len() + 1,
        "legacy revocation audit is separate from active enrollment"
    );
    assert!(directory
        .list_auth_key_audit_records()
        .expect("audit survives history eviction")
        .iter()
        .any(|entry| entry.action == AuthKeyAuditAction::EnrollAuthKey));

    let added = directory
        .enroll_auth_key(
            "u",
            AuthKeyAlgorithm::Ed25519,
            &keypair(20_253).public_bytes(),
            "new active",
            "actor",
            20_000,
        )
        .expect("enroll and trim legacy history");
    let listed = directory
        .list_auth_keys("u")
        .expect("list trimmed history after enrollment");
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
    assert_eq!(
        directory
            .list_auth_key_audit_records()
            .expect("legacy and new audit events remain")
            .len(),
        legacy.len() + 2
    );
}

#[test]
fn enrollment_can_trim_oldest_legacy_revocation_by_time() {
    let (_tmp, directory) = new_directory();
    let user_id = seed_user(&directory, "u");
    let legacy =
        seed_revoked_legacy_records(&directory, "u", MAX_REVOKED_AUTH_KEY_HISTORY_PER_USER + 1);
    seed_revocation_audit_records(&directory, user_id, "u", &legacy);
    let newest_legacy_kid = legacy[legacy.len() - 1].kid.clone();
    let oldest_legacy_kid = legacy[0].kid.clone();

    let new_active = directory
        .enroll_auth_key(
            "u",
            AuthKeyAlgorithm::Ed25519,
            &keypair(20_254).public_bytes(),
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
        MAX_REVOKED_AUTH_KEY_HISTORY_PER_USER + 2,
        "legacy revocation audit survives trimming and the new enrollment"
    );
    assert!(directory
        .list_auth_key_audit_records()
        .expect("oldest revocation audit survives trimming")
        .iter()
        .any(|entry| entry.kid.as_deref() == Some(oldest_legacy_kid.as_str())));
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
