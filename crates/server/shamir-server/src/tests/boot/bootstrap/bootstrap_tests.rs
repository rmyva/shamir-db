use std::fs;
use std::path::PathBuf;

use shamir_connect::common::crypto::sha256;
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::common::scram::DerivedKeys;
use shamir_connect::common::time::UnixNanos;
use tempfile::TempDir;

use crate::bootstrap::{
    ensure_superuser, password_verifier, rotate_bootstrap_credential_to_random, BootstrapOutcome,
    BootstrapPolicy, BOOTSTRAP_TOKEN_FILE, DEFAULT_BOOTSTRAP_NAME,
};
use crate::config::KdfConfig;
use crate::server_meta::ServerMetaStore;
use crate::user_directory::FjallUserDirectory;
use shamir_connect::server::admin::UserDirectory;

fn fast_kdf() -> KdfParams {
    KdfParams {
        memory_kb: 19_456,
        time: 2,
        parallelism: 1,
        argon2_version: 0x13,
    }
}

/// A restored server boots with its admin still quarantined.
#[test]
fn quarantined_admin_still_counts_as_existing() {
    let dir = TempDir::new().unwrap();
    let user_dir = FjallUserDirectory::open(dir.path().join("users.redb")).unwrap();
    let ensure = || {
        ensure_superuser(
            &user_dir,
            dir.path(),
            DEFAULT_BOOTSTRAP_NAME,
            BootstrapPolicy::Password(b"hunter2"),
            &fast_kdf(),
        )
    };
    ensure().expect("create");
    user_dir
        .quarantine_all_credentials("restore", 1)
        .expect("quarantine");
    assert!(user_dir.lookup_by_name(DEFAULT_BOOTSTRAP_NAME).is_none());
    assert!(matches!(ensure(), Ok(BootstrapOutcome::AlreadyExists)));
}

#[test]
fn creates_then_idempotent() {
    let dir = TempDir::new().unwrap();
    let dir_path = dir.path();
    let user_dir = FjallUserDirectory::open(dir_path.join("users.redb")).unwrap();

    let r1 = ensure_superuser(
        &user_dir,
        dir_path,
        DEFAULT_BOOTSTRAP_NAME,
        BootstrapPolicy::Password(b"hunter2"),
        &fast_kdf(),
    )
    .unwrap();
    assert!(matches!(r1, BootstrapOutcome::Created { token: None, .. }));

    let r2 = ensure_superuser(
        &user_dir,
        dir_path,
        DEFAULT_BOOTSTRAP_NAME,
        BootstrapPolicy::Password(b"different-password"),
        &fast_kdf(),
    )
    .unwrap();
    assert!(
        matches!(r2, BootstrapOutcome::AlreadyExists),
        "second call must be a no-op even with different password"
    );

    let roles = user_dir
        .lookup_roles(DEFAULT_BOOTSTRAP_NAME)
        .expect("lookup_roles should not fail on a local redb")
        .expect("bootstrap user must exist after init");
    assert!(roles.iter().any(|r| r == "superuser"));
}

#[test]
fn random_token_writes_file() {
    let dir = TempDir::new().unwrap();
    let dir_path = dir.path();
    let user_dir = FjallUserDirectory::open(dir_path.join("users.redb")).unwrap();

    let r = ensure_superuser(
        &user_dir,
        dir_path,
        DEFAULT_BOOTSTRAP_NAME,
        BootstrapPolicy::RandomToken(None),
        &fast_kdf(),
    )
    .unwrap();
    match r {
        BootstrapOutcome::Created {
            token: Some(tok),
            token_path: Some(p),
        } => {
            assert_eq!(fs::read_to_string(p).unwrap(), tok);
            assert!(tok.len() >= 32, "token long enough");
        }
        other => panic!("expected Created with token, got {:?}", other),
    }
}

#[test]
fn random_token_writes_file_at_override_path() {
    // RI-9: `BootstrapPolicy::RandomToken(Some(override_path))` must write
    // the token file at `override_path`, NOT `data_dir/bootstrap_token.txt`
    // — the whole point of the override is to let operators point the
    // token at a tmpfs path outside `data_dir` (so `backup --to` never
    // captures it).
    let dir = TempDir::new().unwrap();
    let dir_path = dir.path();
    let user_dir = FjallUserDirectory::open(dir_path.join("users.redb")).unwrap();

    let override_dir = TempDir::new().unwrap();
    let override_path = override_dir.path().join("nested").join("token.txt");

    let r = ensure_superuser(
        &user_dir,
        dir_path,
        DEFAULT_BOOTSTRAP_NAME,
        BootstrapPolicy::RandomToken(Some(override_path.clone())),
        &fast_kdf(),
    )
    .unwrap();

    match r {
        BootstrapOutcome::Created {
            token: Some(tok),
            token_path: Some(p),
        } => {
            assert_eq!(
                p, override_path,
                "token must be written at the override path"
            );
            assert_eq!(fs::read_to_string(&p).unwrap(), tok);
        }
        other => panic!("expected Created with token, got {:?}", other),
    }

    let default_path = dir_path.join(crate::bootstrap::BOOTSTRAP_TOKEN_FILE);
    assert!(
        !default_path.exists(),
        "default data_dir token path must NOT be written when an override is given"
    );
}

