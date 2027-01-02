//! Lifecycle and hostile-state tests for the lock-free active-key index.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use shamir_connect::common::crypto::{Ed25519Keypair, StoredKey};
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::server::admin::{ActiveKeys, UserDirectory};
use shamir_connect::server::changepw::ChangePwApply;
use shamir_connect::server::user_record::UserRecord;
use shamir_query_types::auth::auth_key::AuthKeyAlgorithm;
use tempfile::TempDir;
use zeroize::Zeroizing;

use crate::auth_keys::record::{decode_auth_key, encode_auth_key_key};
use crate::user_directory::jack_key_id::{jack_key_id, JackKeyLookup, JackKeyRecall};
use crate::user_directory::record::strict_decode_user;
use crate::user_directory::FjallUserDirectory;

use super::super::{
    replace_account_with_limit, InactiveHintStaging, JackIndex, JackKeyHint,
    MAX_RETAINED_INACTIVE_HINTS,
};

fn key(seed: u8) -> ([u8; 32], String) {
    let pair = Ed25519Keypair::from_seed(&[seed; 32]);
    let bytes = pair.public_bytes();
    (bytes, jack_key_id(&bytes))
}

fn new_password() -> ChangePwApply {
    ChangePwApply {
        salt: [5; 16],
        stored_key: StoredKey([6; 32]),
        server_key: Zeroizing::new([7; 32]),
        kdf_params: KdfParams::DEFAULT,
    }
}

fn new_password_user() -> UserRecord {
    UserRecord {
        salt: [5; 16],
        stored_key: StoredKey([6; 32]),
        server_key: Zeroizing::new([7; 32]),
        kdf_params: KdfParams::DEFAULT,
        tickets_invalid_before_ns: 0,
    }
}

fn open_attached(tmp: &TempDir) -> FjallUserDirectory {
    let directory = FjallUserDirectory::open(tmp.path()).expect("open");
    directory
        .attach_jack_key_index()
        .expect("attach Jack-key index");
    directory
}

fn user(directory: &FjallUserDirectory, name: &str) -> [u8; 16] {
    let record = UserRecord {
        salt: [2; 16],
        stored_key: StoredKey([3; 32]),
        server_key: Zeroizing::new([4; 32]),
        kdf_params: KdfParams::DEFAULT,
        tickets_invalid_before_ns: 0,
    };
    directory
        .insert(name.to_string(), record)
        .expect("insert user")
}

fn enroll(directory: &FjallUserDirectory, name: &str, seed: u8) -> (String, String) {
    let (public_key, key_id) = key(seed);
    let outcome = directory
        .enroll_auth_key(
            name,
            AuthKeyAlgorithm::Ed25519,
            &public_key,
            "test",
            "actor",
            10,
        )
        .expect("enroll");
    (outcome.key.kid, key_id)
}

type JackScanEntry = (String, [u8; 16], String, [u8; 32], u64);

fn full_scan(directory: &FjallUserDirectory) -> Vec<JackScanEntry> {
    let mut scan = Vec::new();
    for guard in directory.users.iter() {
        let (_, blob) = guard.into_inner().expect("user iteration");
        let Ok(user) = strict_decode_user(blob.as_ref()) else {
            continue;
        };
        let Some(user_id) = user.user_id_array() else {
            continue;
        };
        for guard in directory.auth_keys.prefix(&user_id[..]) {
            let (stored_key, value) = guard.into_inner().expect("authentication-key iteration");
            let raw_key = stored_key.as_ref();
            let Some(kid_bytes) = raw_key.get(user_id.len()..) else {
                continue;
            };
            let Ok(kid) = std::str::from_utf8(kid_bytes) else {
                continue;
            };
            let Ok(record) = decode_auth_key(kid, value.as_ref()) else {
                continue;
            };
            if !record.is_active()
                || user.disabled
                || user.credentials_quarantined
                || record.credential_version != user.credential_epoch
            {
                continue;
            }
            let Ok(public_key) = <[u8; 32]>::try_from(record.public_key.as_slice()) else {
                continue;
            };
            scan.push((
                jack_key_id(&public_key),
                user_id,
                record.kid,
                public_key,
                user.credential_epoch,
            ));
        }
    }
    scan.sort_unstable_by(|left, right| {
        (&left.0, left.1, &left.2).cmp(&(&right.0, right.1, &right.2))
    });
    scan
}

