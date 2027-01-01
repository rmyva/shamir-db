//! Concurrency invariants include the fast, lock-free key-list path.

use std::sync::mpsc;
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::Duration;

use shamir_connect::common::error::Error;
use shamir_connect::server::admin::{ActiveKeys, UserDirectory};
use shamir_query_types::auth::auth_key::AuthKeyAlgorithm;

use crate::auth_keys::{
    AuthKeyAuditAction, AuthKeyEnrollmentOutcome, AuthKeyRevokeError,
    MAX_REVOKED_AUTH_KEY_HISTORY_PER_USER,
};
use crate::user_directory::FjallUserDirectory;

use super::support::{
    audit_len, enroll, keypair, new_directory, new_password, seed_legacy_active_records,
    seed_revocation_audit_records, seed_revoked_legacy_records, seed_user,
};

fn enroll_outcome(
    dir: &FjallUserDirectory,
    seed: u64,
    label: &str,
) -> shamir_connect::common::error::Result<AuthKeyEnrollmentOutcome> {
    dir.enroll_auth_key(
        "u",
        AuthKeyAlgorithm::Ed25519,
        &keypair(seed).public_bytes(),
        label,
        "actor",
        100,
    )
}

#[test]
fn concurrent_enrollment_enforces_cap() {
    let (_tmp, directory) = new_directory();
    seed_user(&directory, "u");
    let dir = Arc::new(directory);
    let barrier = Arc::new(Barrier::new(12));

    let handles: Vec<_> = (0..12)
        .map(|i| {
            let dir = Arc::clone(&dir);
            let barrier = Arc::clone(&barrier);
            thread::spawn(move || {
                barrier.wait();
                enroll_outcome(&dir, i as u64, "key")
            })
        })
        .collect();
    let results: Vec<_> = handles
        .into_iter()
        .map(|h| h.join().expect("join"))
        .collect();

    let created = results
        .iter()
        .filter(|r| r.as_ref().is_ok_and(|o| o.created))
        .count();
    let rejected = results
        .iter()
        .filter(|r| matches!(r, Err(Error::InvalidInput(_))))
        .count();
    assert_eq!(created, 8, "exactly the cap must be created");
    assert_eq!(rejected, 4, "over-cap enrollments must be refused");
    let listed = dir.list_auth_keys("u").expect("list");
    assert_eq!(listed.iter().filter(|k| k.is_active()).count(), 8);
    assert_eq!(listed.len(), 8);
    assert_eq!(audit_len(&dir), 8, "failed operations must not be audited");
}

#[test]
fn key_list_read_completes_while_writer_lock_is_held() {
    let (_tmp, directory) = new_directory();
    seed_user(&directory, "u");
    let directory = Arc::new(directory);
    let write_guard = directory.write_lock.lock();
    let (tx, rx) = mpsc::channel();
    let reader = Arc::clone(&directory);
    let handle = thread::spawn(move || {
        tx.send(reader.list_auth_keys("u").map(|keys| keys.len()))
            .expect("send list result");
    });
    let result = rx.recv_timeout(Duration::from_secs(1));
    drop(write_guard);
    handle.join().expect("list thread");
    assert_eq!(
        result
            .expect("listing must not block on the write lock")
            .expect("list"),
        0
    );
}

#[test]
fn legacy_active_key_set_remains_listable_and_operable() {
    let (_tmp, directory) = new_directory();
    seed_user(&directory, "u");
    let legacy_active = seed_legacy_active_records(&directory, "u", 12);
    let listed = directory
        .list_auth_keys("u")
        .expect("list all legacy active keys");
    assert_eq!(listed.len(), 12);
    assert_eq!(listed.iter().filter(|key| key.is_active()).count(), 12);
    assert!(matches!(
        directory.enroll_auth_key(
            "u",
            AuthKeyAlgorithm::Ed25519,
            &keypair(20_000).public_bytes(),
            "new key",
            "actor",
            500,
        ),
        Err(Error::InvalidInput(_))
    ));
    let revoked = directory
        .revoke_auth_key("u", &legacy_active[0].kid, "actor", 600)
        .expect("legacy key can be revoked");
    assert!(revoked.revoked);
    let listed_after = directory.list_auth_keys("u").expect("list after revoke");
    assert_eq!(listed_after.len(), 12);
    assert_eq!(
        listed_after.iter().filter(|key| key.is_active()).count(),
        11,
        "the list path accepts legacy active sets while a revoke updates one"
    );
    assert_eq!(audit_len(&directory), 1);
}