#[test]
fn derived_keys_match_real_login_flow() {
    // Sanity: the persisted stored_key must equal what a fresh client
    // would derive from the same password+salt+kdf — i.e. the SCRAM
    // verify step would succeed. We don't run the whole protocol here;
    // we just check key derivation symmetry.
    let dir = TempDir::new().unwrap();
    let dir_path = dir.path();
    let user_dir = FjallUserDirectory::open(dir_path.join("users.redb")).unwrap();

    let pw = b"correct horse battery staple";
    ensure_superuser(
        &user_dir,
        dir_path,
        "alice",
        BootstrapPolicy::Password(pw),
        &fast_kdf(),
    )
    .unwrap();

    let stored = user_dir.lookup_by_name("alice").unwrap();
    let redo = DerivedKeys::derive(pw, &stored.salt, &stored.kdf_params).unwrap();
    assert_eq!(
        redo.stored_key.0, stored.stored_key.0,
        "stored_key must round-trip through ensure_superuser"
    );
}

/// CR-A6 unit coverage: [`rotate_bootstrap_credential_to_random`] must
/// replace BOTH the salt and the `stored_key` with fresh values, so the
/// original bootstrap token (used as the password here) no longer verifies
/// against the post-rotation record.
#[tokio::test]
async fn rotate_bootstrap_credential_invalidates_old_password() {
    let dir = TempDir::new().unwrap();
    let dir_path = dir.path();
    let user_dir = FjallUserDirectory::open(dir_path.join("users.redb")).unwrap();
    let kdf = fast_kdf();

    let token = "the-bootstrap-token-used-as-a-password";
    ensure_superuser(
        &user_dir,
        dir_path,
        DEFAULT_BOOTSTRAP_NAME,
        BootstrapPolicy::Password(token.as_bytes()),
        &kdf,
    )
    .unwrap();

    let before = user_dir.lookup_by_name(DEFAULT_BOOTSTRAP_NAME).unwrap();
    assert!(
        DerivedKeys::derive(token.as_bytes(), &before.salt, &before.kdf_params)
            .map(|d| d.stored_key.0 == before.stored_key.0)
            .unwrap_or(false),
        "sanity: the token must verify BEFORE rotation"
    );

    let now_ns = UnixNanos::now().as_u64();
    rotate_bootstrap_credential_to_random(&user_dir, DEFAULT_BOOTSTRAP_NAME, kdf, now_ns)
        .await
        .expect("rotation must succeed");

    let after = user_dir.lookup_by_name(DEFAULT_BOOTSTRAP_NAME).unwrap();
    assert_ne!(
        before.salt, after.salt,
        "rotation must install a fresh random salt"
    );
    assert_ne!(
        before.stored_key.0, after.stored_key.0,
        "rotation must install a fresh random stored_key"
    );

    let would_still_verify = DerivedKeys::derive(token.as_bytes(), &after.salt, &after.kdf_params)
        .map(|d| d.stored_key.0 == after.stored_key.0)
        .unwrap_or(false);
    assert!(
        !would_still_verify,
        "the OLD token must no longer verify against the ROTATED record"
    );
}

