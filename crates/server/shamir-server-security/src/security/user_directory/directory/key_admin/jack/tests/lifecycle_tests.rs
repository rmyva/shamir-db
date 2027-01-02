//! Lifecycle and hostile-state tests for the lock-free active-key index.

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
        if user.disabled || user.credentials_quarantined {
            continue;
        }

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
            if !record.is_active() || record.credential_version != user.credential_epoch {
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
        (
            [(_, user_id, _, expected_key, _)],
            JackKeyRecall::One {
                public_key,
                user_name,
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
            assert_eq!(user_ids, expected_ids);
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

    let (_kid, key_id2) = enroll(&directory, "alice", 22);
    assert_matches_scan(&directory, &key_id2);
    directory
        .update_credentials("alice", new_password(), ActiveKeys::Revoke, 55)
        .expect("password change revokes keys");
    assert_matches_scan(&directory, &key_id2);
    assert_eq!(directory.lookup_jack_key(&key_id2), JackKeyLookup::Absent);

    let (_kid, key_id3) = enroll(&directory, "alice", 23);
    assert_matches_scan(&directory, &key_id3);
    directory
        .quarantine_all_credentials("restore", 60)
        .expect("quarantine");
    assert_matches_scan(&directory, &key_id3);
    assert_eq!(directory.lookup_jack_key(&key_id3), JackKeyLookup::Absent);

    drop(directory);
    let reopened = open_attached(&tmp);
    assert_matches_scan(&reopened, &key_id3);
    assert_eq!(reopened.lookup_jack_key(&key_id3), JackKeyLookup::Absent);
    reopened
        .release_credential_quarantine("alice", &new_password_user(), "actor", 70)
        .expect("release quarantine");
    assert_matches_scan(&reopened, &key_id3);
    assert_eq!(reopened.lookup_jack_key(&key_id3), JackKeyLookup::Absent);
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
    directory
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
fn failed_account_refresh_keeps_old_keys_and_next_refresh_restores_truth() {
    let tmp = TempDir::new().expect("tempdir");
    let directory = open_attached(&tmp);
    let user_id = user(&directory, "alice");
    let (kid1, key_id1) = enroll(&directory, "alice", 71);
    assert_matches_scan(&directory, &key_id1);

    directory.inject_jack_read_fault(true);
    let (_kid2, key_id2) = enroll(&directory, "alice", 72);
    assert_eq!(
        directory.jack_snapshot(),
        vec![(key_id1.clone(), user_id, kid1.clone())]
    );
    assert_eq!(directory.lookup_jack_key(&key_id1), JackKeyLookup::Absent);

    directory.inject_jack_read_fault(false);
    assert!(matches!(
        directory.lookup_jack_key(&key_id2),
        JackKeyLookup::One { .. }
    ));
    assert_matches_scan(&directory, &key_id1);
    assert_matches_scan(&directory, &key_id2);
    assert_eq!(directory.jack_snapshot().len(), 2);
}

#[test]
fn failed_refresh_on_duplicate_key_recovers_to_ambiguous_on_lookup() {
    let tmp = TempDir::new().expect("tempdir");
    let directory = open_attached(&tmp);
    let alice_id = user(&directory, "alice");
    let bob_id = user(&directory, "bob");
    let (public_key, key_id) = key(73);
    directory
        .enroll_auth_key(
            "alice",
            AuthKeyAlgorithm::Ed25519,
            &public_key,
            "one",
            "actor",
            1,
        )
        .expect("enroll alice");
    assert_matches_scan(&directory, &key_id);

    directory.inject_jack_read_fault(true);
    directory
        .enroll_auth_key(
            "bob",
            AuthKeyAlgorithm::Ed25519,
            &public_key,
            "two",
            "actor",
            1,
        )
        .expect("enroll bob");
    assert_eq!(directory.lookup_jack_key(&key_id), JackKeyLookup::Absent);

    directory.inject_jack_read_fault(false);
    let mut expected_ids = vec![alice_id, bob_id];
    expected_ids.sort_unstable();
    assert!(matches!(
        directory.lookup_jack_key(&key_id),
        JackKeyLookup::Ambiguous { ref user_ids } if user_ids == &expected_ids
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
