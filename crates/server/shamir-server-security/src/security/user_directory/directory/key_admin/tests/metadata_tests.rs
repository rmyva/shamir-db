//! Credential metadata: legacy (pre-field) record reads as old behavior,
//! password-login gating, quarantine lifecycle, and credential-epoch
//! advancement across every account-wide change.

use std::collections::BTreeSet;

use serde::Serialize;
use shamir_connect::common::crypto::StoredKey;
use shamir_connect::common::error::Error;
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::server::admin::{ActiveKeys, UserDirectory};
use shamir_connect::server::user_record::UserRecord;
use shamir_query_types::auth::auth_key::AuthKeyAlgorithm;
use zeroize::Zeroizing;

use crate::auth_keys::{AuthCredentialMetadata, AuthKeyAuditAction, AuthKeyRevokeError};
use crate::user_directory::record::{
    strict_decode_user, PersistedKdfParams, PersistedUser, USERS_KEYSPACE,
};
use crate::user_directory::FjallUserDirectory;

use super::support::{
    audit_len, enroll, keypair, new_directory, new_password, seed_user, user_record,
};

/// Old-shape persisted user lacking `credential_epoch`,
/// `password_login_disabled`, and `credentials_quarantined`.
#[derive(Serialize)]
struct LegacyUser {
    #[serde(with = "serde_bytes")]
    user_id: Vec<u8>,
    #[serde(with = "serde_bytes")]
    salt: Vec<u8>,
    #[serde(with = "serde_bytes")]
    stored_key: Vec<u8>,
    #[serde(with = "serde_bytes")]
    server_key: Vec<u8>,
    kdf_params: PersistedKdfParams,
    roles: Vec<String>,
    tickets_invalid_before_ns: u64,
}

fn new_verifier() -> UserRecord {
    UserRecord {
        salt: [1; 16],
        stored_key: StoredKey([2; 32]),
        server_key: Zeroizing::new([3; 32]),
        kdf_params: KdfParams::DEFAULT,
        tickets_invalid_before_ns: 0,
    }
}

fn legacy_metadata() -> AuthCredentialMetadata {
    AuthCredentialMetadata {
        credential_epoch: 0,
        password_login_disabled: false,
        credentials_quarantined: false,
        imported_disabled: false,
    }
}

#[test]
fn old_record_without_metadata_fields_reads_old_behavior() {
    let (tmp, directory) = new_directory();
    let user_id = seed_user(&directory, "legacy");

    // Overwrite the blob with an OLD-SHAPED record (no new fields).
    let reference = PersistedUser::from_record(user_id, &user_record(), Vec::new(), false, None);
    let legacy = LegacyUser {
        user_id: reference.user_id.clone(),
        salt: reference.salt.clone(),
        stored_key: reference.stored_key.clone(),
        server_key: reference.server_key.clone(),
        kdf_params: PersistedKdfParams::from(&user_record().kdf_params),
        roles: reference.roles.clone(),
        tickets_invalid_before_ns: reference.tickets_invalid_before_ns,
    };
    let bytes = rmp_serde::to_vec_named(&legacy).expect("encode legacy record");
    // Through the OPEN directory's own keyspace: no second fjall handle.
    directory
        .users
        .insert("legacy".as_bytes(), bytes.as_slice())
        .expect("insert legacy blob");
    directory
        .db
        .persist(fjall::PersistMode::SyncAll)
        .expect("persist legacy blob");
    drop(directory);

    let directory = FjallUserDirectory::open(tmp.path()).expect("reopen");
    assert_eq!(
        directory
            .auth_credential_metadata("legacy")
            .expect("metadata"),
        Some(legacy_metadata())
    );
    assert!(
        directory
            .password_login_enabled("legacy")
            .expect("password_login_enabled"),
        "legacy record must read as password-enabled"
    );
    assert!(directory.lookup_by_name("legacy").is_some());
    let state = directory.state_by_user_id(&user_id).expect("state");
    assert_eq!(state.credential_epoch, 0);
    assert!(!state.password_login_disabled);
    assert!(!state.credentials_quarantined);
    assert!(!state.disabled);
    let listed = directory.list_all().expect("list_all");
    assert!(listed.iter().any(|(_, s)| s.username == "legacy"));
}