/// F-3 regression: exercises the SAME "rotate-first → consume-on-success →
/// delete-file-last" ordering that `connection/handshake.rs` (first-login
/// path) and `server/server_server_launcher/launch.rs` (TTL sweep) both apply. Proves
/// that a rotation failure leaves the token metadata row ACTIVE (not
/// consumed) and the token file on disk, so a retry — once the user
/// directory has the user — correctly consumes + deletes.
///
/// This test calls `rotate_bootstrap_credential_to_random` directly (it is
/// `pub(crate)`) against a real `ServerMetaStore` + `FjallUserDirectory`,
/// replicating the exact three-step sequence the production code performs.
/// The full end-to-end sweep-path version lives in
/// `tests/bootstrap_token_lifecycle_e2e.rs::
///  ttl_sweep_rotation_failure_leaves_token_active_for_retry`.
#[tokio::test]
async fn f3_rotation_failure_leaves_token_active_then_retry_consumes() {
    let dir = TempDir::new().unwrap();
    let dir_path = dir.path();
    let meta = ServerMetaStore::open_or_init(dir_path.join("server_meta")).unwrap();
    let user_dir = FjallUserDirectory::open(dir_path.join("users.redb")).unwrap();
    let kdf = fast_kdf();

    let token_path: PathBuf = dir_path.join("bootstrap_token.txt");
    fs::write(&token_path, b"the-bootstrap-token").unwrap();
    meta.set_bootstrap_token(
        DEFAULT_BOOTSTRAP_NAME,
        sha256(b"the-bootstrap-token"),
        u64::MAX, // far-future expiry — the ordering is the same regardless
        token_path.clone(),
    )
    .unwrap();
    assert!(meta.bootstrap_token_active());

    // --- Step 1: rotation FAILS (no "admin" user in the directory yet). ---
    // Per the F-3 reordering, the caller must NOT consume the token or
    // delete the file — leave them for a retry.
    let rotate_err = rotate_bootstrap_credential_to_random(
        &user_dir,
        DEFAULT_BOOTSTRAP_NAME,
        kdf,
        UnixNanos::now().as_u64(),
    )
    .await;
    assert!(
        rotate_err.is_err(),
        "rotation must fail when the user does not exist in the directory"
    );

    // The caller (handshake / sweep code) sees the Err and skips consume +
    // delete. Assert the token is still fully intact.
    assert!(
        meta.bootstrap_token_active(),
        "F-3: token must stay ACTIVE after rotation failure — not consumed"
    );
    assert!(
        token_path.exists(),
        "F-3: token file must NOT be deleted after rotation failure"
    );
    assert_eq!(
        meta.bootstrap_username().as_deref(),
        Some(DEFAULT_BOOTSTRAP_NAME),
        "F-3: bootstrap username must survive a rotation failure"
    );

    // --- Step 2: create the user, then retry — rotation now succeeds. ---
    ensure_superuser(
        &user_dir,
        dir_path,
        DEFAULT_BOOTSTRAP_NAME,
        BootstrapPolicy::Password(b"some-password"),
        &kdf,
    )
    .unwrap();

    let rotate_ok = rotate_bootstrap_credential_to_random(
        &user_dir,
        DEFAULT_BOOTSTRAP_NAME,
        kdf,
        UnixNanos::now().as_u64(),
    )
    .await;
    assert!(
        rotate_ok.is_ok(),
        "rotation must succeed once the user exists"
    );

    // Per the F-3 reordering: on rotate success, read the token path
    // BEFORE consume, then consume, then delete the file.
    let path_before_consume = meta.bootstrap_token_path();
    assert_eq!(
        path_before_consume.as_ref(),
        Some(&token_path),
        "token path must still be readable before consume"
    );
    meta.consume_bootstrap_token().unwrap();
    if let Some(p) = path_before_consume {
        let _ = fs::remove_file(&p);
    }

    assert!(
        !meta.bootstrap_token_active(),
        "F-3: token must be CONSUMED after successful rotation"
    );
    assert!(
        !token_path.exists(),
        "F-3: token file must be DELETED after successful rotation"
    );
}

/// The rotation must not end the session that just logged in with the token.
#[tokio::test]
async fn rotation_keeps_the_token_session_valid() {
    let dir = TempDir::new().unwrap();
    let user_dir = FjallUserDirectory::open(dir.path().join("users.redb")).unwrap();
    let kdf = fast_kdf();
    ensure_superuser(
        &user_dir,
        dir.path(),
        DEFAULT_BOOTSTRAP_NAME,
        BootstrapPolicy::Password(b"the-bootstrap-token"),
        &kdf,
    )
    .unwrap();
    let user_id = user_dir.user_id(DEFAULT_BOOTSTRAP_NAME).unwrap();
    let before = user_dir.state_by_user_id(&user_id).unwrap();

    rotate_bootstrap_credential_to_random(
        &user_dir,
        DEFAULT_BOOTSTRAP_NAME,
        kdf,
        UnixNanos::now().as_u64(),
    )
    .await
    .expect("rotation must succeed");

    let after = user_dir.state_by_user_id(&user_id).unwrap();
    assert_eq!(after.credential_epoch, before.credential_epoch);
    assert_eq!(
        after.tickets_invalid_before_ns,
        before.tickets_invalid_before_ns
    );
}