fn assert_matches_scan(directory: &FjallUserDirectory, key_id: &str) {
    let scan = full_scan(directory);
    let expected_snapshot: Vec<_> = scan
        .iter()
        .map(|(key_id, user_id, kid, _, _)| (key_id.clone(), *user_id, kid.clone()))
        .collect();
    let mut actual_snapshot = directory.jack_snapshot();
    actual_snapshot.sort_unstable();
    assert_eq!(
        actual_snapshot, expected_snapshot,
        "complete Jack-key snapshot"
    );

    let expected: Vec<_> = scan
        .iter()
        .filter(|entry| entry.0 == key_id)
        .cloned()
        .collect();
    // What the index remembers is the same without a look at the store.
    match (expected.as_slice(), directory.recall_jack_key(key_id)) {
        ([], JackKeyRecall::Absent) => {}
        ([], JackKeyRecall::One { active: false, .. }) => {}
        (
            [(_, user_id, _, expected_key, _)],
            JackKeyRecall::One {
                public_key,
                user_name,
                active: true,
                ..
            },
        ) => {
            assert_eq!(public_key, *expected_key);
            let state = directory.state_by_user_id(user_id).expect("account");
            assert_eq!(state.username, *user_name);
        }
        (entries, JackKeyRecall::Ambiguous { user_names }) => {
            assert_eq!(user_names.len(), entries.len());
        }
        (entries, recalled) => panic!("{} candidates, {recalled:?}", entries.len()),
    }
    let actual = directory.lookup_jack_key(key_id);
    match (expected.as_slice(), actual) {
        ([], JackKeyLookup::Absent) => {}
        (
            [(_, expected_user_id, expected_kid, expected_key, expected_epoch)],
            JackKeyLookup::One {
                user_id,
                kid,
                public_key,
                credential_epoch,
            },
        ) => {
            assert_eq!(user_id, *expected_user_id);
            assert_eq!(&kid, expected_kid);
            assert_eq!(public_key, *expected_key);
            assert_eq!(credential_epoch, *expected_epoch);
        }
        (entries, JackKeyLookup::Ambiguous { user_ids }) if entries.len() > 1 => {
            let mut expected_ids: Vec<_> = entries.iter().map(|entry| entry.1).collect();
            expected_ids.sort_unstable();
            expected_ids.dedup();
            assert_eq!(user_ids.as_ref(), expected_ids.as_slice());
        }
        (entries, result) => panic!(
            "index/scan mismatch: {} candidates, {result:?}",
            entries.len()
        ),
    }
}