#[test]
fn concurrent_same_key_enrollment_creates_one_key() {
    let (_tmp, directory) = new_directory();
    seed_user(&directory, "u");
    let dir = Arc::new(directory);
    let barrier = Arc::new(Barrier::new(8));

    let handles: Vec<_> = (0..8)
        .map(|_| {
            let dir = Arc::clone(&dir);
            let barrier = Arc::clone(&barrier);
            thread::spawn(move || {
                barrier.wait();
                dir.enroll_auth_key(
                    "u",
                    AuthKeyAlgorithm::Ed25519,
                    &keypair(0xAB).public_bytes(),
                    "laptop",
                    "actor",
                    100,
                )
            })
        })
        .collect();
    let results: Vec<_> = handles
        .into_iter()
        .map(|h| h.join().expect("join"))
        .collect();

    assert!(
        results.iter().all(|r| r.is_ok()),
        "all retries must succeed"
    );
    let created: Vec<_> = results
        .iter()
        .filter_map(|r| r.as_ref().ok())
        .filter(|o| o.created)
        .collect();
    assert_eq!(created.len(), 1, "exactly one thread creates the key");
    let kid = &created[0].key.kid;
    assert!(
        results
            .iter()
            .filter_map(|r| r.as_ref().ok())
            .all(|o| o.key.kid == *kid),
        "every retry must observe the same kid"
    );
    assert_eq!(dir.list_auth_keys("u").expect("list").len(), 1);
    assert_eq!(audit_len(&dir), 1);
}

/// Revoke 8 active keys beside 264 old revokes and verify every new id persists.
#[test]
fn concurrent_revocations_keep_the_newest_256_by_revocation_time_atomically() {
    let (_tmp, directory) = new_directory();
    let user_id = seed_user(&directory, "u");
    let legacy =
        seed_revoked_legacy_records(&directory, "u", MAX_REVOKED_AUTH_KEY_HISTORY_PER_USER + 8);
    seed_revocation_audit_records(&directory, user_id, "u", &legacy);
    let first_legacy_kid = legacy[0].kid.clone();
    let active: Vec<_> = (1_000..1_008u64)
        .map(|seed| enroll(&directory, "u", seed, "active", 10_000))
        .collect();
    let dir = Arc::new(directory);
    let barrier = Arc::new(Barrier::new(8));
    let handles: Vec<_> = active
        .iter()
        .enumerate()
        .map(|(index, record)| {
            let dir = Arc::clone(&dir);
            let barrier = Arc::clone(&barrier);
            let kid = record.kid.clone();
            thread::spawn(move || {
                barrier.wait();
                dir.revoke_auth_key("u", &kid, "actor", 10_000 + index as u64)
            })
        })
        .collect();
    let results: Vec<_> = handles
        .into_iter()
        .map(|h| h.join().expect("join"))
        .collect();
    assert!(results.iter().all(Result::is_ok));

    let listed = dir.list_auth_keys("u").expect("bounded list");
    assert_eq!(
        listed.iter().filter(|key| key.is_active()).count(),
        0,
        "all active slots have transitioned to revoked history"
    );
    assert_eq!(
        listed.iter().filter(|key| !key.is_active()).count(),
        MAX_REVOKED_AUTH_KEY_HISTORY_PER_USER
    );
    assert!(active.iter().all(|record| listed
        .iter()
        .any(|key| key.kid == record.kid && !key.is_active())));
    let mut revocation_times = std::collections::BTreeSet::new();
    for record in &active {
        let stored = dir
            .lookup_auth_key(&user_id, &record.kid)
            .expect("lookup each new revoke")
            .expect("new revoke is retained");
        let revoked_at = stored.revoked_at_ns.expect("revocation timestamp");
        assert!(revoked_at >= 10_000, "new revokes follow legacy timestamps");
        assert!(revocation_times.insert(revoked_at), "timestamps are unique");
    }
    assert_eq!(revocation_times.len(), active.len());
    assert!(dir
        .lookup_auth_key(&user_id, &first_legacy_kid)
        .expect("oldest record trimmed by concurrent revocations")
        .is_none());
    assert_eq!(
        audit_len(&dir),
        active.len() * 2 + legacy.len(),
        "all enrollment/revoke events survive record trimming"
    );
}