/// A start under another name must not add a second superuser, whatever the
/// existing one's login state.
#[test]
fn a_directory_with_a_superuser_gets_no_second_one() {
    let dir = TempDir::new().unwrap();
    let user_dir = FjallUserDirectory::open(dir.path().join("users.redb")).unwrap();
    let ensure = |name: &str, policy: BootstrapPolicy<'_>| {
        ensure_superuser(&user_dir, dir.path(), name, policy, &fast_kdf()).expect("ensure")
    };
    ensure("alice", BootstrapPolicy::Password(b"alice-password"));
    user_dir
        .quarantine_all_credentials("restore", 1)
        .expect("quarantine");
    for policy in [
        BootstrapPolicy::Password(b"other-password"),
        BootstrapPolicy::RandomToken(None),
    ] {
        match ensure(DEFAULT_BOOTSTRAP_NAME, policy) {
            BootstrapOutcome::SuperuserExists { names, .. } => assert_eq!(names, ["alice"]),
            other => panic!("expected SuperuserExists, got {other:?}"),
        }
    }
    assert!(user_dir.has_superuser());
    assert!(!dir.path().join(BOOTSTRAP_TOKEN_FILE).exists());
}

/// The token cannot be written: no account may stay behind that nobody can log
/// in to, and the next start creates it.
#[test]
fn a_token_that_cannot_be_written_leaves_no_account() {
    let dir = TempDir::new().unwrap();
    let user_dir = FjallUserDirectory::open(dir.path().join("users.redb")).unwrap();
    let ensure = |token_path: PathBuf| {
        ensure_superuser(
            &user_dir,
            dir.path(),
            DEFAULT_BOOTSTRAP_NAME,
            BootstrapPolicy::RandomToken(Some(token_path)),
            &fast_kdf(),
        )
    };
    let occupied = dir.path().join("a_directory");
    fs::create_dir(&occupied).unwrap();
    ensure(occupied).expect_err("a directory cannot become the token file");
    assert!(user_dir.user_id(DEFAULT_BOOTSTRAP_NAME).is_none());

    let path = dir.path().join("token");
    fs::write(&path, b"left by a start that stopped").unwrap();
    ensure(path.clone()).expect_err("an existing secret file is never overwritten");
    assert_eq!(fs::read(&path).unwrap(), b"left by a start that stopped");
    assert!(user_dir.user_id(DEFAULT_BOOTSTRAP_NAME).is_none());
    fs::remove_file(&path).unwrap();

    let created = ensure(path.clone()).expect("the next start");
    let BootstrapOutcome::Created {
        token: Some(token), ..
    } = created
    else {
        panic!("expected a new account, got {created:?}");
    };
    assert_eq!(fs::read_to_string(&path).unwrap(), token);
}

/// A failed account fsync leaves both the account's only working token file
/// and its already-committed token lifecycle metadata available for recovery.
#[test]
fn a_first_superuser_whose_flush_fails_keeps_usable_token_and_record() {
    let dir = TempDir::new().unwrap();
    let user_dir = FjallUserDirectory::open(dir.path().join("users.redb")).unwrap();
    let meta = ServerMetaStore::open_or_init(dir.path().join("server_meta")).unwrap();
    let token_path = dir.path().join(BOOTSTRAP_TOKEN_FILE);

    user_dir.inject_persist_fault(true);
    let failed = crate::bootstrap::ensure_superuser_with_token_record(
        &user_dir,
        dir.path(),
        DEFAULT_BOOTSTRAP_NAME,
        BootstrapPolicy::RandomToken(None),
        &fast_kdf(),
        &meta,
        100,
    );
    assert!(failed.is_err());
    user_dir.inject_persist_fault(false);

    let existing = user_dir
        .lookup_by_name(DEFAULT_BOOTSTRAP_NAME)
        .expect("existing account");
    let token_password =
        fs::read(&token_path).expect("token survives committed account flush failure");
    let (recorded_path, recorded_hash) = meta
        .bootstrap_token_file_record()
        .expect("read committed token record")
        .expect("token record survives account flush failure");
    assert_eq!(recorded_path, token_path);
    assert_eq!(recorded_hash, sha256(&token_password));
    assert!(meta.bootstrap_token_active());
    let by_token = DerivedKeys::derive(&token_password, &existing.salt, &existing.kdf_params)
        .expect("derive token");
    assert_eq!(existing.stored_key.0, by_token.stored_key.0);

    let next_boot = ensure_superuser(
        &user_dir,
        dir.path(),
        DEFAULT_BOOTSTRAP_NAME,
        BootstrapPolicy::Password(b"different-password"),
        &fast_kdf(),
    )
    .expect("idempotent bootstrap");
    assert!(matches!(next_boot, BootstrapOutcome::AlreadyExists));
    assert_eq!(fs::read(&token_path).unwrap(), token_password);
}