#[test]
fn transition_lifecycle_and_reopen_stay_equal_to_independent_scan() {
    let tmp = TempDir::new().expect("tempdir");
    let directory = open_attached(&tmp);
    assert_matches_scan(&directory, "");

    let _user_id = user(&directory, "alice");
    assert_matches_scan(&directory, "");
    let (kid, key_id) = enroll(&directory, "alice", 21);
    assert_matches_scan(&directory, &key_id);
    assert!(matches!(
        directory.lookup_jack_key(&key_id),
        JackKeyLookup::One { .. }
    ));

    directory
        .set_password_login_disabled("alice", true, "actor", 20)
        .expect("disable password");
    assert_matches_scan(&directory, &key_id);
    directory
        .set_password_login_disabled("alice", false, "actor", 30)
        .expect("enable password");
    assert_matches_scan(&directory, &key_id);

    directory
        .update_credentials("alice", new_password(), ActiveKeys::Keep, 40)
        .expect("password change keeps key");
    assert_matches_scan(&directory, &key_id);

    directory
        .revoke_auth_key("alice", &kid, "actor", 50)
        .expect("revoke key");
    assert_matches_scan(&directory, &key_id);
    assert_eq!(directory.lookup_jack_key(&key_id), JackKeyLookup::Absent);
    assert!(matches!(
        directory.recall_jack_key(&key_id),
        JackKeyRecall::One { active: false, .. }
    ));

    let (_kid, key_id2) = enroll(&directory, "alice", 22);
    assert_matches_scan(&directory, &key_id2);
    directory
        .update_credentials("alice", new_password(), ActiveKeys::Revoke, 55)
        .expect("password change revokes keys");
    assert_matches_scan(&directory, &key_id2);
    assert_eq!(directory.lookup_jack_key(&key_id2), JackKeyLookup::Absent);
    assert!(matches!(
        directory.recall_jack_key(&key_id2),
        JackKeyRecall::One { active: false, .. }
    ));
    assert_eq!(directory.lookup_jack_key(&key_id), JackKeyLookup::Absent);
    assert!(matches!(
        directory.recall_jack_key(&key_id),
        JackKeyRecall::One { active: false, .. }
    ));

    let (_kid, key_id3) = enroll(&directory, "alice", 23);
    assert_matches_scan(&directory, &key_id3);
    directory
        .quarantine_all_credentials("restore", 60)
        .expect("quarantine");
    assert_matches_scan(&directory, &key_id3);
    assert_eq!(directory.lookup_jack_key(&key_id3), JackKeyLookup::Absent);
    for revoked_key_id in [&key_id, &key_id2, &key_id3] {
        assert!(matches!(
            directory.recall_jack_key(revoked_key_id),
            JackKeyRecall::One { active: false, .. }
        ));
    }

    drop(directory);
    let reopened = open_attached(&tmp);
    assert_matches_scan(&reopened, &key_id3);
    assert_eq!(reopened.lookup_jack_key(&key_id3), JackKeyLookup::Absent);
    for revoked_key_id in [&key_id, &key_id2, &key_id3] {
        assert!(matches!(
            reopened.recall_jack_key(revoked_key_id),
            JackKeyRecall::One { active: false, .. }
        ));
    }
    reopened
        .release_credential_quarantine("alice", &new_password_user(), "actor", 70)
        .expect("release quarantine");
    assert_matches_scan(&reopened, &key_id3);
    assert_eq!(reopened.lookup_jack_key(&key_id3), JackKeyLookup::Absent);
    for revoked_key_id in [&key_id, &key_id2, &key_id3] {
        assert!(matches!(
            reopened.recall_jack_key(revoked_key_id),
            JackKeyRecall::One { active: false, .. }
        ));
    }
}

#[test]
fn active_key_is_attached_and_rebuilt_after_reopen() {
    let tmp = TempDir::new().expect("tempdir");
    let directory = open_attached(&tmp);
    let user_id = user(&directory, "alice");
    assert_matches_scan(&directory, "");
    let (kid, key_id) = enroll(&directory, "alice", 37);
    assert_matches_scan(&directory, &key_id);
    drop(directory);

    let reopened = open_attached(&tmp);
    assert_matches_scan(&reopened, &key_id);
    let (public_key, expected_key_id) = key(37);
    assert_eq!(key_id, expected_key_id);
    assert_eq!(
        reopened.lookup_jack_key(&key_id),
        JackKeyLookup::One {
            user_id,
            kid,
            public_key,
            credential_epoch: 0,
        }
    );
}

#[test]
fn detached_directory_stays_empty_until_explicitly_attached() {
    let tmp = TempDir::new().expect("tempdir");
    let directory = FjallUserDirectory::open(tmp.path()).expect("open detached directory");
    let _user_id = user(&directory, "alice");
    assert!(directory.jack_snapshot().is_empty());
    let (_kid, key_id) = enroll(&directory, "alice", 41);

    assert!(directory.jack_snapshot().is_empty());
    assert_eq!(directory.lookup_jack_key(&key_id), JackKeyLookup::Absent);

    directory
        .attach_jack_key_index()
        .expect("attach Jack-key index");
    assert_matches_scan(&directory, &key_id);
    assert!(matches!(
        directory.lookup_jack_key(&key_id),
        JackKeyLookup::One { .. }
    ));
}