#[test]
fn concurrent_last_credential_revocation_race() {
    let (_tmp, directory) = new_directory();
    seed_user(&directory, "u");
    let a = enroll(&directory, "u", 1, "a", 100);
    let b = enroll(&directory, "u", 2, "b", 100);
    assert!(
        directory
            .set_password_login_disabled("u", true, "u", 10)
            .expect("disable password login"),
        "disable must be a real change"
    );

    let dir = Arc::new(directory);
    let barrier = Arc::new(Barrier::new(2));
    let kids = [a.kid.clone(), b.kid.clone()];
    let handles: Vec<_> = kids
        .into_iter()
        .map(|kid| {
            let dir = Arc::clone(&dir);
            let barrier = Arc::clone(&barrier);
            thread::spawn(move || {
                barrier.wait();
                dir.revoke_auth_key("u", &kid, "u", 200)
            })
        })
        .collect();
    let results: Vec<_> = handles
        .into_iter()
        .map(|h| h.join().expect("join"))
        .collect();

    let revoked = results
        .iter()
        .filter(|r| r.as_ref().is_ok_and(|o| o.revoked))
        .count();
    let refused = results
        .iter()
        .filter(|r| matches!(r, Err(AuthKeyRevokeError::LastRecoveryCredential)))
        .count();
    assert_eq!(revoked, 1, "exactly one revoke must win");
    assert_eq!(refused, 1, "the last-credential guard must fire once");
    let listed = dir.list_auth_keys("u").expect("list");
    assert_eq!(listed.iter().filter(|k| k.is_active()).count(), 1);
    assert_eq!(audit_len(&dir), 4, "2 enroll + 1 disable + 1 revoke");
}

#[test]
fn concurrent_same_key_revoke_is_idempotent() {
    let (_tmp, directory) = new_directory();
    seed_user(&directory, "u");
    let record = enroll(&directory, "u", 3, "key", 100);

    let dir = Arc::new(directory);
    let barrier = Arc::new(Barrier::new(4));
    let handles: Vec<_> = (0..4)
        .map(|_| {
            let dir = Arc::clone(&dir);
            let barrier = Arc::clone(&barrier);
            let kid = record.kid.clone();
            thread::spawn(move || {
                barrier.wait();
                dir.revoke_auth_key("u", &kid, "actor", 200)
            })
        })
        .collect();
    let results: Vec<_> = handles
        .into_iter()
        .map(|h| h.join().expect("join"))
        .collect();

    assert!(
        results.iter().all(|r| r.is_ok()),
        "all retries must succeed"
    );
    let revoked = results
        .iter()
        .filter_map(|r| r.as_ref().ok())
        .filter(|o| o.revoked)
        .count();
    assert_eq!(revoked, 1, "exactly one thread performs the revoke");
    assert_eq!(audit_len(&dir), 2);
}

/// Eight bootstrap-token sessions race to choose the first password: one
/// wins, the flag outlives a reopen, and a late token rotation cannot replace
/// the chosen password.
#[test]
fn the_initial_password_is_set_exactly_once_also_across_a_reopen() {
    let (tmp, directory) = new_directory();
    seed_user(&directory, "u");
    let dir = Arc::new(directory);
    let barrier = Arc::new(Barrier::new(8));

    let handles: Vec<_> = (0..8)
        .map(|_| {
            let dir = Arc::clone(&dir);
            let barrier = Arc::clone(&barrier);
            thread::spawn(move || {
                barrier.wait();
                dir.set_initial_password("u", new_password(), ActiveKeys::Keep, 100)
            })
        })
        .collect();
    let results: Vec<_> = handles
        .into_iter()
        .map(|h| h.join().expect("join"))
        .collect();

    assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
    assert!(results
        .iter()
        .filter(|r| r.is_err())
        .all(|r| matches!(r, Err(Error::InvalidInput(_)))));
    let audit = dir.list_auth_key_audit_records().expect("audit");
    assert_eq!(audit.len(), 1);
    assert_eq!(
        audit[0].action,
        AuthKeyAuditAction::SetInitialPasswordKeptKeys
    );

    drop(dir);
    let reopened = FjallUserDirectory::open(tmp.path()).expect("reopen");
    assert!(reopened.password_chosen("u").expect("flag"));
    assert!(matches!(
        reopened.set_initial_password("u", new_password(), ActiveKeys::Revoke, 200),
        Err(Error::InvalidInput(_))
    ));
    let mut late_rotation = user_record();
    late_rotation.stored_key.0 = [0xEE; 32];
    reopened
        .replace_verifier("u", &late_rotation)
        .expect("a no-op, not an error");
    let kept = reopened.lookup_by_name("u").expect("record");
    assert_eq!(kept.stored_key.0, new_password().stored_key.0);
}

#[test]
fn an_ordinary_password_change_also_ends_the_initial_set() {
    let (_tmp, directory) = new_directory();
    seed_user(&directory, "u");
    assert!(!directory.password_chosen("u").expect("flag"));
    directory
        .update_credentials("u", new_password(), ActiveKeys::Keep, 100)
        .expect("change");
    assert!(matches!(
        directory.set_initial_password("u", new_password(), ActiveKeys::Keep, 200),
        Err(Error::InvalidInput(_))
    ));
}
