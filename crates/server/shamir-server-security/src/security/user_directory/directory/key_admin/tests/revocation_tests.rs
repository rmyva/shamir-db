//! Revocation behavior: durable revoke + audit, idempotent retry, unknown
//! key refusal, and the last-usable-recovery-credential guard.

use std::collections::BTreeSet;

use shamir_connect::common::error::Error;
use shamir_connect::server::admin::{ActiveKeys, UserDirectory};
use shamir_query_types::auth::auth_key::AuthKeyAlgorithm;

use crate::auth_keys::{AuthKeyAuditAction, AuthKeyRevokeError};

use super::support::{audit_len, enroll, new_directory, new_password, seed_user};

#[test]
fn revoke_marks_key_revoked_and_audits_once() {
    let (_tmp, directory) = new_directory();
    let user_id = seed_user(&directory, "u");
    let record = enroll(&directory, "u", 4, "key", 100);

    let outcome = directory
        .revoke_auth_key("u", &record.kid, "alice", 200)
        .expect("revoke");
    assert!(outcome.revoked);
    assert_eq!(outcome.key.revoked_at_ns, Some(200));

    let listed = directory.list_auth_keys("u").expect("list");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].revoked_at_ns, Some(200));
    let lookup = directory
        .lookup_auth_key(&user_id, &record.kid)
        .expect("lookup")
        .expect("still stored");
    assert_eq!(lookup.revoked_at_ns, Some(200));

    let audit = directory.list_auth_key_audit_records().expect("audit");
    assert_eq!(audit.len(), 2);
    assert_eq!(audit[1].action, AuthKeyAuditAction::RevokeAuthKey);
    assert_eq!(audit[1].kid, Some(record.kid.clone()));
    assert_eq!(audit[1].fingerprint, Some(record.fingerprint.clone()));

    let retry = directory
        .revoke_auth_key("u", &record.kid, "alice", 300)
        .expect("retry revoke");
    assert!(!retry.revoked);
    assert_eq!(retry.key.revoked_at_ns, Some(200));
    assert_eq!(audit_len(&directory), 2);
}

#[test]
fn revoke_unknown_key_is_refused() {
    let (_tmp, directory) = new_directory();
    seed_user(&directory, "u");
    let record = enroll(&directory, "u", 5, "key", 100);

    assert!(matches!(
        directory.revoke_auth_key("u", "k-deadbeefdeadbeefdeadbeefdeadbeef", "alice", 200),
        Err(AuthKeyRevokeError::Directory(Error::InvalidInput(_)))
    ));
    let listed = directory.list_auth_keys("u").expect("list");
    assert_eq!(listed.len(), 1);
    assert!(listed[0].is_active());
    assert_eq!(audit_len(&directory), 1);

    assert!(matches!(
        directory.revoke_auth_key("ghost", &record.kid, "alice", 200),
        Err(AuthKeyRevokeError::Directory(Error::UserNotFound))
    ));
}

#[test]
fn revoke_refuses_last_usable_recovery_credential() {
    let (_tmp, directory) = new_directory();
    let _user_id = seed_user(&directory, "u");
    let a = enroll(&directory, "u", 6, "a", 100);
    assert!(
        directory
            .set_password_login_disabled("u", true, "u", 10)
            .expect("disable password login"),
        "first disable must change"
    );
    assert_eq!(audit_len(&directory), 2);

    assert!(matches!(
        directory.revoke_auth_key("u", &a.kid, "u", 300),
        Err(AuthKeyRevokeError::LastRecoveryCredential)
    ));
    let listed = directory.list_auth_keys("u").expect("list");
    assert_eq!(listed.len(), 1);
    assert!(listed[0].is_active());

    let b = enroll(&directory, "u", 7, "b", 400);
    let revoked = directory
        .revoke_auth_key("u", &a.kid, "u", 500)
        .expect("revoke a");
    assert!(revoked.revoked);
    assert_eq!(revoked.key.revoked_at_ns, Some(500));
    assert!(matches!(
        directory.revoke_auth_key("u", &b.kid, "u", 600),
        Err(AuthKeyRevokeError::LastRecoveryCredential)
    ));
    let listed = directory.list_auth_keys("u").expect("list");
    assert_eq!(listed.iter().filter(|k| k.is_active()).count(), 1);

    assert!(
        directory
            .set_password_login_disabled("u", false, "u", 20)
            .expect("enable password login"),
        "re-enable must change"
    );
    let revoked = directory
        .revoke_auth_key("u", &b.kid, "u", 700)
        .expect("revoke b");
    assert!(revoked.revoked);
    let listed = directory.list_auth_keys("u").expect("list");
    assert_eq!(listed.iter().filter(|k| k.is_active()).count(), 0);
    assert!(directory.lookup_by_name("u").is_some());
}

#[test]
fn revoke_allows_last_key_when_password_login_usable() {
    let (_tmp, directory) = new_directory();
    seed_user(&directory, "u");
    let record = enroll(&directory, "u", 8, "key", 100);
    let revoked = directory
        .revoke_auth_key("u", &record.kid, "alice", 200)
        .expect("revoke last key with password usable");
    assert!(revoked.revoked);
    assert!(directory.lookup_by_name("u").is_some());
}