#[test]
fn disable_password_login_blocks_password_auth_and_advances_epoch() {
    let (_tmp, directory) = new_directory();
    let user_id = seed_user(&directory, "u");
    enroll(&directory, "u", 1, "key", 100);

    let metadata = directory
        .auth_credential_metadata("u")
        .expect("metadata")
        .expect("present");
    assert_eq!(metadata.credential_epoch, 0);
    assert!(!metadata.password_login_disabled);
    assert!(directory.lookup_by_name("u").is_some());

    assert!(
        directory
            .set_password_login_disabled("u", true, "u", 50)
            .expect("disable"),
        "first disable must change"
    );
    let metadata = directory
        .auth_credential_metadata("u")
        .expect("metadata")
        .expect("present");
    assert_eq!(metadata.credential_epoch, 1);
    assert!(metadata.password_login_disabled);
    assert!(
        !directory
            .password_login_enabled("u")
            .expect("password_login_enabled"),
        "password login must read disabled"
    );
    assert!(directory.lookup_by_name("u").is_none());
    assert_eq!(directory.floor_if_present(&user_id), Some(50));
    let audit = directory.list_auth_key_audit_records().expect("audit");
    assert_eq!(audit.len(), 2);
    assert_eq!(audit[1].action, AuthKeyAuditAction::DisablePasswordLogin);

    assert!(
        !directory
            .set_password_login_disabled("u", true, "u", 55)
            .expect("idempotent disable"),
        "retry must be a no-op"
    );
    let metadata = directory
        .auth_credential_metadata("u")
        .expect("metadata")
        .expect("present");
    assert_eq!(metadata.credential_epoch, 1);
    assert_eq!(audit_len(&directory), 2);

    assert!(
        directory
            .set_password_login_disabled("u", false, "u", 60)
            .expect("enable"),
        "re-enable must change"
    );
    let metadata = directory
        .auth_credential_metadata("u")
        .expect("metadata")
        .expect("present");
    assert_eq!(metadata.credential_epoch, 2);
    assert!(directory.lookup_by_name("u").is_some());
    assert_eq!(directory.floor_if_present(&user_id), Some(60));
    let audit = directory.list_auth_key_audit_records().expect("audit");
    assert_eq!(audit.len(), 3);
    assert_eq!(audit[2].action, AuthKeyAuditAction::EnablePasswordLogin);
}

#[test]
fn disable_password_login_requires_active_key() {
    let (_tmp, directory) = new_directory();
    seed_user(&directory, "u");
    assert!(matches!(
        directory.set_password_login_disabled("u", true, "u", 50),
        Err(Error::InvalidInput(_))
    ));
    let metadata = directory
        .auth_credential_metadata("u")
        .expect("metadata")
        .expect("present");
    assert_eq!(metadata.credential_epoch, 0);
    assert!(!metadata.password_login_disabled);
    assert!(
        directory
            .password_login_enabled("u")
            .expect("password_login_enabled"),
        "refused disable must leave password login usable"
    );
    assert_eq!(audit_len(&directory), 0);
}

#[test]
fn superuser_recovery_audits_revoked_ids() {
    let (_tmp, directory) = new_directory();
    seed_user(&directory, "root");
    directory
        .set_superuser("root", true, 10)
        .expect("superuser");
    let first = enroll(&directory, "root", 1, "first", 100);
    let second = enroll(&directory, "root", 2, "second", 100);

    let revoked = directory
        .reset_superuser_access("root", &new_verifier(), "operator", 500)
        .expect("recover");
    assert_eq!(revoked, 2);
    let audit = directory.list_auth_key_audit_records().expect("audit");
    let last = audit.last().expect("recovery record");
    assert_eq!(last.action, AuthKeyAuditAction::RecoverSuperuser);
    assert_eq!(last.revoked_keys, Some(2));
    let actual: std::collections::BTreeSet<_> = last
        .revoked_kids
        .clone()
        .expect("recovery key IDs")
        .into_iter()
        .collect();
    let expected = BTreeSet::from([first.kid, second.kid]);
    assert_eq!(actual, expected);
}