#[test]
fn role_privilege_and_password_lifecycle_preserves_then_resets_index() {
    let tmp = TempDir::new().expect("tempdir");
    let directory = open_attached(&tmp);
    let user_id = user(&directory, "alice");
    assert_matches_scan(&directory, "");
    let (_kid, key_id) = enroll(&directory, "alice", 47);
    assert_matches_scan(&directory, &key_id);

    directory
        .grant_role("alice", "writer", 20)
        .expect("grant role");
    assert_matches_scan(&directory, &key_id);
    assert_eq!(
        directory.lookup_roles("alice").expect("lookup roles"),
        Some(vec!["writer".to_string()])
    );

    directory
        .set_superuser("alice", true, 30)
        .expect("grant superuser");
    assert_matches_scan(&directory, &key_id);
    assert!(
        directory
            .state_by_user_id(&user_id)
            .expect("superuser state")
            .superuser
    );

    directory
        .set_replicator("alice", true, 40)
        .expect("grant replicator");
    assert_matches_scan(&directory, &key_id);
    assert!(
        directory
            .state_by_user_id(&user_id)
            .expect("replicator state")
            .replicator
    );

    assert!(!directory.password_chosen("alice").expect("password state"));
    directory
        .set_initial_password("alice", new_password(), ActiveKeys::Keep, 50)
        .expect("set initial password");
    assert_matches_scan(&directory, &key_id);
    assert!(directory.password_chosen("alice").expect("password state"));
    assert!(directory
        .set_initial_password("alice", new_password(), ActiveKeys::Keep, 60)
        .is_err());
    assert_matches_scan(&directory, &key_id);

    assert_eq!(
        directory
            .reset_superuser_access("alice", &new_password_user(), "operator", 70)
            .expect("reset superuser access"),
        1
    );
    assert_matches_scan(&directory, &key_id);
    assert_eq!(directory.lookup_jack_key(&key_id), JackKeyLookup::Absent);
    assert!(!directory
        .password_chosen("alice")
        .expect("reset password state"));
}

#[test]
fn duplicate_current_key_id_is_ambiguous_and_disabled_import_is_absent() {
    let tmp = TempDir::new().expect("tempdir");
    let directory = open_attached(&tmp);
    let first_id = user(&directory, "alice");
    assert_matches_scan(&directory, "");
    let second_id = user(&directory, "bob");
    assert_matches_scan(&directory, "");
    let (public_key, key_id) = key(44);
    let first = directory
        .enroll_auth_key(
            "alice",
            AuthKeyAlgorithm::Ed25519,
            &public_key,
            "one",
            "actor",
            1,
        )
        .expect("enroll first");
    assert_matches_scan(&directory, &key_id);
    let second = directory
        .enroll_auth_key(
            "bob",
            AuthKeyAlgorithm::Ed25519,
            &public_key,
            "two",
            "actor",
            1,
        )
        .expect("enroll second");
    assert_matches_scan(&directory, &key_id);
    assert!(matches!(
        directory.lookup_jack_key(&key_id),
        JackKeyLookup::Ambiguous { .. }
    ));
    directory
        .revoke_auth_key("bob", &second.key.kid, "actor", 2)
        .expect("revoke duplicate key");
    assert_matches_scan(&directory, &key_id);
    assert!(matches!(
        directory.recall_jack_key(&key_id),
        JackKeyRecall::One { active: true, .. }
    ));

    let disabled_id = directory
        .insert_disabled_import("offline".to_string(), None)
        .expect("disabled import");
    assert_ne!(disabled_id, first_id);
    assert_ne!(disabled_id, second_id);
    assert_matches_scan(&directory, &key_id);
    assert!(directory.lookup_by_name("offline").is_none());
    assert!(directory
        .enroll_auth_key(
            "offline",
            AuthKeyAlgorithm::Ed25519,
            &public_key,
            "disabled",
            "actor",
            2,
        )
        .is_err());
    assert_matches_scan(&directory, &key_id);

    directory.remove("bob").expect("remove one key owner");
    assert_matches_scan(&directory, &key_id);
    assert_eq!(
        directory.lookup_jack_key(&key_id),
        JackKeyLookup::One {
            user_id: first_id,
            kid: first.key.kid.clone(),
            public_key,
            credential_epoch: 0,
        }
    );
}

