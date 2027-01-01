//! Shared fixtures for the key-admin directory tests: a fixed SCRAM
//! `UserRecord` (same shape as `floor_tests`), a temp-dir-backed directory,
//! deterministic Ed25519 keypairs, and enrollment/audit shortcuts.

use fjall::PersistMode;
use shamir_connect::common::crypto::{Ed25519Keypair, StoredKey};
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::server::admin::UserDirectory;
use shamir_connect::server::changepw::ChangePwApply;
use shamir_connect::server::user_record::UserRecord;
use shamir_query_types::auth::auth_key::AuthKeyAlgorithm;
use tempfile::TempDir;
use zeroize::Zeroizing;

use crate::auth_keys::audit::AuthKeyAuditTarget;
use crate::auth_keys::{AuthKeyAuditAction, AuthKeyAuditRecord, AuthKeyRecord};
use crate::user_directory::FjallUserDirectory;

pub(crate) fn user_record() -> UserRecord {
    UserRecord {
        salt: [7; 16],
        stored_key: StoredKey([8; 32]),
        server_key: Zeroizing::new([9; 32]),
        kdf_params: KdfParams::DEFAULT,
        tickets_invalid_before_ns: 0,
    }
}

/// New credential material of a password change.
pub(crate) fn new_password() -> ChangePwApply {
    ChangePwApply {
        salt: [1; 16],
        stored_key: StoredKey([2; 32]),
        server_key: Zeroizing::new([3; 32]),
        kdf_params: KdfParams::DEFAULT,
    }
}

pub(crate) fn new_directory() -> (TempDir, FjallUserDirectory) {
    let dir = TempDir::new().expect("tempdir");
    let directory = FjallUserDirectory::open(dir.path()).expect("open directory");
    (dir, directory)
}

pub(crate) fn seed_user(directory: &FjallUserDirectory, name: &str) -> [u8; 16] {
    directory
        .insert(name.to_string(), user_record())
        .expect("insert user")
}

pub(crate) fn keypair(seed: u64) -> Ed25519Keypair {
    let mut seed_bytes = [0u8; 32];
    seed_bytes[..8].copy_from_slice(&seed.to_le_bytes());
    Ed25519Keypair::from_seed(&seed_bytes)
}

pub(crate) fn enroll(
    directory: &FjallUserDirectory,
    username: &str,
    seed: u64,
    label: &str,
    now: u64,
) -> AuthKeyRecord {
    let outcome = directory
        .enroll_auth_key(
            username,
            AuthKeyAlgorithm::Ed25519,
            &keypair(seed).public_bytes(),
            label,
            "test-actor",
            now,
        )
        .expect("enroll auth key");
    assert!(outcome.created, "expected fresh enrollment");
    outcome.key
}

pub(crate) fn audit_len(directory: &FjallUserDirectory) -> usize {
    directory
        .list_auth_key_audit_records()
        .expect("list audit records")
        .len()
}

pub(crate) fn seed_revoked_legacy_records(
    directory: &FjallUserDirectory,
    username: &str,
    count: usize,
) -> Vec<AuthKeyRecord> {
    let user_id = directory.user_id(username).expect("user id");
    let mut records = Vec::with_capacity(count);
    let mut batch = directory.db.batch();
    let mut seen_fingerprints = std::collections::BTreeSet::new();
    for index in 0..count {
        let seed = u64::try_from(index).expect("test fixture seed fits in u64");
        let public_key = keypair(seed).public_bytes();
        let fingerprint =
            crate::auth_keys::record::auth_key_fingerprint(AuthKeyAlgorithm::Ed25519, &public_key)
                .expect("fingerprint");
        assert!(
            seen_fingerprints.insert(fingerprint.clone()),
            "test fixture produced duplicate public keys"
        );
        let record = AuthKeyRecord {
            record_version: crate::auth_keys::record::AUTH_KEY_RECORD_VERSION,
            kid: format!("legacy-{index:04}"),
            algorithm: AuthKeyAlgorithm::Ed25519,
            fingerprint,
            public_key: public_key.to_vec(),
            label: "legacy".to_string(),
            created_at_ns: u64::try_from(count - index).expect("test fixture time fits in u64"),
            last_used_at_ns: None,
            revoked_at_ns: Some(u64::try_from(index).expect("test fixture time fits in u64") + 100),
            credential_version: 0,
        };
        let key = crate::auth_keys::record::encode_auth_key_key(&user_id, &record.kid);
        let value = crate::auth_keys::record::encode_auth_key(&record).expect("encode key");
        batch.insert(&directory.auth_keys, key.as_slice(), value.as_slice());
        records.push(record);
    }
    batch.commit().expect("commit legacy keys");
    directory
        .db
        .persist(PersistMode::SyncAll)
        .expect("persist legacy keys");
    records
}

pub(crate) fn seed_legacy_active_records(
    directory: &FjallUserDirectory,
    username: &str,
    count: usize,
) -> Vec<AuthKeyRecord> {
    let user_id = directory.user_id(username).expect("user id");
    let mut records = seed_revoked_legacy_records(directory, username, count);
    let mut batch = directory.db.batch();
    for record in &mut records {
        record.revoked_at_ns = None;
        let key = crate::auth_keys::record::encode_auth_key_key(&user_id, &record.kid);
        let value = crate::auth_keys::record::encode_auth_key(record).expect("encode active key");
        batch.insert(&directory.auth_keys, key.as_slice(), value.as_slice());
    }
    batch.commit().expect("commit legacy active keys");
    directory
        .db
        .persist(PersistMode::SyncAll)
        .expect("persist legacy active keys");
    records
}

pub(crate) fn seed_revocation_audit_records(
    directory: &FjallUserDirectory,
    user_id: [u8; 16],
    username: &str,
    records: &[AuthKeyRecord],
) {
    let mut batch = directory.db.batch();
    for key in records {
        let audit = AuthKeyAuditRecord::ok(
            directory.next_audit_seq(),
            key.revoked_at_ns.expect("legacy fixture is revoked"),
            "legacy-actor",
            AuthKeyAuditAction::RevokeAuthKey,
            AuthKeyAuditTarget { user_id, username },
            Some((&key.kid, &key.fingerprint)),
        );
        directory
            .stage_audit(&mut batch, &audit)
            .expect("stage audit");
    }
    directory
        .commit_batch(batch)
        .expect("persist audit history");
}