#[test]
fn restore_quarantine_blocks_until_audited_release() {
    let (_tmp, directory) = new_directory();
    let alice_id = seed_user(&directory, "alice");
    let bob_id = seed_user(&directory, "bob");
    let alice_key = enroll(&directory, "alice", 1, "key", 100);
    let bob_key = enroll(&directory, "bob", 2, "key", 100);

    assert_eq!(
        directory
            .quarantine_all_credentials("restore", 300)
            .expect("quarantine all"),
        2
    );
    for name in ["alice", "bob"] {
        let metadata = directory
            .auth_credential_metadata(name)
            .expect("metadata")
            .expect("present");
        assert!(
            metadata.credentials_quarantined,
            "{name} must be quarantined"
        );
        assert_eq!(metadata.credential_epoch, 1);
        assert!(
            !directory
                .password_login_enabled(name)
                .expect("password_login_enabled"),
            "{name} password login must read disabled"
        );
    }
    assert_eq!(directory.floor_if_present(&alice_id), Some(300));
    assert_eq!(directory.floor_if_present(&bob_id), Some(300));
    assert!(directory.lookup_by_name("alice").is_none());
    assert!(directory.lookup_by_name("bob").is_none());
    assert_eq!(audit_len(&directory), 4);
    let quarantine_audits: Vec<_> = directory
        .list_auth_key_audit_records()
        .expect("quarantine audits")
        .into_iter()
        .filter(|entry| entry.action == AuthKeyAuditAction::QuarantineCredentials)
        .collect();
    assert_eq!(quarantine_audits.len(), 2);
    assert!(quarantine_audits.iter().any(|entry| {
        entry.target_username == "alice"
            && entry.revoked_keys == Some(1)
            && entry.revoked_kids == Some(vec![alice_key.kid.clone()])
    }));
    assert!(quarantine_audits.iter().any(|entry| {
        entry.target_username == "bob"
            && entry.revoked_keys == Some(1)
            && entry.revoked_kids == Some(vec![bob_key.kid.clone()])
    }));

    assert_eq!(
        directory
            .quarantine_all_credentials("restore", 400)
            .expect("idempotent quarantine"),
        0,
        "already-quarantined directory must write nothing"
    );
    for name in ["alice", "bob"] {
        let metadata = directory
            .auth_credential_metadata(name)
            .expect("metadata")
            .expect("present");
        assert_eq!(metadata.credential_epoch, 1);
    }
    assert_eq!(audit_len(&directory), 4);

    // Quarantined accounts refuse key enrollment AND revocation.
    assert!(matches!(
        directory.enroll_auth_key(
            "alice",
            AuthKeyAlgorithm::Ed25519,
            &keypair(3).public_bytes(),
            "key",
            "alice",
            450,
        ),
        Err(Error::InvalidInput(_))
    ));
    let alice_kid = directory.list_auth_keys("alice").expect("list")[0]
        .kid
        .clone();
    assert!(matches!(
        directory.revoke_auth_key("alice", &alice_kid, "alice", 450),
        Err(AuthKeyRevokeError::Directory(Error::InvalidInput(_)))
    ));
    assert_eq!(audit_len(&directory), 4);

    assert!(
        directory
            .release_credential_quarantine("alice", &new_verifier(), "operator", 500)
            .expect("release alice"),
        "release must change"
    );
    let metadata = directory
        .auth_credential_metadata("alice")
        .expect("metadata")
        .expect("present");
    assert!(!metadata.credentials_quarantined);
    assert_eq!(metadata.credential_epoch, 2);
    assert_eq!(directory.floor_if_present(&alice_id), Some(500));
    let bob_metadata = directory
        .auth_credential_metadata("bob")
        .expect("metadata")
        .expect("present");
    assert!(bob_metadata.credentials_quarantined);
    let audit = directory.list_auth_key_audit_records().expect("audit");
    assert_eq!(audit.len(), 5);
    assert_eq!(audit[4].action, AuthKeyAuditAction::ReleaseQuarantine);
    assert_eq!(audit[4].revoked_keys, Some(0));
    assert_eq!(audit[4].revoked_kids, Some(Vec::new()));
    assert_eq!(audit[2].revoked_kids, Some(vec![alice_key.kid.clone()]));
    assert_eq!(audit[3].revoked_kids, Some(vec![bob_key.kid.clone()]));

    for entry in audit
        .iter()
        .filter(|entry| entry.action == AuthKeyAuditAction::QuarantineCredentials)
    {
        let stored = directory
            .list_auth_keys(&entry.target_username)
            .expect("key list");
        let expected_ids: std::collections::BTreeSet<_> = stored
            .iter()
            .filter(|key| !key.is_active())
            .map(|key| key.kid.clone())
            .collect();
        let recorded_ids: std::collections::BTreeSet<_> = entry
            .revoked_kids
            .clone()
            .expect("quarantine key ids")
            .into_iter()
            .collect();
        assert_eq!(recorded_ids, expected_ids);
    }

    assert!(
        !directory
            .release_credential_quarantine("alice", &new_verifier(), "operator", 550)
            .expect("idempotent release"),
        "retry release must be a no-op"
    );
    assert_eq!(audit_len(&directory), 5);

    // Released alice is usable again; quarantined bob is not.
    assert!(directory.lookup_by_name("alice").is_some());
    let outcome = directory
        .enroll_auth_key(
            "alice",
            AuthKeyAlgorithm::Ed25519,
            &keypair(4).public_bytes(),
            "key",
            "alice",
            600,
        )
        .expect("enroll after release");
    assert!(outcome.created);
    assert!(directory.lookup_by_name("bob").is_none());
    assert!(matches!(
        directory.enroll_auth_key(
            "bob",
            AuthKeyAlgorithm::Ed25519,
            &keypair(5).public_bytes(),
            "key",
            "bob",
            600,
        ),
        Err(Error::InvalidInput(_))
    ));
}