#[test]
fn storage_error_after_commit_keeps_the_audit_record() {
    let (_tmp, directory) = new_directory();
    seed_user(&directory, "u");
    let a = enroll(&directory, "u", 1, "a", 100);
    let b = enroll(&directory, "u", 2, "b", 100);

    directory.inject_persist_fault(true);
    let error = directory
        .revoke_auth_key("u", &a.kid, "u", 200)
        .expect_err("the fsync fails");
    assert!(error.may_have_committed());
    directory.inject_persist_fault(false);
    directory
        .revoke_auth_key("u", &b.kid, "u", 300)
        .expect("revoke b");

    let audit = directory.list_auth_key_audit_records().expect("audit");
    assert_eq!(audit.len(), 4, "the record of the failed call survives");
    assert_eq!(audit[2].kid, Some(a.kid));
    assert_eq!(audit[3].kid, Some(b.kid));
    assert!(!AuthKeyRevokeError::LastRecoveryCredential.may_have_committed());
}

#[test]
fn backward_clock_bulk_revocation_has_a_strictly_monotone_timestamp_run() {
    let (_tmp, directory) = new_directory();
    seed_user(&directory, "bulk");
    let first = enroll(&directory, "bulk", 1, "one", 100);
    let second = enroll(&directory, "bulk", 2, "two", 100);
    let third = enroll(&directory, "bulk", 3, "three", 100);
    directory
        .revoke_auth_key("bulk", &first.kid, "actor", 900)
        .expect("initial revoke");
    directory
        .update_credentials("bulk", new_password(), ActiveKeys::Revoke, 1)
        .expect("bulk revoke with backwards clock");

    let expected: BTreeSet<_> = BTreeSet::from([second.kid.clone(), third.kid.clone()]);
    let audit = directory.list_auth_key_audit_records().expect("audit");
    let bulk = audit.last().expect("bulk audit");
    assert_eq!(bulk.revoked_keys, Some(2));
    let actual: BTreeSet<_> = bulk
        .revoked_kids
        .clone()
        .expect("bulk revoked ids")
        .into_iter()
        .collect();
    assert_eq!(
        actual, expected,
        "bulk revoked ids and count are stored in the same audit entry"
    );
    assert_eq!(
        bulk.revoked_keys,
        Some(u64::try_from(actual.len()).expect("ID set count"))
    );
    let records = directory.list_auth_keys("bulk").expect("list");
    let timestamps: BTreeSet<_> = [second.kid.as_str(), third.kid.as_str()]
        .into_iter()
        .map(|kid| {
            records
                .iter()
                .find(|record| record.kid == kid)
                .and_then(|record| record.revoked_at_ns)
                .expect("bulk-revoked timestamp")
        })
        .collect();
    assert_eq!(timestamps, BTreeSet::from([901, 902]));
    assert_eq!(
        records
            .iter()
            .find(|record| record.kid == first.kid)
            .and_then(|record| record.revoked_at_ns),
        Some(900)
    );
}

#[test]
fn account_wide_password_change_audits_revoked_ids_and_count() {
    let (_tmp, directory) = new_directory();
    seed_user(&directory, "u");
    let gone = enroll(&directory, "u", 1, "a", 100);
    let b = enroll(&directory, "u", 2, "b", 100);
    let c = enroll(&directory, "u", 3, "c", 100);
    directory
        .revoke_auth_key("u", &gone.kid, "u", 150)
        .expect("revoke one before the change");

    directory
        .update_credentials("u", new_password(), ActiveKeys::Keep, 200)
        .expect("change keeping the keys");
    let kept = directory.list_auth_keys("u").expect("list");
    assert_eq!(kept.iter().filter(|key| key.is_active()).count(), 2);
    assert!(kept
        .iter()
        .filter(|key| key.is_active())
        .all(|key| key.credential_version == 1));

    directory
        .update_credentials("u", new_password(), ActiveKeys::Revoke, 300)
        .expect("change revoking the keys");
    let revoked = directory.list_auth_keys("u").expect("list");
    assert!(revoked.iter().all(|key| !key.is_active()));
    let revoked_ids: BTreeSet<_> = revoked.iter().map(|key| key.kid.as_str()).collect();
    assert_eq!(
        revoked_ids,
        [gone.kid.as_str(), b.kid.as_str(), c.kid.as_str()]
            .into_iter()
            .collect()
    );
    let revoked_audit = directory.list_auth_key_audit_records().expect("audit");
    assert_eq!(revoked_audit[5].revoked_keys, Some(2));
    let account_ids: BTreeSet<_> = revoked_audit[5]
        .revoked_kids
        .clone()
        .expect("every password-revoked id is audited")
        .into_iter()
        .collect();
    assert_eq!(
        account_ids,
        BTreeSet::from([b.kid.clone(), c.kid.clone()]),
        "the count and every revoked identifier are persisted together"
    );
    let at = |kid: &str| {
        revoked
            .iter()
            .find(|key| key.kid == kid)
            .and_then(|key| key.revoked_at_ns)
    };
    assert_eq!(
        at(&gone.kid),
        Some(150),
        "an earlier revocation is untouched"
    );

    let audit = directory.list_auth_key_audit_records().expect("audit");
    let expected_account_ids: BTreeSet<_> = BTreeSet::from([b.kid.clone(), c.kid.clone()]);
    let recorded_account_ids: BTreeSet<_> = audit[5]
        .revoked_kids
        .clone()
        .expect("password revoke audit ids")
        .into_iter()
        .collect();
    assert_eq!(recorded_account_ids, expected_account_ids);
    let changes: Vec<_> = audit[4..]
        .iter()
        .map(|record| (record.action, record.revoked_keys))
        .collect();
    assert_eq!(
        changes,
        [
            (AuthKeyAuditAction::ChangePasswordKeptKeys, None),
            (AuthKeyAuditAction::ChangePasswordRevokedKeys, Some(2)),
        ]
    );
}
