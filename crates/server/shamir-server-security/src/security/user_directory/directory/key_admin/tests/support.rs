//! Shared fixtures for the key-admin directory tests: a fixed SCRAM
//! `UserRecord` (same shape as `floor_tests`), a temp-dir-backed directory,
//! deterministic Ed25519 keypairs, and enrollment/audit shortcuts.

use shamir_connect::common::crypto::{Ed25519Keypair, StoredKey};
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::server::admin::UserDirectory;
use shamir_connect::server::changepw::ChangePwApply;
use shamir_connect::server::user_record::UserRecord;
use shamir_query_types::auth::auth_key::AuthKeyAlgorithm;
use tempfile::TempDir;
use zeroize::Zeroizing;

use crate::auth_keys::AuthKeyRecord;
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

pub(crate) fn keypair(seed: u8) -> Ed25519Keypair {
    Ed25519Keypair::from_seed(&[seed; 32])
}

pub(crate) fn enroll(
    directory: &FjallUserDirectory,
    username: &str,
    seed: u8,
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
