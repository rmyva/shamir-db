//! Superuser recovery on a stopped data directory, both privilege answers.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use clap::{CommandFactory, Parser};
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::common::scram::DerivedKeys;
use shamir_connect::server::admin::UserDirectory;
use shamir_connect::server::audit_chain::AuditChain;
use shamir_connect::server::user_record::UserRecord;
use shamir_query_types::auth::auth_key::AuthKeyAlgorithm;
use shamir_server_security::auth_keys::AuthKeyAuditAction;
use shamir_sync::format_stamp::StampError;
use tempfile::TempDir;

use crate::audit_appender::FjallAuditAppender;
use crate::bootstrap::{is_token_file_of, password_verifier, BOOTSTRAP_TOKEN_FILE};
use crate::config::KdfConfig;
use crate::server::{Cli, Subcmd};
use crate::server_meta::ServerMetaStore;
use crate::superuser_recovery::{run, RecoveryError, SuperuserRecoveryArgs};
use crate::tests::boot::format_stamp::support::{
    assert_jack_lookups_match_records, jack_fixture_keys, write_newer_stamp, DirSnapshot,
};
use crate::user_directory::FjallUserDirectory;

pub(super) fn kdf_config() -> KdfConfig {
    KdfConfig {
        memory_kb: 19_456,
        time: 2,
        parallelism: 1,
        argon2_version: 0x13,
    }
}

fn kdf_params() -> KdfParams {
    let kdf = kdf_config();
    KdfParams {
        memory_kb: kdf.memory_kb,
        time: kdf.time,
        parallelism: kdf.parallelism,
        argon2_version: kdf.argon2_version,
    }
}

pub(super) fn args(user: &str) -> SuperuserRecoveryArgs {
    SuperuserRecoveryArgs {
        user: user.to_string(),
        actor: "test-operator".to_string(),
    }
}

fn users(data_dir: &Path) -> FjallUserDirectory {
    FjallUserDirectory::open(data_dir.join("users")).expect("users")
}

fn meta(data_dir: &Path) -> ServerMetaStore {
    ServerMetaStore::open_or_init(data_dir.join("server_meta")).expect("server_meta")
}

fn record(data_dir: &Path, name: &str) -> UserRecord {
    users(data_dir).lookup_by_name(name).expect("account")
}

fn fixture_keys() -> [[u8; 32]; 1] {
    jack_fixture_keys(&[7]).try_into().expect("one fixture key")
}

/// Superusers `root` and `second`, plain user `reader`; `root` has active keys.
pub(super) fn data_dir() -> TempDir {
    let temp = TempDir::new().expect("tempdir");
    {
        let directory = users(temp.path());
        for name in ["root", "second", "reader"] {
            let verifier = password_verifier(b"some old password", &kdf_params()).expect("derive");
            directory
                .insert(name.to_string(), verifier)
                .expect("insert");
        }
        for name in ["root", "second"] {
            directory.set_superuser(name, true, 0).expect("superuser");
        }
        for public_key in jack_fixture_keys(&[7]) {
            directory
                .enroll_auth_key(
                    "root",
                    AuthKeyAlgorithm::Ed25519,
                    &public_key,
                    "recovery-key",
                    "root",
                    1,
                )
                .expect("key");
        }
    }
    drop(meta(temp.path()));
    temp
}

/// Every entry below `dir`; files with their bytes.
pub(super) fn snapshot(dir: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let mut out = BTreeMap::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(next) = pending.pop() {
        for entry in std::fs::read_dir(next).expect("read_dir") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                pending.push(path.clone());
                out.insert(path, None);
            } else {
                let bytes = std::fs::read(&path).expect("read");
                out.insert(path, Some(bytes));
            }
        }
    }
    out
}

#[test]
fn an_unprivileged_process_is_refused_and_nothing_changes() {
    let temp = data_dir();
    let before = snapshot(temp.path());

    let refused = run(temp.path(), &args("root"), &kdf_config(), || false);

    assert!(matches!(refused, Err(RecoveryError::NotPrivileged)));
    assert_eq!(snapshot(temp.path()), before);
}