/// A stale token row is replaced only after proving its tracked file still
/// matches the record. Unrelated contents and a live token owner remain intact.
#[test]
fn orphan_token_restart_replaces_only_its_matching_file_and_record() {
    let dir = TempDir::new().unwrap();
    let user_dir = FjallUserDirectory::open(dir.path().join("users.redb")).unwrap();
    let meta = ServerMetaStore::open_or_init(dir.path().join("server_meta")).unwrap();
    let token_path = dir.path().join(BOOTSTRAP_TOKEN_FILE);

    // Seed an orphaned record from an account removed after a previous boot.
    let old_token = "A".repeat(43);
    fs::write(&token_path, old_token.as_bytes()).expect("seed token file");
    meta.set_bootstrap_token(
        "removed-user",
        sha256(old_token.as_bytes()),
        u64::MAX,
        token_path.clone(),
    )
    .expect("seed orphan token record");

    // A mismatching file is not ours to delete, and the record remains intact.
    fs::write(&token_path, b"operator-owned replacement").expect("replace with unrelated file");
    let refused = crate::bootstrap::ensure_superuser_with_token_record(
        &user_dir,
        dir.path(),
        "replacement-admin",
        BootstrapPolicy::RandomToken(None),
        &fast_kdf(),
        &meta,
        100,
    );
    assert!(matches!(
        refused,
        Err(crate::bootstrap::BootstrapError::TokenOutstanding(_))
    ));
    assert_eq!(
        fs::read(&token_path).unwrap(),
        b"operator-owned replacement"
    );
    assert_eq!(meta.bootstrap_username().as_deref(), Some("removed-user"));
    let tracked = meta
        .bootstrap_token_file_record()
        .expect("orphan token record remains readable")
        .expect("orphan token record remains active");
    assert_eq!(tracked.0, token_path);
    assert_eq!(tracked.1, sha256(old_token.as_bytes()));
    assert!(meta.bootstrap_token_active());
    assert!(user_dir.user_id("replacement-admin").is_none());

    // Restoring the exact file proves it belongs to the orphan record. A new
    // token may then replace that file and its lifecycle record as one restart.
    fs::write(&token_path, old_token.as_bytes()).expect("restore matching token file");
    let created = crate::bootstrap::ensure_superuser_with_token_record(
        &user_dir,
        dir.path(),
        "replacement-admin",
        BootstrapPolicy::RandomToken(None),
        &fast_kdf(),
        &meta,
        200,
    )
    .expect("replace the orphaned token");
    let BootstrapOutcome::Created {
        token: Some(new_token),
        token_path: Some(new_path),
    } = created
    else {
        panic!("expected replacement account, got {created:?}");
    };
    assert_eq!(new_path, token_path);
    assert_ne!(new_token.as_bytes(), old_token.as_bytes());
    assert_eq!(fs::read(&token_path).unwrap(), new_token.as_bytes());
    assert_eq!(
        meta.bootstrap_username().as_deref(),
        Some("replacement-admin")
    );
    let (recorded_path, recorded_hash) = meta
        .bootstrap_token_file_record()
        .expect("read replacement token record")
        .expect("replacement record is active");
    assert_eq!(recorded_path, token_path);
    assert_eq!(recorded_hash, sha256(new_token.as_bytes()));
    let replacement_record_before = (recorded_path.clone(), recorded_hash);
    assert!(meta.bootstrap_token_active());
    assert!(user_dir.user_id("replacement-admin").is_some());

    // After the restart replaces a dead owner, this matching live owner must
    // not have its new token file or record touched by another bootstrap.
    let record_before = fs::read(&token_path).unwrap();
    let live_refused = crate::bootstrap::ensure_superuser_with_token_record(
        &user_dir,
        dir.path(),
        "second-admin",
        BootstrapPolicy::RandomToken(None),
        &fast_kdf(),
        &meta,
        300,
    );
    assert!(matches!(
        live_refused,
        Ok(BootstrapOutcome::SuperuserExists { names, .. }) if names == ["replacement-admin"]
    ));
    assert_eq!(fs::read(&token_path).unwrap(), record_before);
    assert_eq!(
        meta.bootstrap_token_file_record().unwrap(),
        Some(replacement_record_before)
    );
    assert_eq!(
        meta.bootstrap_username().as_deref(),
        Some("replacement-admin")
    );
    assert!(user_dir.user_id("second-admin").is_none());
}