#[test]
fn stale_credentials_lookup_rechecks_before_account_refresh() {
    let tmp = TempDir::new().expect("tempdir");
    let directory = open_attached(&tmp);
    let user_id = user(&directory, "alice");
    let (public_key, key_id) = key(63);
    let enrolled = directory
        .enroll_auth_key(
            "alice",
            AuthKeyAlgorithm::Ed25519,
            &public_key,
            "key",
            "actor",
            1,
        )
        .expect("enroll");
    assert_matches_scan(&directory, &key_id);

    let user_blob = directory
        .users
        .get(b"alice".as_slice())
        .expect("user lookup")
        .expect("user present");
    let mut persisted_user = strict_decode_user(user_blob.as_ref()).expect("decode stale user");
    persisted_user.credential_epoch = persisted_user.credential_epoch.saturating_add(1);
    let changed_user = rmp_serde::to_vec_named(&persisted_user).expect("encode stale epoch");
    directory
        .users
        .insert(b"alice".as_slice(), changed_user.as_slice())
        .expect("write stale epoch");
    assert_eq!(directory.lookup_jack_key(&key_id), JackKeyLookup::Absent);
    assert_eq!(
        directory.jack_snapshot(),
        vec![(key_id.clone(), user_id, enrolled.key.kid.clone())]
    );

    directory.refresh_jack_accounts(&[user_id]);
    assert_matches_scan(&directory, &key_id);
    assert_eq!(directory.lookup_jack_key(&key_id), JackKeyLookup::Absent);
    assert!(directory
        .lookup_auth_key(&user_id, &enrolled.key.kid)
        .expect("read stale key")
        .is_some());
}

#[test]
fn revoked_records_survive_disabled_account_refresh_and_reopen_without_exposing_active_keys() {
    let tmp = TempDir::new().expect("tempdir");
    let directory = open_attached(&tmp);
    let user_id = user(&directory, "alice");
    let (revoked_kid, revoked_key_id) = enroll(&directory, "alice", 65);
    directory
        .revoke_auth_key("alice", &revoked_kid, "actor", 2)
        .expect("revoke key");
    let (_active_kid, active_key_id) = enroll(&directory, "alice", 66);

    let user_blob = directory
        .users
        .get(b"alice".as_slice())
        .expect("user lookup")
        .expect("user present");
    let mut persisted_user = strict_decode_user(user_blob.as_ref()).expect("decode user");
    persisted_user.disabled = true;
    let changed_user = rmp_serde::to_vec_named(&persisted_user).expect("encode disabled user");
    directory
        .users
        .insert(b"alice".as_slice(), changed_user.as_slice())
        .expect("write disabled user");
    directory
        .db
        .persist(fjall::PersistMode::SyncAll)
        .expect("persist disabled user");
    directory.refresh_jack_accounts(&[user_id]);

    assert_matches_scan(&directory, &revoked_key_id);
    assert_eq!(
        directory.lookup_jack_key(&revoked_key_id),
        JackKeyLookup::Absent
    );
    assert!(matches!(
        directory.recall_jack_key(&revoked_key_id),
        JackKeyRecall::One { active: false, .. }
    ));
    assert_matches_scan(&directory, &active_key_id);
    assert_eq!(
        directory.lookup_jack_key(&active_key_id),
        JackKeyLookup::Absent
    );
    assert_eq!(
        directory.recall_jack_key(&active_key_id),
        JackKeyRecall::Absent
    );

    persisted_user.disabled = false;
    persisted_user.credentials_quarantined = true;
    let changed_user = rmp_serde::to_vec_named(&persisted_user).expect("encode quarantined user");
    directory
        .users
        .insert(b"alice".as_slice(), changed_user.as_slice())
        .expect("write quarantined user");
    directory
        .db
        .persist(fjall::PersistMode::SyncAll)
        .expect("persist quarantined user");
    directory.refresh_jack_accounts(&[user_id]);
    assert_matches_scan(&directory, &revoked_key_id);
    assert_eq!(
        directory.lookup_jack_key(&revoked_key_id),
        JackKeyLookup::Absent
    );
    assert!(matches!(
        directory.recall_jack_key(&revoked_key_id),
        JackKeyRecall::One { active: false, .. }
    ));
    assert_matches_scan(&directory, &active_key_id);
    assert_eq!(
        directory.lookup_jack_key(&active_key_id),
        JackKeyLookup::Absent
    );
    assert_eq!(
        directory.recall_jack_key(&active_key_id),
        JackKeyRecall::Absent
    );

    drop(directory);
    let reopened = open_attached(&tmp);
    assert_matches_scan(&reopened, &revoked_key_id);
    assert_eq!(
        reopened.lookup_jack_key(&revoked_key_id),
        JackKeyLookup::Absent
    );
    assert!(matches!(
        reopened.recall_jack_key(&revoked_key_id),
        JackKeyRecall::One { active: false, .. }
    ));
    assert_matches_scan(&reopened, &active_key_id);
    assert_eq!(
        reopened.lookup_jack_key(&active_key_id),
        JackKeyLookup::Absent
    );
    assert_eq!(
        reopened.recall_jack_key(&active_key_id),
        JackKeyRecall::Absent
    );
}