#[test]
fn account_wide_changes_advance_credential_epoch() {
    let (_tmp, directory) = new_directory();
    seed_user(&directory, "u");
    let epoch = |d: &FjallUserDirectory| -> u64 {
        d.auth_credential_metadata("u")
            .expect("metadata")
            .expect("present")
            .credential_epoch
    };
    assert_eq!(epoch(&directory), 0);

    assert!(
        directory
            .update_roles("u", vec!["reader".to_string()], 10)
            .expect("update_roles"),
        "role change must be a real change"
    );
    assert_eq!(epoch(&directory), 1);
    assert_eq!(
        directory.floor_if_present(&epoch_user_id(&directory, "u")),
        Some(10)
    );
    assert!(
        !directory
            .update_roles("u", vec!["reader".to_string()], 5)
            .expect("idempotent update_roles"),
        "same roles at an older timestamp must be a no-op"
    );
    assert_eq!(epoch(&directory), 1);

    assert!(
        directory
            .update_credentials("u", new_password(), ActiveKeys::Keep, 20)
            .expect("update_credentials"),
        "credential change must be a real change"
    );
    assert_eq!(epoch(&directory), 2);
    assert!(
        directory
            .set_superuser("u", true, 30)
            .expect("set_superuser"),
        "superuser grant must be a real change"
    );
    assert_eq!(epoch(&directory), 3);
    assert!(
        directory
            .set_replicator("u", true, 40)
            .expect("set_replicator"),
        "replicator grant must be a real change"
    );
    assert_eq!(epoch(&directory), 4);
    assert!(
        directory.grant_role("u", "writer", 50).expect("grant_role"),
        "grant must be a real change"
    );
    assert_eq!(epoch(&directory), 5);
    assert!(
        !directory
            .grant_role("u", "writer", 55)
            .expect("idempotent grant"),
        "duplicate grant must be a no-op"
    );
    assert_eq!(epoch(&directory), 5);
    assert!(
        directory
            .revoke_role("u", "writer", 60)
            .expect("revoke_role"),
        "revoke must be a real change"
    );
    assert_eq!(epoch(&directory), 6);
    assert!(
        !directory
            .revoke_role("u", "writer", 65)
            .expect("idempotent revoke"),
        "duplicate revoke must be a no-op"
    );
    assert_eq!(epoch(&directory), 6);
}

fn epoch_user_id(directory: &FjallUserDirectory, username: &str) -> [u8; 16] {
    directory
        .user_id(username)
        .expect("user_id for seeded user")
}

/// The one key of `name` is listed active and carries the account's epoch,
/// i.e. it can still log in.
fn assert_key_usable(directory: &FjallUserDirectory, name: &str, after: &str) {
    let epoch = directory
        .auth_credential_metadata(name)
        .expect("metadata")
        .expect("present")
        .credential_epoch;
    let keys = directory.list_auth_keys(name).expect("list");
    assert!(keys[0].is_active(), "key revoked by {after}");
    assert_eq!(keys[0].credential_version, epoch, "key dead after {after}");
}

#[test]
fn keys_survive_ordinary_account_changes() {
    let (_tmp, directory) = new_directory();
    seed_user(&directory, "u");
    enroll(&directory, "u", 1, "key", 1);

    directory
        .update_credentials("u", new_password(), ActiveKeys::Keep, 10)
        .expect("password change");
    assert_key_usable(&directory, "u", "a password change");
    directory
        .update_roles("u", vec!["reader".to_string()], 20)
        .expect("update_roles");
    assert_key_usable(&directory, "u", "update_roles");
    directory.grant_role("u", "writer", 30).expect("grant_role");
    assert_key_usable(&directory, "u", "grant_role");
    directory
        .revoke_role("u", "writer", 40)
        .expect("revoke_role");
    assert_key_usable(&directory, "u", "revoke_role");
    directory
        .set_superuser("u", true, 50)
        .expect("set_superuser");
    assert_key_usable(&directory, "u", "set_superuser");
    directory
        .set_replicator("u", true, 60)
        .expect("set_replicator");
    assert_key_usable(&directory, "u", "set_replicator");
    directory
        .set_password_login_disabled("u", true, "u", 70)
        .expect("disable password login");
    assert_key_usable(&directory, "u", "disabling password login");
    directory
        .set_password_login_disabled("u", false, "u", 80)
        .expect("enable password login");
    assert_key_usable(&directory, "u", "enabling password login");
}

