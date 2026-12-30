//! Regression coverage for the Jack answer public-key command.

use tempfile::TempDir;

use crate::server_meta::{open_existing, ServerMetaStore};

use super::{run, JackPublicKeyError, JackPublicKeyReport};

#[test]
fn creates_an_independent_answer_seed_once_and_survives_reopen() {
    let temp = TempDir::new().expect("tempdir");
    let store = ServerMetaStore::open_or_init(temp.path().join("server_meta")).expect("meta");
    assert!(!store.has_jack_answer_seed().expect("absent"));
    let identity = store.identity_state().expect("identity").current_pub();
    drop(store);

    let first = run(temp.path()).expect("first public key");
    let reopened = open_existing(temp.path().join("server_meta")).expect("reopen");
    let keypair = reopened.jack_answer_key().expect("persisted keypair");
    let second_public = keypair.public_bytes();
    let debug = format!("{keypair:?}");
    assert!(
        debug.contains("<REDACTED:32>"),
        "Debug must use redacted key material"
    );
    assert!(!debug.contains(&hex::encode(first.public_key)));
    assert_eq!(first.public_key, second_public);
    assert_eq!(
        first.key_id,
        shamir_server_security::jack_key_id(&first.public_key)
    );
    assert_ne!(first.public_key, identity, "answer key must be independent");
    drop(keypair);
    drop(reopened);
    assert_eq!(run(temp.path()).expect("repeat"), first);
}

/// The clients of mcp-jack pin the base64url form without padding.
#[test]
fn the_key_is_shown_in_both_forms_beside_its_id() {
    let report = JackPublicKeyReport {
        public_key: [0xfb; 32],
        key_id: "the id".to_owned(),
    };
    let lines: Vec<String> = report.to_string().lines().map(str::to_owned).collect();
    assert_eq!(
        lines,
        [
            format!("public key: {}", "fb".repeat(32)),
            format!("public key (base64url): {}", "-_v7".repeat(10) + "-_s"),
            "key id: the id".to_owned(),
        ]
    );
}

#[test]
fn corrupt_seed_is_refused_and_legacy_open_does_not_create_it() {
    let temp = TempDir::new().expect("tempdir");
    let store = ServerMetaStore::open_or_init(temp.path().join("server_meta")).expect("meta");
    assert!(!store.has_jack_answer_seed().expect("absent"));
    drop(store);
    let legacy = open_existing(temp.path().join("server_meta")).expect("legacy open");
    assert!(!legacy.has_jack_answer_seed().expect("still absent"));
    legacy.set_raw_row_for_test("jack_answer_v1", b"hostile malformed row");
    drop(legacy);

    assert!(matches!(run(temp.path()), Err(JackPublicKeyError::Meta(_))));
}

#[test]
fn a_held_data_directory_is_refused() {
    let temp = TempDir::new().expect("tempdir");
    let _store = ServerMetaStore::open_or_init(temp.path().join("server_meta")).expect("meta");
    let lock = shamir_sync::durability::maintenance_lock::acquire_with(temp.path(), |_| {
        JackPublicKeyError::Locked(temp.path().to_path_buf())
    })
    .expect("lock");
    assert!(matches!(
        run(temp.path()),
        Err(JackPublicKeyError::Locked(_))
    ));
    drop(lock);
}
