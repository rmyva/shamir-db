//! What a restore leaves in the server audit log, and what it refuses to open.

use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use shamir_connect::common::crypto::StoredKey;
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::server::admin::UserDirectory;
use shamir_connect::server::audit_chain::AuditChain;
use shamir_connect::server::user_record::UserRecord;
use shamir_query_types::auth::auth_key::AuthKeyAlgorithm;
use tempfile::TempDir;
use zeroize::Zeroizing;

use crate::audit_appender::FjallAuditAppender;
use crate::backup::{backup, BackupError};
#[cfg(unix)]
use crate::restore::RestoreError;
use crate::restore::{restore_with_record, RestoreRecordError};
use crate::server_meta::ServerMetaStore;
use crate::tests::boot::format_stamp::support::{
    assert_jack_lookups_match_records, jack_fixture_keys,
};
use crate::user_directory::FjallUserDirectory;

use super::super::audit_record::OfflineAudit;

/// A data directory with server metadata and `entries` audit entries.
fn source(entries: usize) -> TempDir {
    let temp = TempDir::new().expect("tempdir");
    let data = temp.path().join("data");
    fs::create_dir(&data).expect("data");
    drop(ServerMetaStore::open_or_init(data.join("server_meta")).expect("server_meta"));
    for _ in 0..entries {
        OfflineAudit::open_in(&data)
            .expect("audit")
            .expect("metadata")
            .append("earlier", "root", &(), 1)
            .expect("append");
    }
    temp
}

/// A snapshot of `temp/data`; Windows releases the store locks late.
fn snapshot(temp: &Path) -> PathBuf {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match backup(&temp.join("data"), &temp.join("snapshots")) {
            Ok(report) => return report.dest_dir,
            Err(BackupError::SourceRunning(_)) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(error) => panic!("backup: {error}"),
        }
    }
}

/// The entries of the restored log verify and agree with both anchors.
fn verified_events(data: &Path) -> Vec<String> {
    let entries = FjallAuditAppender::read_log_for_verify(data).expect("audit log");
    let meta = ServerMetaStore::open_or_init(data.join("server_meta")).expect("server_meta");
    let key = meta.audit_chain_key().expect("key");
    AuditChain::verify_chain(&key, &entries).expect("unbroken chain");
    let tail = entries
        .last()
        .map(|entry| (entry.seq + 1, entry.hmac))
        .expect("an entry");
    assert_eq!(meta.audit_checkpoint(), Some(tail));
    FjallAuditAppender::open_recovered_strict(data, &key, Some(tail)).expect("recovers");
    entries.into_iter().map(|entry| entry.event).collect()
}

#[test]
fn a_restore_continues_the_audit_chain_of_the_snapshot() {
    for earlier in [0, 1] {
        let temp = source(earlier);
        let from = snapshot(temp.path());
        let data = temp.path().join("restored");

        let (_, unrecorded) = restore_with_record(&from, &data, true).expect("restore");

        assert!(unrecorded.is_none(), "{unrecorded:?}");
        let mut expected = vec!["earlier"; earlier];
        expected.push("restore");
        assert_eq!(verified_events(&data), expected);
    }
}

#[test]
fn a_restore_quarantines_enrolled_jack_keys_and_rebuilds_lookup() {
    let temp = source(0);
    let data = temp.path().join("data");
    let keys = jack_fixture_keys(&[17, 18]);
    {
        let directory = FjallUserDirectory::open(data.join("users")).expect("users");
        directory
            .insert(
                "admin".to_string(),
                UserRecord {
                    salt: [3; 16],
                    stored_key: StoredKey([4; 32]),
                    server_key: Zeroizing::new([5; 32]),
                    kdf_params: KdfParams::DEFAULT,
                    tickets_invalid_before_ns: 0,
                },
            )
            .expect("admin");
        for (index, public_key) in keys.iter().enumerate() {
            let enrolled = directory
                .enroll_auth_key(
                    "admin",
                    AuthKeyAlgorithm::Ed25519,
                    public_key,
                    &format!("restore-key-{index}"),
                    "fixture",
                    1,
                )
                .expect("enroll fixture key");
            assert!(enrolled.key.is_active(), "fixture key starts active");
        }
    }
    let from = snapshot(temp.path());
    let restored = temp.path().join("restored");

    let (report, unrecorded) = restore_with_record(&from, &restored, true).expect("restore");

    assert_eq!(report.users_quarantined, 1);
    assert!(unrecorded.is_none(), "{unrecorded:?}");
    let directory = FjallUserDirectory::open(restored.join("users")).expect("reopen users");
    directory
        .attach_jack_key_index()
        .expect("attach Jack-key index");
    assert_jack_lookups_match_records(&directory, "admin", &keys);
}

