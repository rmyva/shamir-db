//! Audit/keyring isolation: a sibling legacy token store is never read or
//! modified by the directory, and neither public keys, proofs, signatures,
//! nor their hex leak into any `Debug` output or audit record.

use fjall::PersistMode;
use shamir_connect::common::credential::{HolderProof, UserSignature};
use shamir_query_types::auth::auth_key::AuthKeyAlgorithm;
use tempfile::TempDir;

use crate::auth_keys::audit::encode_auth_key_audit;
use crate::user_directory::FjallUserDirectory;

use super::support::{audit_len, keypair, new_directory, seed_user};

#[test]
fn old_mac_store_is_never_loaded() {
    let root = TempDir::new().expect("tempdir root");

    // Sibling legacy store with a hostile (non-msgpack) value.
    {
        let db = fjall::Database::builder(root.path().join("api_tokens"))
            .open()
            .expect("open legacy token store");
        let keyspace = db
            .keyspace("api_tokens_v1", fjall::KeyspaceCreateOptions::default)
            .expect("token keyspace");
        keyspace
            .insert(b"tok-1".as_slice(), b"not-valid-msgpack".as_slice())
            .expect("insert legacy token");
        db.persist(PersistMode::SyncAll).expect("persist token");
    }

    // The directory must open, seed, and enroll WITHOUT touching the sibling.
    let directory = FjallUserDirectory::open(root.path().join("users"))
        .expect("open directory next to token store");
    seed_user(&directory, "u");
    let outcome = directory
        .enroll_auth_key(
            "u",
            AuthKeyAlgorithm::Ed25519,
            &keypair(1).public_bytes(),
            "key",
            "alice",
            100,
        )
        .expect("enroll");
    assert!(outcome.created);
    assert_eq!(directory.list_auth_keys("u").expect("list").len(), 1);
    assert_eq!(audit_len(&directory), 1, "nothing from the token store");
    drop(directory);

    // The legacy store is byte-identical after the directory's lifetime.
    let db = fjall::Database::builder(root.path().join("api_tokens"))
        .open()
        .expect("reopen legacy token store");
    assert!(db.keyspace_exists("api_tokens_v1"));
    let keyspace = db
        .keyspace("api_tokens_v1", fjall::KeyspaceCreateOptions::default)
        .expect("token keyspace");
    let stored = keyspace
        .get(b"tok-1".as_slice())
        .expect("get token")
        .expect("present");
    assert_eq!(stored.as_ref(), b"not-valid-msgpack".as_slice());
    assert!(!db.keyspace_exists("api_tokens"));
    drop(db);

    // The directory's own DB never grew a token keyspace.
    let users_db = fjall::Database::builder(root.path().join("users"))
        .open()
        .expect("reopen users store");
    assert!(!users_db.keyspace_exists("api_tokens"));
    assert!(!users_db.keyspace_exists("api_tokens_v1"));
}

#[test]
fn keys_and_proofs_never_appear_in_debug_or_audit() {
    let (_tmp, directory) = new_directory();
    seed_user(&directory, "u");
    let public_bytes = keypair(0xAB).public_bytes();
    let hex_pub = hex::encode(public_bytes);

    let outcome = directory
        .enroll_auth_key(
            "u",
            AuthKeyAlgorithm::Ed25519,
            &public_bytes,
            "key",
            "alice",
            100,
        )
        .expect("enroll");

    let record_debug = format!("{:?}", outcome.key);
    assert!(
        !record_debug.contains(&hex_pub),
        "record Debug leaks public key"
    );
    assert!(record_debug.contains("<REDACTED>"));
    let outcome_debug = format!("{outcome:?}");
    assert!(
        !outcome_debug.contains(&hex_pub),
        "outcome Debug leaks public key"
    );
    let directory_debug = format!("{directory:?}");
    assert!(
        !directory_debug.contains(&hex_pub),
        "directory Debug leaks public key"
    );

    for record in directory.list_auth_key_audit_records().expect("audit") {
        let debug = format!("{record:?}");
        assert!(!debug.contains(&hex_pub), "audit Debug leaks public key");
        assert!(
            !debug.contains("signature"),
            "audit Debug leaks proof marker"
        );
        assert!(!debug.contains("proof"), "audit Debug leaks proof marker");
        let encoded = encode_auth_key_audit(&record).expect("encode audit");
        assert!(
            !encoded
                .windows(public_bytes.len())
                .any(|w| w == public_bytes),
            "audit encoding leaks raw public key"
        );
        assert!(
            !String::from_utf8_lossy(&encoded).contains(&hex_pub),
            "audit encoding leaks hex public key"
        );
    }

    // Lane-2 proof types stay redacted too.
    let mac_debug = format!("{:?}", HolderProof::Mac([9u8; 32]));
    assert!(mac_debug.contains("<REDACTED>"));
    assert!(!mac_debug.contains(&hex::encode([9u8; 32])));
    let signature_debug = format!("{:?}", UserSignature::from_bytes([8u8; 64]));
    assert!(signature_debug.contains("<REDACTED"));
    assert!(!signature_debug.contains(&hex::encode([8u8; 64])));
}
