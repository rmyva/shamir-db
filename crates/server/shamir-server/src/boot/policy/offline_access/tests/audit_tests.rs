//! A quarantine release is on record before it changes anything.

use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::server::admin::UserDirectory;
use shamir_query_types::auth::auth_key::AuthKeyAlgorithm;
use shamir_sync::format_stamp::migration::{JournalRecord, JournalWriter, JOURNAL_FILE_NAME};
use shamir_sync::format_stamp::{write_stamp, EpochPolicy, FormatStamp, StampError};
use tempfile::TempDir;
use zeroize::Zeroizing;

use crate::audit_appender::FjallAuditAppender;
use crate::bootstrap::password_verifier;
use crate::config::KdfConfig;
use crate::quarantine_release::{run, QuarantineReleaseArgs, ReleaseError};
use crate::server_meta::ServerMetaStore;
use crate::tests::boot::format_stamp::support::{
    assert_jack_lookups_match_records, jack_fixture_keys, write_newer_stamp, DirSnapshot,
};
use crate::user_directory::FjallUserDirectory;

fn kdf() -> KdfConfig {
    KdfConfig {
        memory_kb: 19_456,
        time: 2,
        parallelism: 1,
        argon2_version: 0x13,
    }
}

fn fixture_keys() -> [[u8; 32]; 2] {
    jack_fixture_keys(&[27, 28])
        .try_into()
        .expect("two fixture keys")
}

/// `admin` quarantined, with an unused bootstrap token and previously active keys.
fn quarantined() -> TempDir {
    let temp = TempDir::new().expect("tempdir");
    let kdf = kdf();
    let params = KdfParams {
        memory_kb: kdf.memory_kb,
        time: kdf.time,
        parallelism: kdf.parallelism,
        argon2_version: kdf.argon2_version,
    };
    {
        let directory = FjallUserDirectory::open(temp.path().join("users")).expect("users");
        let verifier = password_verifier(b"the snapshot password", &params).expect("derive");
        directory
            .insert("admin".to_string(), verifier)
            .expect("insert");
        for (index, public_key) in fixture_keys().iter().enumerate() {
            let enrolled = directory
                .enroll_auth_key(
                    "admin",
                    AuthKeyAlgorithm::Ed25519,
                    public_key,
                    &format!("release-key-{index}"),
                    "fixture",
                    1,
                )
                .expect("enroll fixture key");
            assert!(enrolled.key.is_active(), "fixture key starts active");
        }
        directory
            .quarantine_all_credentials("restore", 10)
            .expect("quarantine");
    }
    ServerMetaStore::open_or_init(temp.path().join("server_meta"))
        .expect("server_meta")
        .set_bootstrap_token(
            "admin",
            [0; 32],
            u64::MAX,
            temp.path().join("bootstrap_token.txt"),
        )
        .expect("token");
    temp
}

fn release(temp: &TempDir) -> Result<bool, ReleaseError> {
    let args = QuarantineReleaseArgs {
        user: "admin".to_string(),
        actor: "test-operator".to_string(),
    };
    run(temp.path(), &args, &kdf(), || {
        Ok(Zeroizing::new(b"chosen at the release".to_vec()))
    })
    .map(|report| report.released)
}

fn token_is_active(temp: &TempDir) -> bool {
    ServerMetaStore::open_or_init(temp.path().join("server_meta"))
        .expect("server_meta")
        .bootstrap_token_active()
}

#[test]
fn a_release_is_announced_and_then_confirmed() {
    let temp = quarantined();
    let keys = fixture_keys();

    assert!(release(&temp).expect("release"));

    let directory = FjallUserDirectory::open(temp.path().join("users")).expect("reopen users");
    directory
        .attach_jack_key_index()
        .expect("attach Jack-key index");
    assert_jack_lookups_match_records(&directory, "admin", &keys);
    drop(directory);

    let entries = FjallAuditAppender::read_log_for_verify(temp.path()).expect("audit log");
    let seen: Vec<(&str, &str)> = entries
        .iter()
        .map(|entry| (entry.event.as_str(), entry.result.as_str()))
        .collect();
    assert_eq!(
        seen,
        [
            ("release_quarantine", "intent"),
            ("release_quarantine", "ok")
        ]
    );
    assert!(!token_is_active(&temp));
}

#[test]
fn quarantine_release_refuses_active_newer_migration_before_password() {
    let temp = quarantined();
    write_stamp(
        temp.path(),
        &FormatStamp::with_epoch(
            EpochPolicy::compiled().current,
            env!("CARGO_PKG_VERSION"),
            0,
        ),
    )
    .expect("current stamp");
    let writer = JournalWriter::create(temp.path()).expect("journal");
    writer
        .append(&JournalRecord::ChainStarted {
            from_epoch: EpochPolicy::compiled().current,
            to_epoch: EpochPolicy::compiled().current + 1,
            binary_version: "test-migration".to_owned(),
            modules: vec!["next_epoch".to_owned()],
            unix_ms: 1,
        })
        .expect("active migration journal");
    drop(writer);
    let password_requested = std::cell::Cell::new(false);
    let args = QuarantineReleaseArgs {
        user: "admin".to_string(),
        actor: "test-operator".to_string(),
    };
    let before = token_is_active(&temp);
    let result = run(temp.path(), &args, &kdf(), || {
        password_requested.set(true);
        Ok(Zeroizing::new(b"chosen at the release".to_vec()))
    });

    assert!(
        matches!(
            result,
            Err(ReleaseError::FormatStamp(StampError::NewerEpoch { .. }))
        ),
        "{result:?}"
    );
    assert!(!password_requested.get());
    assert!(temp.path().join(JOURNAL_FILE_NAME).exists());
    assert_eq!(token_is_active(&temp), before);
}

#[test]
fn quarantine_release_refuses_newer_stamp_without_changes() {
    let temp = quarantined();
    write_newer_stamp(temp.path());
    let active = token_is_active(&temp);
    let before = DirSnapshot::take(temp.path());
    let args = QuarantineReleaseArgs {
        user: "admin".to_string(),
        actor: "test-operator".to_string(),
    };

    let result = run(temp.path(), &args, &kdf(), || {
        panic!("password must not be requested on format refusal")
    });

    assert!(
        matches!(
            result,
            Err(ReleaseError::FormatStamp(StampError::NewerEpoch { .. }))
        ),
        "newer stamp must specifically refuse as NewerEpoch: {result:?}"
    );
    // Opening the store below writes to it, so the directory is compared first.
    before.assert_unchanged(temp.path());
    assert_eq!(token_is_active(&temp), active);
}

#[test]
fn a_broken_audit_log_refuses_the_release_before_it_changes_anything() {
    let temp = quarantined();
    std::fs::write(temp.path().join("audit.log"), "not an audit record\n").expect("tamper");

    let refused = release(&temp);

    assert!(
        matches!(refused, Err(ReleaseError::Audit(_))),
        "{refused:?}"
    );
    assert!(token_is_active(&temp));
}