#[test]
fn malformed_account_key_is_evicted_and_later_writes_still_refresh() {
    let tmp = TempDir::new().expect("tempdir");
    let directory = open_attached(&tmp);
    let user_id = user(&directory, "alice");
    let (public_key, key_id) = key(64);
    let enrolled = directory
        .enroll_auth_key(
            "alice",
            AuthKeyAlgorithm::Ed25519,
            &public_key,
            "key",
            "actor",
            1,
        )
        .expect("enroll");
    assert_matches_scan(&directory, &key_id);

    directory
        .auth_keys
        .insert(
            encode_auth_key_key(&user_id, &enrolled.key.kid).as_slice(),
            b"not-msgpack".as_slice(),
        )
        .expect("corrupt indexed key record");
    assert_eq!(directory.lookup_jack_key(&key_id), JackKeyLookup::Absent);
    assert_eq!(
        directory.jack_snapshot(),
        vec![(key_id.clone(), user_id, enrolled.key.kid.clone())]
    );

    let malformed_key = encode_auth_key_key(&user_id, "another-malformed-key");
    directory
        .auth_keys
        .insert(malformed_key.as_slice(), b"also-not-msgpack".as_slice())
        .expect("insert another malformed key");
    assert_eq!(directory.lookup_jack_key(&key_id), JackKeyLookup::Absent);
    assert_eq!(
        directory.jack_snapshot(),
        vec![(key_id.clone(), user_id, enrolled.key.kid.clone())]
    );
    directory
        .db
        .persist(fjall::PersistMode::SyncAll)
        .expect("persist malformed key records");

    assert_eq!(directory.lookup_jack_key(&key_id), JackKeyLookup::Absent);
    assert_eq!(
        directory.jack_snapshot(),
        vec![(key_id, user_id, enrolled.key.kid)]
    );
    directory.refresh_jack_accounts(&[user_id]);
    assert!(directory.jack_snapshot().is_empty());
    assert_matches_scan(&directory, "");

    directory
        .set_replicator("alice", true, 2)
        .expect("write account with malformed key records");
    assert!(
        directory
            .state_by_user_id(&user_id)
            .expect("written account state")
            .replicator
    );
    assert!(directory.jack_snapshot().is_empty());
    assert_matches_scan(&directory, "");
}

