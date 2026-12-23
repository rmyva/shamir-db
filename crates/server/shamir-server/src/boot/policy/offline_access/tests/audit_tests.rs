//! A quarantine release is on record before it changes anything.

use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::server::admin::UserDirectory;
use tempfile::TempDir;
use zeroize::Zeroizing;

use crate::audit_appender::FjallAuditAppender;
use crate::bootstrap::password_verifier;
use crate::config::KdfConfig;
use crate::quarantine_release::{run, QuarantineReleaseArgs, ReleaseError};
use crate::server_meta::ServerMetaStore;
use crate::user_directory::FjallUserDirectory;

fn kdf() -> KdfConfig {
    KdfConfig {
        memory_kb: 19_456,
        time: 2,
        parallelism: 1,
        argon2_version: 0x13,
    }
}

/// `admin` quarantined, with an unused bootstrap token.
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
        directory
            .quarantine_all_credentials("restore", 1)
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

    assert!(release(&temp).expect("release"));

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