#[test]
fn newer_format_refuses_recovery_without_changes() {
    let temp = data_dir();
    write_newer_stamp(temp.path());
    let before = DirSnapshot::take(temp.path());

    let refused = run(temp.path(), &args("root"), &kdf_config(), || true);

    assert!(
        matches!(
            refused,
            Err(RecoveryError::Format(StampError::NewerEpoch { .. }))
        ),
        "{refused:?}"
    );
    before.assert_unchanged(temp.path());
}

#[test]
fn a_privileged_run_resets_the_named_superuser_only() {
    let temp = data_dir();
    let keys = fixture_keys();
    let second = record(temp.path(), "second");
    let reader = record(temp.path(), "reader");
    let old_root = record(temp.path(), "root");
    let token_file = temp.path().join(BOOTSTRAP_TOKEN_FILE);
    let old_token = "C".repeat(43);
    std::fs::write(&token_file, old_token.as_bytes()).expect("tracked token file");
    meta(temp.path())
        .set_bootstrap_token(
            "root",
            shamir_connect::common::crypto::sha256(old_token.as_bytes()),
            u64::MAX,
            token_file.clone(),
        )
        .expect("tracked token record");

    let report = run(temp.path(), &args("root"), &kdf_config(), || true).expect("recovery");

    assert_eq!(report.user, "root");
    assert_eq!(report.revoked_keys, keys.len());
    assert!(!format!("{report:?}").contains(report.token.as_str()));
    assert!(!temp.path().join(BOOTSTRAP_TOKEN_FILE).exists());

    let root = record(temp.path(), "root");
    let by_token =
        DerivedKeys::derive(report.token.as_bytes(), &root.salt, &root.kdf_params).expect("derive");
    assert_eq!(root.stored_key.0, by_token.stored_key.0);
    assert!(root.tickets_invalid_before_ns > old_root.tickets_invalid_before_ns);
    for (name, before) in [("second", second), ("reader", reader)] {
        let after = record(temp.path(), name);
        assert_eq!(after.stored_key.0, before.stored_key.0, "{name}");
        assert_eq!(
            after.tickets_invalid_before_ns, before.tickets_invalid_before_ns,
            "{name}"
        );
    }
    {
        let directory = FjallUserDirectory::open(temp.path().join("users")).expect("reopen users");
        directory
            .attach_jack_key_index()
            .expect("attach Jack-key index");
        assert_jack_lookups_match_records(&directory, "root", &keys);
        assert!(!directory.password_chosen("root").expect("flag"));
        let auth_keys = directory.list_auth_keys("root").expect("keys");
        assert!(auth_keys.iter().all(|key| !key.is_active()));
        let audit = directory.list_auth_key_audit_records().expect("audit");
        let last = audit.last().expect("record");
        assert_eq!(last.action, AuthKeyAuditAction::RecoverSuperuser);
        assert_eq!(last.actor, "test-operator");
        assert_eq!(last.target_username, "root");
        assert_eq!(
            last.revoked_keys,
            Some(u64::try_from(keys.len()).expect("key count fits u64"))
        );
    }
    let token = meta(temp.path())
        .read_bootstrap_token_state(0)
        .expect("token record");
    assert!(token.active && !token.expired);
    assert_eq!(token.username.as_deref(), Some("root"));
}

/// Each recovery adds an intent and an outcome that verify against the chain
/// key and both anchors: the server's next recovery of the log accepts them.
#[test]
fn a_recovery_is_chained_into_the_server_audit_log() {
    let temp = data_dir();
    for _ in 0..2 {
        run(temp.path(), &args("root"), &kdf_config(), || true).expect("recovery");
    }

    let entries = FjallAuditAppender::read_log_for_verify(temp.path()).expect("audit log");
    let results: Vec<&str> = entries.iter().map(|entry| entry.result.as_str()).collect();
    assert_eq!(results, ["intent", "ok", "intent", "ok"]);
    for entry in &entries {
        assert_eq!(entry.event, "recover_superuser");
        assert_eq!(entry.transport, "offline");
        assert_eq!(entry.user, "root");
    }
    let (key, anchor) = {
        let meta = meta(temp.path());
        (
            meta.audit_chain_key().expect("key"),
            meta.audit_checkpoint(),
        )
    };
    AuditChain::verify_chain(&key, &entries).expect("unbroken chain");
    assert_eq!(anchor, Some((5, entries[3].hmac)));
    let (_, position) =
        FjallAuditAppender::open_recovered_strict(temp.path(), &key, anchor).expect("recovers");
    assert_eq!(position, (5, entries[3].hmac));
}

