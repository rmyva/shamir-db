//! Offline release-path tests: quarantine → release → audit trail,
//! idempotence and unknown-user failure.

use shamir_connect::common::crypto::StoredKey;
use shamir_connect::common::error::Error;
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::server::admin::UserDirectory;
use shamir_connect::server::user_record::UserRecord;
use zeroize::Zeroizing;

use crate::auth_keys::audit::AuthKeyAuditAction;
use crate::auth_keys::recovery::{release_restored_quarantine, QuarantineReleaseError};
use crate::user_directory::FjallUserDirectory;

fn user_record() -> UserRecord {
    UserRecord {
        salt: [7; 16],
        stored_key: StoredKey([8; 32]),
        server_key: Zeroizing::new([9; 32]),
        kdf_params: KdfParams::DEFAULT,
        tickets_invalid_before_ns: 0,
    }
}

fn new_verifier(_stored: &str) -> Result<UserRecord, QuarantineReleaseError> {
    Ok(UserRecord {
        salt: [1; 16],
        stored_key: StoredKey([2; 32]),
        server_key: Zeroizing::new([3; 32]),
        kdf_params: KdfParams::DEFAULT,
        tickets_invalid_before_ns: 0,
    })
}

fn quarantined_user(dir: &std::path::Path, name: &str, now: u64) {
    let directory = FjallUserDirectory::open(dir.join("users")).expect("open directory");
    directory
        .insert(name.to_string(), user_record())
        .expect("insert user");
    let quarantined = directory
        .quarantine_all_credentials("restore", now)
        .expect("quarantine");
    assert_eq!(quarantined, 1, "the single account must be quarantined");
    let metadata = directory
        .auth_credential_metadata(name)
        .expect("metadata")
        .expect("account credential metadata");
    assert!(metadata.credentials_quarantined);
    drop(directory);
}

#[test]
fn release_restores_login_surface_and_writes_audit() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    let now: u64 = 1_000;

    quarantined_user(dir.path(), "alice", now);

    let released = release_restored_quarantine(
        &dir.path().join("users"),
        "alice",
        "operator-1",
        now + 1,
        new_verifier,
    )
    .expect("release succeeds");
    assert!(released, "a quarantined account must be released");

    // Reopen: quarantine cleared and the audited release recorded.
    let directory = FjallUserDirectory::open(dir.path().join("users")).expect("reopen directory");
    let metadata = directory
        .auth_credential_metadata("alice")
        .expect("metadata")
        .expect("account credential metadata");
    assert!(!metadata.credentials_quarantined);
    assert!(
        directory
            .password_login_enabled("alice")
            .expect("enabled check"),
        "released account must be loggable again"
    );
    let record = directory.lookup_by_name("alice").expect("record");
    assert_eq!(
        record.stored_key.0, [2; 32],
        "the snapshot verifier is gone"
    );
    let audit = directory
        .list_auth_key_audit_records()
        .expect("audit records");
    assert!(
        audit.iter().any(
            |record| record.action == AuthKeyAuditAction::ReleaseQuarantine
                && record.actor == "operator-1"
        ),
        "release must be audited: {audit:?}"
    );
    drop(directory);

    // Idempotent: a second release is a no-op (`Ok(false)`).
    let second = release_restored_quarantine(
        &dir.path().join("users"),
        "alice",
        "operator-1",
        now + 2,
        |_| -> Result<UserRecord, QuarantineReleaseError> {
            panic!("no password is asked for an account that is not quarantined")
        },
    )
    .expect("second release succeeds");
    assert!(!second, "an already-released account must report Ok(false)");
}

#[test]
fn release_unknown_user_fails_with_directory_error() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    std::fs::create_dir_all(dir.path().join("users")).expect("users dir");
    let result = release_restored_quarantine(
        &dir.path().join("users"),
        "ghost",
        "operator-1",
        5,
        new_verifier,
    );
    assert!(
        matches!(result, Err(QuarantineReleaseError::Directory(_))),
        "unknown user must surface a directory error: {result:?}"
    );
}

#[test]
fn interrupted_release_leaves_the_account_quarantined() {
    let dir = tempfile::TempDir::new().expect("tempdir");
    quarantined_user(dir.path(), "alice", 1_000);

    let result = release_restored_quarantine(
        &dir.path().join("users"),
        "alice",
        "operator-1",
        1_001,
        |_| {
            Err(QuarantineReleaseError::Directory(Error::InvalidPassword(
                "interrupted",
            )))
        },
    );
    assert!(matches!(
        result,
        Err(QuarantineReleaseError::Directory(Error::InvalidPassword(_)))
    ));

    let directory = FjallUserDirectory::open(dir.path().join("users")).expect("reopen directory");
    let metadata = directory
        .auth_credential_metadata("alice")
        .expect("metadata")
        .expect("account credential metadata");
    assert!(metadata.credentials_quarantined);
    assert_eq!(metadata.credential_epoch, 1);
    assert!(directory.lookup_by_name("alice").is_none());
}

/// The name as an operator types it finds the account a login would use, and
/// an account from before names were stored in one form by its exact name.
#[test]
fn a_release_finds_the_account_under_its_stored_name() {
    for (stored, typed) in [("alice", "Alice"), ("Bob", "Bob")] {
        let dir = tempfile::TempDir::new().expect("tempdir");
        quarantined_user(dir.path(), stored, 1_000);

        let mut asked_for = None;
        let released = release_restored_quarantine(
            &dir.path().join("users"),
            typed,
            "operator-1",
            1_001,
            |name| {
                asked_for = Some(name.to_owned());
                new_verifier(name)
            },
        )
        .expect("release succeeds");
        assert!(released, "{typed}");
        assert_eq!(asked_for.as_deref(), Some(stored));
    }
}