/// A pre-existing token path and an outstanding token belonging to another
/// account are never replaced by bootstrap.
#[test]
fn bootstrap_does_not_replace_existing_token_material() {
    let dir = TempDir::new().unwrap();
    let user_dir = FjallUserDirectory::open(dir.path().join("users.redb")).unwrap();
    let meta = ServerMetaStore::open_or_init(dir.path().join("server_meta")).unwrap();
    let token_path = dir.path().join(BOOTSTRAP_TOKEN_FILE);
    fs::write(&token_path, b"operator-owned").expect("seed file");

    let failed = crate::bootstrap::ensure_superuser_with_token_record(
        &user_dir,
        dir.path(),
        DEFAULT_BOOTSTRAP_NAME,
        BootstrapPolicy::RandomToken(None),
        &fast_kdf(),
        &meta,
        100,
    );
    assert!(failed.is_err());
    assert_eq!(fs::read(&token_path).unwrap(), b"operator-owned");
    assert!(!meta.bootstrap_token_active());
}

/// Imported disabled identities are included in the bootstrap warning names.
#[test]
fn bootstrap_outcome_includes_disabled_import_names() {
    let dir = TempDir::new().unwrap();
    let user_dir = FjallUserDirectory::open(dir.path().join("users.redb")).unwrap();
    user_dir
        .insert_superuser(
            "Admin".into(),
            password_verifier(b"legacy", &fast_kdf()).unwrap(),
        )
        .expect("seed legacy superuser");
    user_dir
        .insert_disabled_import("imported-owner".into(), None)
        .expect("seed disabled import");

    let outcome = ensure_superuser(
        &user_dir,
        dir.path(),
        DEFAULT_BOOTSTRAP_NAME,
        BootstrapPolicy::Password(b"unused"),
        &fast_kdf(),
    )
    .expect("outcome");
    assert!(matches!(
        outcome,
        BootstrapOutcome::SuperuserExists {
            names,
            disabled_names,
            non_login_names,
        } if names == ["Admin", "imported-owner"]
            && disabled_names == ["imported-owner"]
            && non_login_names == ["Admin"]
    ));
    assert!(user_dir.has_superuser());
}

/// A first-superuser commit that fails before writing removes the token file
/// and token metadata; the next attempt can create the account.
#[test]
fn a_first_superuser_that_cannot_be_stored_leaves_nothing() {
    let dir = TempDir::new().unwrap();
    let user_dir = FjallUserDirectory::open(dir.path().join("users.redb")).unwrap();
    let ensure = || {
        ensure_superuser(
            &user_dir,
            dir.path(),
            DEFAULT_BOOTSTRAP_NAME,
            BootstrapPolicy::RandomToken(None),
            &fast_kdf(),
        )
    };
    let token_file = dir.path().join(BOOTSTRAP_TOKEN_FILE);

    user_dir.inject_commit_fault(true);
    ensure().expect_err("the write fails");
    user_dir.inject_commit_fault(false);
    assert!(user_dir.user_id(DEFAULT_BOOTSTRAP_NAME).is_none());
    assert!(!token_file.exists());

    assert!(matches!(
        ensure(),
        Ok(BootstrapOutcome::Created {
            token: Some(_),
            token_path: Some(_),
        })
    ));
    assert!(user_dir.has_superuser());
}

/// A committed account's failed fsync preserves the usable token file, so a
/// later bootstrap cannot rotate it silently.
#[test]
fn a_first_superuser_whose_flush_fails_is_whole_and_keeps_its_token() {
    let dir = TempDir::new().unwrap();
    let user_dir = FjallUserDirectory::open(dir.path().join("users.redb")).unwrap();
    let meta = ServerMetaStore::open_or_init(dir.path().join("server_meta")).unwrap();
    let token_path = dir.path().join(BOOTSTRAP_TOKEN_FILE);
    let ensure = || {
        crate::bootstrap::ensure_superuser_with_token_record(
            &user_dir,
            dir.path(),
            DEFAULT_BOOTSTRAP_NAME,
            BootstrapPolicy::RandomToken(None),
            &fast_kdf(),
            &meta,
            100,
        )
    };
    user_dir.inject_persist_fault(true);
    ensure().expect_err("the flush fails");
    user_dir.inject_persist_fault(false);
    let existing = user_dir
        .lookup_by_name(DEFAULT_BOOTSTRAP_NAME)
        .expect("existing account");
    let token = fs::read(&token_path).expect("token file");
    let derived =
        DerivedKeys::derive(&token, &existing.salt, &existing.kdf_params).expect("derive token");
    assert_eq!(existing.stored_key.0, derived.stored_key.0);

    let next_boot = ensure_superuser(
        &user_dir,
        dir.path(),
        DEFAULT_BOOTSTRAP_NAME,
        BootstrapPolicy::Password(b"different-password"),
        &fast_kdf(),
    )
    .expect("existing bootstrap user is left alone");
    assert!(matches!(next_boot, BootstrapOutcome::AlreadyExists));
}