#[test]
fn a_tampered_audit_log_refuses_the_recovery() {
    let temp = data_dir();
    run(temp.path(), &args("root"), &kdf_config(), || true).expect("recovery");
    let log = temp.path().join("audit.log");
    let line = std::fs::read_to_string(&log).expect("read");
    std::fs::write(
        &log,
        line.replace("recover_superuser", "recover_superusers"),
    )
    .expect("tamper");
    let root = record(temp.path(), "root");

    let refused = run(temp.path(), &args("root"), &kdf_config(), || true);

    assert!(
        matches!(refused, Err(RecoveryError::Audit(_))),
        "{refused:?}"
    );
    assert_eq!(record(temp.path(), "root").stored_key.0, root.stored_key.0);
}

/// The history is verified before the token record of another account is
/// touched.
#[test]
fn a_broken_audit_log_leaves_another_accounts_expired_token_alone() {
    let temp = data_dir();
    run(temp.path(), &args("root"), &kdf_config(), || true).expect("recovery");
    std::fs::write(temp.path().join("audit.log"), "not an audit record\n").expect("tamper");
    meta(temp.path())
        .set_bootstrap_token("second", [0; 32], 1, temp.path().join(BOOTSTRAP_TOKEN_FILE))
        .expect("plant");
    let second = record(temp.path(), "second");

    let refused = run(temp.path(), &args("root"), &kdf_config(), || true);

    assert!(
        matches!(refused, Err(RecoveryError::Audit(_))),
        "{refused:?}"
    );
    assert_eq!(
        record(temp.path(), "second").stored_key.0,
        second.stored_key.0
    );
}

#[test]
fn only_an_existing_enabled_superuser_is_recovered() {
    let temp = data_dir();
    {
        let directory = users(temp.path());
        directory
            .insert_disabled_import("imported".to_string(), None)
            .expect("import");
        directory
            .set_superuser("imported", true, 0)
            .expect("superuser");
    }
    let reader = record(temp.path(), "reader");
    let recover = |user: &str| run(temp.path(), &args(user), &kdf_config(), || true);

    assert!(matches!(
        recover("nobody"),
        Err(RecoveryError::UnknownUser(_))
    ));
    assert!(matches!(
        recover("reader"),
        Err(RecoveryError::NotSuperuser(_))
    ));
    assert!(matches!(
        recover("imported"),
        Err(RecoveryError::Disabled(_))
    ));
    assert_eq!(
        record(temp.path(), "reader").stored_key.0,
        reader.stored_key.0
    );
    assert!(!meta(temp.path()).bootstrap_token_active());
}

/// The token record must name the account as the login does: the first login
/// ends the token by that name.
#[test]
fn a_superuser_is_recovered_under_its_stored_name() {
    let temp = data_dir();
    let token_file = temp.path().join(BOOTSTRAP_TOKEN_FILE);
    let old_token = "B".repeat(43);
    std::fs::write(&token_file, old_token.as_bytes()).expect("token file");
    meta(temp.path())
        .set_bootstrap_token(
            "root",
            shamir_connect::common::crypto::sha256(old_token.as_bytes()),
            u64::MAX,
            token_file.clone(),
        )
        .expect("token record");

    let report = run(temp.path(), &args("ROOT"), &kdf_config(), || true).expect("recovery");

    assert_eq!(report.user, "root");
    assert_eq!(
        meta(temp.path()).bootstrap_username().as_deref(),
        Some("root")
    );
    assert!(
        !token_file.exists(),
        "the replaced matching file is removed"
    );
    let entries = FjallAuditAppender::read_log_for_verify(temp.path()).expect("audit log");
    assert!(entries.iter().all(|entry| entry.user == "root"));
}