#[test]
fn replacing_the_verifier_moves_neither_epoch_nor_floor() {
    let (_tmp, directory) = new_directory();
    let user_id = seed_user(&directory, "u");
    enroll(&directory, "u", 1, "key", 1);

    directory
        .replace_verifier("u", &new_verifier())
        .expect("replace verifier");

    let state = directory.state_by_user_id(&user_id).expect("state");
    assert_eq!(state.credential_epoch, 0);
    assert_eq!(state.tickets_invalid_before_ns, 0);
    assert_eq!(directory.floor_if_present(&user_id), Some(0));
    let record = directory.lookup_by_name("u").expect("record");
    assert_eq!(record.salt, [1; 16]);
    assert_eq!(record.stored_key.0, [2; 32]);
    assert_key_usable(&directory, "u", "a verifier replacement");
}

#[test]
fn quarantine_revokes_keys_and_release_keeps_them_revoked() {
    let (_tmp, directory) = new_directory();
    seed_user(&directory, "u");
    for seed in 1..=8u64 {
        enroll(&directory, "u", seed, "key", 1);
    }
    directory
        .quarantine_all_credentials("restore", 10)
        .expect("quarantine");
    let keys = directory.list_auth_keys("u").expect("list");
    let revoked_at: BTreeSet<_> = keys.iter().filter_map(|key| key.revoked_at_ns).collect();
    assert_eq!(revoked_at.len(), 8);
    assert!(revoked_at.iter().all(|at| *at >= 10));

    directory
        .release_credential_quarantine("u", &new_verifier(), "operator", 20)
        .expect("release");
    let keys = directory.list_auth_keys("u").expect("list");
    assert_eq!(keys.len(), 8);
    assert!(keys.iter().all(|key| !key.is_active()));
    assert_eq!(
        keys.iter()
            .filter_map(|key| key.revoked_at_ns)
            .collect::<BTreeSet<_>>(),
        revoked_at,
        "release keeps the existing revocation times intact"
    );
    // Revoked keys do not count against the cap of eight.
    enroll(&directory, "u", 9, "again", 30);
}

#[test]
fn release_revokes_keys_an_earlier_quarantine_left_active() {
    let (tmp, directory) = new_directory();
    seed_user(&directory, "u");
    enroll(&directory, "u", 1, "key", 1);
    drop(directory);

    // A quarantine written without revoking the keys.
    {
        let db = fjall::Database::builder(tmp.path())
            .open()
            .expect("open raw db");
        let users = db
            .keyspace(USERS_KEYSPACE, fjall::KeyspaceCreateOptions::default)
            .expect("users keyspace");
        let blob = users.get(b"u".as_slice()).expect("get").expect("present");
        let mut user = strict_decode_user(blob.as_ref()).expect("decode");
        user.credentials_quarantined = true;
        user.credential_epoch += 1;
        let bytes = rmp_serde::to_vec_named(&user).expect("encode");
        users
            .insert(b"u".as_slice(), bytes.as_slice())
            .expect("insert");
        db.persist(fjall::PersistMode::SyncAll).expect("persist");
    }

    let directory = FjallUserDirectory::open(tmp.path()).expect("reopen");
    directory
        .release_credential_quarantine("u", &new_verifier(), "operator", 20)
        .expect("release");
    let keys = directory.list_auth_keys("u").expect("list");
    assert_eq!(keys[0].revoked_at_ns, Some(20));
}

#[test]
fn release_gives_a_key_only_account_a_password() {
    let (_tmp, directory) = new_directory();
    seed_user(&directory, "u");
    enroll(&directory, "u", 1, "key", 1);
    directory
        .set_password_login_disabled("u", true, "u", 5)
        .expect("disable password login");
    directory
        .quarantine_all_credentials("restore", 10)
        .expect("quarantine");

    assert!(directory
        .release_credential_quarantine("u", &new_verifier(), "operator", 20)
        .expect("release"));

    assert!(directory.password_login_enabled("u").expect("enabled"));
    let record = directory.lookup_by_name("u").expect("password login works");
    assert_eq!(record.salt, [1; 16]);
    assert_eq!(record.stored_key.0, [2; 32]);
    assert_eq!(record.server_key.as_slice(), &[3; 32]);
}