#[test]
fn inactive_hint_capacity_is_bounded_reclaimed_and_never_blocks_active_keys() {
    fn hint(user_id: [u8; 16], kid: &str, active: bool) -> JackKeyHint {
        hint_at(
            user_id,
            kid,
            active,
            kid.rsplit('-').next().and_then(|part| part.parse().ok()),
        )
    }

    fn hint_at(
        user_id: [u8; 16],
        kid: &str,
        active: bool,
        revoked_at_ns: Option<u64>,
    ) -> JackKeyHint {
        JackKeyHint {
            user_id,
            kid: kid.to_string(),
            public_key: [kid.as_bytes()[0]; 32],
            user_name: Arc::from(format!("user-{}", user_id[0])),
            active,
            revoked_at_ns: if active { None } else { revoked_at_ns },
        }
    }

    fn has_hint(index: &JackIndex, key_id: &str, user_id: [u8; 16], active: bool) -> bool {
        index
            .by_key_id
            .peek_with(key_id, |_, entry| {
                entry
                    .hints
                    .iter()
                    .any(|hint| hint.user_id == user_id && hint.active == active)
            })
            .unwrap_or(false)
    }

    let scan_user = [9; 16];
    let mut staging = InactiveHintStaging::new(3);
    let stage = |staging: &mut InactiveHintStaging, key_id: &str, kid: &str, time: u64| {
        staging.stage_inactive(
            key_id.to_string(),
            hint_at(scan_user, kid, false, Some(time)),
        );
        assert!(staging.by_pair.len() <= 3);
    };
    stage(&mut staging, "same-key", "newest", 100);
    stage(&mut staging, "same-key", "older", 20);
    stage(&mut staging, "same-key", "newer", 110);
    assert_eq!(staging.by_pair.len(), 1);
    assert_eq!(staging.order.len(), 1);
    stage(&mut staging, "other-key", "other", 90);
    stage(&mut staging, "third-key", "third", 80);
    stage(&mut staging, "newest-key", "latest", 105);
    stage(&mut staging, "same-key", "newest", 111);
    stage(&mut staging, "oldest-key", "too-old", 85);
    assert_eq!(staging.order.len(), 3);
    let staged: Vec<_> = staging.into_entries().collect();
    assert_eq!(staged.len(), 3);
    assert!(!staged.iter().any(|(key_id, _)| {
        key_id == "active-key" || key_id == "third-key" || key_id == "oldest-key"
    }));
    assert!(staged.iter().any(|(key_id, hint)| {
        key_id == "same-key" && hint.kid == "newest" && hint.revoked_at_ns == Some(111)
    }));
    assert!(staged
        .iter()
        .any(|(key_id, hint)| { key_id == "other-key" && hint.revoked_at_ns == Some(90) }));
    assert!(staged
        .iter()
        .any(|(key_id, hint)| { key_id == "newest-key" && hint.revoked_at_ns == Some(105) }));

    let index = JackIndex::new();
    let first = [1; 16];
    let second = [2; 16];
    replace_account_with_limit(
        &index,
        &first,
        (1..=100)
            .map(|timestamp| {
                (
                    "revoked-1".into(),
                    hint_at(
                        first,
                        &format!("old-1-{timestamp:03}"),
                        false,
                        Some(timestamp),
                    ),
                )
            })
            .collect(),
        1,
    );
    assert!(has_hint(&index, "revoked-1", first, false));
    assert_eq!(
        index
            .by_key_id
            .peek_with("revoked-1", |_, entry| entry.hints.len()),
        Some(1)
    );
    assert_eq!(
        index
            .by_key_id
            .peek_with("revoked-1", |_, entry| entry.hints[0].revoked_at_ns),
        Some(Some(100))
    );
    assert_eq!(index.inactive_hint_count.load(Ordering::Relaxed), 1);

    replace_account_with_limit(
        &index,
        &second,
        vec![
            (
                "revoked-2".into(),
                hint_at(second, "old-2-125", false, Some(125)),
            ),
            (
                "revoked-2".into(),
                hint_at(second, "old-2-140", false, Some(140)),
            ),
            ("active-2".into(), hint(second, "active-2", true)),
        ],
        1,
    );
    assert!(has_hint(&index, "revoked-2", second, false));
    assert!(has_hint(&index, "active-2", second, true));
    assert!(!has_hint(&index, "revoked-1", first, false));
    assert_eq!(index.inactive_hint_count.load(Ordering::Relaxed), 1);
    assert!(matches!(
        index
            .by_key_id
            .peek_with("revoked-2", |_, entry| entry.recall.clone()),
        Some(JackKeyRecall::One {
            active: false,
            revoked_accounts: 1,
            ..
        })
    ));

    let shared = "shared-revoked";
    let third = [3; 16];
    let fourth = [4; 16];
    let active_and_revoked = JackIndex::new();
    replace_account_with_limit(
        &active_and_revoked,
        &third,
        vec![
            (shared.into(), hint_at(third, "old-key", false, Some(200))),
            (shared.into(), hint_at(third, "new-key", true, None)),
        ],
        10,
    );
    assert_eq!(
        active_and_revoked
            .by_key_id
            .peek_with(shared, |_, entry| entry.hints.len()),
        Some(1)
    );
    assert!(matches!(
        active_and_revoked
            .by_key_id
            .peek_with(shared, |_, entry| entry.recall.clone()),
        Some(JackKeyRecall::One {
            active: true,
            revoked_accounts: 0,
            ..
        })
    ));

    let active_ambiguous = JackIndex::new();
    replace_account_with_limit(
        &active_ambiguous,
        &third,
        vec![(shared.into(), hint_at(third, "third-active", true, None))],
        10,
    );
    replace_account_with_limit(
        &active_ambiguous,
        &fourth,
        vec![(shared.into(), hint_at(fourth, "fourth-active", true, None))],
        10,
    );
    assert!(matches!(
        active_ambiguous.by_key_id.peek_with(shared, |_, entry| entry.recall.clone()),
        Some(JackKeyRecall::Ambiguous { user_names }) if user_names.len() == 2
    ));

    let shared_index = JackIndex::new();
    replace_account_with_limit(
        &shared_index,
        &third,
        vec![(shared.into(), hint_at(third, "third-old", false, Some(200)))],
        10,
    );
    replace_account_with_limit(
        &shared_index,
        &fourth,
        vec![(
            shared.into(),
            hint_at(fourth, "fourth-new", false, Some(300)),
        )],
        10,
    );
    assert!(matches!(
        shared_index.by_key_id.peek_with(shared, |_, entry| entry.recall.clone()),
        Some(JackKeyRecall::One {
            user_name,
            active: false,
            revoked_accounts: 2,
            ..
        }) if user_name.as_ref() == "user-4"
    ));

    let full = JackIndex::new();
    let older_account = (1u128).to_be_bytes();
    let latest_account = (2u128).to_be_bytes();
    let older_hints: Vec<_> = (1..=MAX_RETAINED_INACTIVE_HINTS + 1)
        .map(|timestamp| {
            (
                format!("revoked-{timestamp:04}"),
                hint_at(
                    older_account,
                    &format!("revocation-{timestamp}"),
                    false,
                    Some(timestamp as u64),
                ),
            )
        })
        .collect();
    replace_account_with_limit(
        &full,
        &older_account,
        older_hints.clone(),
        MAX_RETAINED_INACTIVE_HINTS,
    );
    assert_eq!(
        full.inactive_hint_count.load(Ordering::Relaxed),
        MAX_RETAINED_INACTIVE_HINTS
    );
    assert!(!has_hint(&full, "revoked-0001", older_account, false));
    assert!(has_hint(
        &full,
        &format!("revoked-{:04}", MAX_RETAINED_INACTIVE_HINTS + 1),
        older_account,
        false
    ));

    let latest_first = JackIndex::new();
    replace_account_with_limit(
        &latest_first,
        &latest_account,
        vec![(
            format!("revoked-{:04}", MAX_RETAINED_INACTIVE_HINTS + 1),
            hint_at(
                latest_account,
                "latest-revocation",
                false,
                Some((MAX_RETAINED_INACTIVE_HINTS + 2) as u64),
            ),
        )],
        MAX_RETAINED_INACTIVE_HINTS,
    );
    replace_account_with_limit(
        &latest_first,
        &older_account,
        older_hints,
        MAX_RETAINED_INACTIVE_HINTS,
    );
    assert_eq!(
        latest_first.inactive_hint_count.load(Ordering::Relaxed),
        MAX_RETAINED_INACTIVE_HINTS
    );
    assert!(!has_hint(
        &latest_first,
        "revoked-0001",
        older_account,
        false
    ));
    assert!(has_hint(
        &latest_first,
        &format!("revoked-{:04}", MAX_RETAINED_INACTIVE_HINTS + 1),
        latest_account,
        false
    ));
}

#[test]
fn removed_account_does_not_resolve() {
    let tmp = TempDir::new().expect("tempdir");
    let directory = open_attached(&tmp);
    user(&directory, "alice");
    assert_matches_scan(&directory, "");
    let (_kid, key_id) = enroll(&directory, "alice", 45);
    assert_matches_scan(&directory, &key_id);
    directory.remove("alice").expect("drop account");
    assert_matches_scan(&directory, &key_id);
    assert_eq!(directory.lookup_jack_key(&key_id), JackKeyLookup::Absent);
}