#[test]
fn recovery_replaces_an_orphaned_token_record_and_only_its_matching_file() {
    let temp = data_dir();
    let removed_user = "removed-user";
    let token_file = temp.path().join(BOOTSTRAP_TOKEN_FILE);
    let orphan_token = "A".repeat(43);
    std::fs::write(&token_file, orphan_token.as_bytes()).expect("orphan token file");
    meta(temp.path())
        .set_bootstrap_token(
            removed_user,
            shamir_connect::common::crypto::sha256(orphan_token.as_bytes()),
            1,
            token_file.clone(),
        )
        .expect("orphan record");

    let report = run(temp.path(), &args("root"), &kdf_config(), || true)
        .expect("recovery replaces orphan token record");
    assert_eq!(report.user, "root");
    assert_ne!(report.token.as_bytes(), orphan_token.as_bytes());
    assert!(!token_file.exists(), "the matched orphan file is retired");
    let tracked = meta(temp.path())
        .bootstrap_token_file_record()
        .expect("read new token record")
        .expect("new record is active");
    assert!(is_token_file_of(&tracked.0, temp.path()));
    assert_eq!(
        tracked.1,
        shamir_connect::common::crypto::sha256(report.token.as_bytes())
    );
    assert_eq!(
        meta(temp.path()).bootstrap_username().as_deref(),
        Some("root")
    );
}

/// The server was started with one spelling of the folder and the recovery
/// gets another one; or the folder was moved since.
#[test]
fn a_token_record_with_another_spelling_of_the_folder_is_taken() {
    let temp = data_dir();
    std::fs::create_dir(temp.path().join("sub")).expect("a folder to go through");
    let token_file = temp.path().join(BOOTSTRAP_TOKEN_FILE);
    let token = "D".repeat(43);
    let hash = shamir_connect::common::crypto::sha256(token.as_bytes());
    let spelled = temp
        .path()
        .join("sub")
        .join("..")
        .join(BOOTSTRAP_TOKEN_FILE);
    std::fs::write(&token_file, token.as_bytes()).expect("token file");
    meta(temp.path())
        .set_bootstrap_token("root", hash, u64::MAX, spelled)
        .expect("token record");
    run(temp.path(), &args("root"), &kdf_config(), || true).expect("another spelling");
    assert!(!token_file.exists(), "the replaced file is removed");

    let moved = temp.path().join("moved-away").join(BOOTSTRAP_TOKEN_FILE);
    meta(temp.path())
        .set_bootstrap_token("root", hash, u64::MAX, moved)
        .expect("token record");
    run(temp.path(), &args("root"), &kdf_config(), || true).expect("a folder that was moved");
}

#[test]
fn recovery_does_not_delete_unrelated_orphan_token_file() {
    let temp = data_dir();
    let token_file = temp.path().join(BOOTSTRAP_TOKEN_FILE);
    let orphan_token = "A".repeat(43);
    std::fs::write(&token_file, b"operator-owned file").expect("unrelated token file");
    meta(temp.path())
        .set_bootstrap_token(
            "removed-user",
            shamir_connect::common::crypto::sha256(orphan_token.as_bytes()),
            1,
            token_file.clone(),
        )
        .expect("orphan record");
    let root_before = record(temp.path(), "root");

    let refused = run(temp.path(), &args("root"), &kdf_config(), || true);
    assert!(matches!(refused, Err(RecoveryError::TokenFileMismatch(_))));
    assert_eq!(std::fs::read(&token_file).unwrap(), b"operator-owned file");
    assert_eq!(
        record(temp.path(), "root").stored_key.0,
        root_before.stored_key.0
    );
    assert_eq!(
        meta(temp.path()).bootstrap_username().as_deref(),
        Some("removed-user")
    );
}