/// Bootstrap must not create a second, reachable administrator when a legacy
/// unloginable superuser already supplies the original overall protection.
#[test]
fn legacy_superuser_blocks_bootstrap_from_creating_another_right() {
    let dir = TempDir::new().unwrap();
    let user_dir = FjallUserDirectory::open(dir.path().join("users.redb")).unwrap();
    user_dir
        .insert_superuser(
            "Admin".into(),
            password_verifier(b"legacy", &fast_kdf()).unwrap(),
        )
        .expect("seed the pre-normalization legacy account");
    user_dir
        .insert_disabled_import("imported-owner".into(), None)
        .expect("seed disabled imported identity");

    let outcome = ensure_superuser(
        &user_dir,
        dir.path(),
        DEFAULT_BOOTSTRAP_NAME,
        BootstrapPolicy::Password(b"new-bootstrap-password"),
        &fast_kdf(),
    )
    .expect("bootstrap reports existing superuser");

    assert!(matches!(
        outcome,
        BootstrapOutcome::SuperuserExists {
            names,
            disabled_names,
            non_login_names,
        } if names == ["Admin", "imported-owner"]
            && disabled_names == ["imported-owner"]
            && non_login_names == ["Admin"]
    ));
    assert!(user_dir.has_superuser());
}

/// A pre-existing legacy superuser with a non-login-form name cannot be
/// bootstrapped, recovered, or silently hidden by skip-bootstrap advice.
#[test]
fn legacy_admin_is_reported_without_creating_a_login_form_account() {
    let dir = TempDir::new().unwrap();
    let users_path = dir.path().join("users");
    let user_dir = FjallUserDirectory::open(&users_path).unwrap();
    user_dir
        .insert_superuser(
            "Admin".into(),
            password_verifier(b"legacy", &fast_kdf()).unwrap(),
        )
        .expect("seed legacy admin");

    let outcome = ensure_superuser(
        &user_dir,
        dir.path(),
        "admin",
        BootstrapPolicy::Password(b"new-password"),
        &fast_kdf(),
    )
    .expect("bootstrap checks existing superusers");
    assert!(matches!(
        outcome,
        BootstrapOutcome::SuperuserExists {
            names,
            disabled_names,
            non_login_names,
        } if names == ["Admin"]
            && disabled_names.is_empty()
            && non_login_names == ["Admin"]
    ));
    assert_eq!(user_dir.user_id("admin"), None);
    assert_eq!(user_dir.superuser_names().unwrap(), ["Admin"]);
    let admin_id = user_dir.user_id("Admin").expect("legacy admin id");
    let before_state = user_dir
        .state_by_user_id(&admin_id)
        .expect("legacy admin state");
    let before_record = user_dir
        .lookup_by_name("Admin")
        .expect("legacy admin record");

    let config = KdfConfig {
        memory_kb: fast_kdf().memory_kb,
        time: fast_kdf().time,
        parallelism: fast_kdf().parallelism,
        argon2_version: fast_kdf().argon2_version,
    };
    let recovery_args = crate::boot::superuser_recovery::SuperuserRecoveryArgs {
        user: "Admin".into(),
        actor: "test-operator".into(),
    };
    let meta_path = dir.path().join("server_meta");
    let meta = ServerMetaStore::open_or_init(&meta_path).unwrap();
    let before_meta = (
        meta.created_at_ns(),
        meta.last_started_at_ns(),
        meta.bootstrap_token_active(),
        meta.bootstrap_username(),
        meta.bootstrap_token_file_record().unwrap(),
        meta.superuser_ever_existed(),
    );
    drop(meta);
    drop(user_dir);

    let refused =
        crate::boot::superuser_recovery::run(dir.path(), &recovery_args, &config, || true);
    assert!(matches!(
        refused,
        Err(crate::boot::superuser_recovery::RecoveryError::NonLoginFormAdmin(name)) if name == "Admin"
    ));

    let reopened_users = FjallUserDirectory::open(&users_path).unwrap();
    assert_eq!(reopened_users.user_id("Admin"), Some(admin_id));
    assert_eq!(reopened_users.user_id("admin"), None);
    assert_eq!(reopened_users.superuser_names().unwrap(), ["Admin"]);
    let after_state = reopened_users
        .state_by_user_id(&admin_id)
        .expect("legacy admin remains");
    assert_eq!(after_state.username, before_state.username);
    assert_eq!(after_state.roles, before_state.roles);
    assert_eq!(after_state.superuser, before_state.superuser);
    assert_eq!(after_state.replicator, before_state.replicator);
    assert_eq!(after_state.database, before_state.database);
    assert_eq!(after_state.credential_epoch, before_state.credential_epoch);
    assert_eq!(
        after_state.password_login_disabled,
        before_state.password_login_disabled
    );
    assert_eq!(
        after_state.credentials_quarantined,
        before_state.credentials_quarantined
    );
    assert_eq!(after_state.disabled, before_state.disabled);
    assert_eq!(
        after_state.tickets_invalid_before_ns,
        before_state.tickets_invalid_before_ns
    );
    let after_record = reopened_users
        .lookup_by_name("Admin")
        .expect("legacy admin record remains");
    assert_eq!(after_record.salt, before_record.salt);
    assert_eq!(after_record.stored_key.0, before_record.stored_key.0);
    assert_eq!(*after_record.server_key, *before_record.server_key);

    drop(reopened_users);
    let reopened_meta = crate::server_meta::open_existing(&meta_path).unwrap();
    assert_eq!(reopened_meta.created_at_ns(), before_meta.0);
    assert_eq!(reopened_meta.last_started_at_ns(), before_meta.1);
    assert_eq!(reopened_meta.bootstrap_token_active(), before_meta.2);
    assert_eq!(reopened_meta.bootstrap_username(), before_meta.3);
    assert_eq!(
        reopened_meta.bootstrap_token_file_record().unwrap(),
        before_meta.4
    );
    assert_eq!(reopened_meta.superuser_ever_existed(), before_meta.5);
}