#[test]
fn a_broken_or_missing_snapshot_log_is_left_as_it_is() {
    for missing in [false, true] {
        let temp = source(1);
        let log = temp.path().join("data").join("audit.log");
        let tampered = fs::read_to_string(&log)
            .expect("read")
            .replace("earlier", "later");
        if missing {
            fs::remove_file(&log).expect("remove");
        } else {
            fs::write(&log, &tampered).expect("tamper");
        }
        let from = snapshot(temp.path());
        let data = temp.path().join("restored");

        let (report, unrecorded) = restore_with_record(&from, &data, true).expect("restore");

        assert!(report.files_restored > 0);
        assert!(
            matches!(unrecorded, Some(RestoreRecordError::Audit(_))),
            "missing: {missing}, {unrecorded:?}"
        );
        let restored = fs::read_to_string(data.join("audit.log")).ok();
        assert_eq!(restored, (!missing).then_some(tampered));
    }
}

#[test]
fn a_snapshot_without_server_metadata_has_no_chain_to_continue() {
    let temp = TempDir::new().expect("tempdir");
    fs::create_dir(temp.path().join("data")).expect("data");
    fs::write(temp.path().join("data").join("a.txt"), b"a").expect("file");
    let from = snapshot(temp.path());
    let data = temp.path().join("restored");

    let (_, unrecorded) = restore_with_record(&from, &data, true).expect("restore");

    assert!(
        matches!(unrecorded, Some(RestoreRecordError::NoServerMeta)),
        "{unrecorded:?}"
    );
    assert!(!data.join("audit.log").exists());
}

/// The probe runs as whoever restores, in a directory the server's account
/// controls: a link is not followed and a FIFO does not hang the command.
#[cfg(unix)]
#[test]
fn a_lock_that_is_not_a_regular_file_refuses_the_restore() {
    let temp = source(0);
    let from = snapshot(temp.path());
    let data = temp.path().join("data");
    let lock = data.join(".shamir.lock");
    let elsewhere = temp.path().join("elsewhere");
    fs::write(&elsewhere, b"").expect("file");

    let refused = |what: &str| {
        let result = restore_with_record(&from, &data, false);
        assert!(
            matches!(result, Err(RestoreError::Io(_))),
            "{what}: {result:?}"
        );
    };
    std::os::unix::fs::symlink(&elsewhere, &lock).expect("symlink");
    refused("link");
    fs::remove_file(&lock).expect("remove");
    assert!(std::process::Command::new("mkfifo")
        .arg(&lock)
        .status()
        .expect("mkfifo")
        .success());
    refused("fifo");
}

#[cfg(unix)]
fn mode(path: &Path) -> u32 {
    fs::metadata(path).expect("metadata").permissions().mode() & 0o7777
}

/// A snapshot and restored data hold the server's secrets, and no copy of a
/// file keeps set-uid, whenever the snapshot was taken.
#[cfg(unix)]
#[test]
fn snapshots_and_restored_data_are_their_owners_alone_without_set_uid() {
    let set_uid = || fs::Permissions::from_mode(0o4755);
    let temp = source(0);
    let tool = temp.path().join("data").join("tool");
    fs::write(&tool, b"#!").expect("file");
    fs::set_permissions(&tool, set_uid()).expect("chmod");

    let from = snapshot(temp.path());
    assert_eq!(mode(&from) & 0o077, 0);
    assert_eq!(mode(&from.join("tool")), 0o755);

    // As in a snapshot taken before copies dropped the bit.
    fs::set_permissions(from.join("tool"), set_uid()).expect("chmod");
    let data = temp.path().join("restored");
    restore_with_record(&from, &data, true).expect("restore");

    assert_eq!(mode(&data) & 0o077, 0);
    assert_eq!(mode(&data.join("tool")), 0o755);
}