#[test]
fn recovery_refuses_legacy_non_login_admin_without_side_effects() {
    let temp = data_dir();
    let token_before = meta(temp.path())
        .read_bootstrap_token_state(0)
        .expect("token state");
    let legacy = password_verifier(b"legacy password", &kdf_params()).expect("verifier");
    users(temp.path())
        .insert_superuser("Admin".into(), legacy)
        .expect("legacy admin");

    let legacy_before = record(temp.path(), "Admin");
    let refused = run(temp.path(), &args("Admin"), &kdf_config(), || true);

    assert!(matches!(
        refused,
        Err(RecoveryError::NonLoginFormAdmin(name)) if name == "Admin"
    ));
    let legacy_after = record(temp.path(), "Admin");
    assert_eq!(legacy_after.salt, legacy_before.salt);
    assert_eq!(legacy_after.stored_key.0, legacy_before.stored_key.0);
    let directory = users(temp.path());
    assert_eq!(
        directory.stored_name("Admin").unwrap().as_deref(),
        Some("Admin")
    );
    assert!(directory.stored_name("admin").unwrap().is_none());
    assert!(
        directory
            .state_by_user_id(&directory.user_id("Admin").expect("legacy ID remains"))
            .expect("legacy state remains")
            .superuser
    );
    let token_after = meta(temp.path())
        .read_bootstrap_token_state(0)
        .expect("token state unchanged");
    assert_eq!(token_after.active, token_before.active);
    assert_eq!(token_after.username, token_before.username);
    assert_eq!(token_after.expired, token_before.expired);
}

#[test]
fn a_directory_without_server_data_is_left_empty() {
    let temp = TempDir::new().expect("tempdir");

    let refused = run(temp.path(), &args("root"), &kdf_config(), || true);

    assert!(matches!(refused, Err(RecoveryError::NoServerData(_))));
    assert!(snapshot(temp.path()).is_empty());
}

#[test]
fn another_accounts_unused_token_is_never_turned_into_a_password() {
    let temp = data_dir();
    let plant = |expires_at_ns| {
        meta(temp.path())
            .set_bootstrap_token(
                "second",
                [0; 32],
                expires_at_ns,
                temp.path().join(BOOTSTRAP_TOKEN_FILE),
            )
            .expect("plant");
    };
    let second = record(temp.path(), "second");
    let root = record(temp.path(), "root");

    plant(u64::MAX);
    let refused = run(temp.path(), &args("root"), &kdf_config(), || true);
    assert!(
        matches!(&refused, Err(RecoveryError::TokenOutstanding(name)) if name == "second"),
        "{refused:?}"
    );
    assert_eq!(record(temp.path(), "root").stored_key.0, root.stored_key.0);

    plant(1);
    run(temp.path(), &args("root"), &kdf_config(), || true).expect("recovery");
    assert_ne!(
        record(temp.path(), "second").stored_key.0,
        second.stored_key.0,
        "the expired token must be ended before its record is replaced"
    );
    assert_eq!(
        meta(temp.path()).bootstrap_username().as_deref(),
        Some("root")
    );
}

#[test]
fn the_command_line_names_one_user() {
    let cli = Cli::try_parse_from([
        "shamir-server",
        "--config",
        "X",
        "recover-superuser",
        "--user",
        "root",
    ])
    .expect("parse");
    match cli.command {
        Some(Subcmd::RecoverSuperuser { user, actor }) => {
            assert_eq!(user, "root");
            assert_eq!(actor, "operator");
        }
        other => panic!("unexpected command: {other:?}"),
    }
}

/// No hidden switch: the command takes these two and nothing else, so only the
/// privilege check leads to the work.
#[test]
fn the_command_takes_no_hidden_argument() {
    let cli = Cli::command();
    let command = cli
        .find_subcommand("recover-superuser")
        .expect("subcommand");
    let names: Vec<&str> = command
        .get_arguments()
        .map(|argument| argument.get_id().as_str())
        .collect();
    assert_eq!(names, ["user", "actor"]);
}