/// What a start that stopped between two writes left behind in earlier versions:
/// the account is there and nobody is a superuser. The start says so, and a
/// different name creates the first superuser.
#[test]
fn an_account_without_any_superuser_is_reported_and_another_name_helps() {
    let dir = TempDir::new().unwrap();
    let user_dir = FjallUserDirectory::open(dir.path().join("users.redb")).unwrap();
    let ensure = |name: &str| {
        ensure_superuser(
            &user_dir,
            dir.path(),
            name,
            BootstrapPolicy::Password(b"hunter2"),
            &fast_kdf(),
        )
        .expect("ensure")
    };
    let half_made = password_verifier(b"lost", &fast_kdf()).unwrap();
    user_dir
        .insert(DEFAULT_BOOTSTRAP_NAME.to_string(), half_made)
        .unwrap();

    let outcome = ensure(DEFAULT_BOOTSTRAP_NAME);
    assert!(matches!(
        outcome,
        BootstrapOutcome::NoSuperuser {
            existing_name,
            login_form: true,
        } if existing_name == DEFAULT_BOOTSTRAP_NAME
    ));
    assert!(user_dir.user_id(DEFAULT_BOOTSTRAP_NAME).is_some());
    assert!(!user_dir.has_superuser(), "no right is given to it");

    assert!(matches!(ensure("rescue"), BootstrapOutcome::Created { .. }));
    assert_eq!(user_dir.superuser_names().unwrap(), ["rescue"]);
    assert!(matches!(
        ensure(DEFAULT_BOOTSTRAP_NAME),
        BootstrapOutcome::AlreadyExists
    ));
}

/// The login looks for the common form of a name, so the account is stored
/// under it, and a second start finds it.
#[test]
fn the_first_superuser_is_stored_under_the_name_a_login_uses() {
    let dir = TempDir::new().unwrap();
    let user_dir = FjallUserDirectory::open(dir.path().join("users.redb")).unwrap();
    let ensure = |name: &str| {
        ensure_superuser(
            &user_dir,
            dir.path(),
            name,
            BootstrapPolicy::Password(b"hunter2"),
            &fast_kdf(),
        )
    };

    assert!(matches!(
        ensure("Admin"),
        Ok(BootstrapOutcome::Created { .. })
    ));
    assert_eq!(user_dir.superuser_names().unwrap(), ["admin"]);
    assert!(matches!(
        ensure("ADMIN"),
        Ok(BootstrapOutcome::AlreadyExists)
    ));
    assert!(ensure("").is_err(), "no login can have this name");
}
