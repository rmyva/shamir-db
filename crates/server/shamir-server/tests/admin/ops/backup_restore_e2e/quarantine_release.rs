//! Post-restore credential quarantine e2e: after `restore::restore` login
//! is refused until the offline `quarantine_release::run` releases the
//! account with a new password; the snapshot's password stays dead, an
//! interrupted release changes nothing, a restored bootstrap-token record
//! cannot replace the new password, the release is audited and the data
//! written before the backup survives.

use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use zeroize::Zeroizing;

use shamir_connect::server::admin::UserDirectory;
use shamir_server::audit_appender::FjallAuditAppender;
use shamir_server::backup;
use shamir_server::quarantine_release::{self, QuarantineReleaseArgs, ReleaseError};
use shamir_server::restore;
use shamir_server::server_meta::ServerMetaStore;
use shamir_server::user_directory::FjallUserDirectory;
use shamir_server_security::auth_keys::AuthKeyAuditAction;

use super::common::{
    create_table_req, fast_kdf, launch, login, read_req, roundtrip, row_i64, row_str, write_row,
    FixtureRow,
};

/// Runs `login` in a detached task and asserts no session is granted:
/// the task must either panic (handshake/round-trip failure) or not
/// complete within the timeout.
async fn assert_login_refused(addr: std::net::SocketAddr, password: &[u8]) {
    let password = password.to_vec();
    let task = tokio::spawn(async move { login(addr, &password).await });
    let outcome = tokio::time::timeout(Duration::from_secs(15), task).await;
    // No session may be granted: the task either panics (handshake /
    // round-trip failure) or fails to complete within the timeout.
    match outcome {
        Err(_) => {}               // timeout: no session granted
        Ok(Err(_join_error)) => {} // login task panicked: refused
        Ok(Ok(_session)) => {
            panic!("login must be REFUSED while the credential quarantine is active")
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restore_quarantine_refuses_login_until_offline_release() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let password: &[u8] = b"quarantine release e2e password";
    let new_password: &[u8] = b"password chosen at the release";

    // ---- Boot #1: create + write one row ----
    let data_temp = tempfile::TempDir::new().unwrap();
    let data_dir = data_temp.path().to_path_buf();

    {
        let handle = launch(data_dir.clone(), 0, password).await;
        let addr = handle.first_tls_exporter_addr().unwrap();
        let (mut r, mut w, sid, dicts) = login(addr, password).await;

        let res = roundtrip(&create_table_req("qr_items"), sid, 1, &mut w, &mut r).await;
        assert!(
            matches!(res, shamir_server::db_handler::DbResponse::Batch { .. }),
            "create_table"
        );
        let res = write_row(
            &dicts,
            FixtureRow {
                table: "qr_items",
                sku: "KEEP",
                qty: 9,
            },
            sid,
            2,
            &mut w,
            &mut r,
        )
        .await;
        assert!(
            matches!(res, shamir_server::db_handler::DbResponse::Batch { .. }),
            "write"
        );

        let _ = w.shutdown().await;
        let mut tmp = [0u8; 1];
        let _ = r.read(&mut tmp).await;
        handle.shutdown().await;
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    // ---- Backup, then restore into the same data_dir ----
    let backup_dest = tempfile::TempDir::new().unwrap();
    let report = backup::backup(&data_dir, backup_dest.path()).expect("backup ok");
    assert!(
        report.files_copied > 0,
        "backup must copy at least one file"
    );
    let restore_report = restore::restore(&report.dest_dir, &data_dir, false).expect("restore ok");
    assert!(restore_report.files_restored > 0);

    // Directory-level proof, taken while the server is STOPPED (opening the
    // users fjall store would fail against a booted server): the SCRAM login
    // gate collapses the quarantined account into the unknown-user surface...
    let directory = FjallUserDirectory::open(data_dir.join("users")).expect("open users dir");
    assert!(
        directory.lookup_by_name("admin").is_none(),
        "quarantined admin must be invisible to the SCRAM login gate"
    );
    // ...and the credential metadata shows the quarantine directly.
    let metadata = directory
        .auth_credential_metadata("admin")
        .expect("metadata")
        .expect("admin credential metadata");
    assert!(metadata.credentials_quarantined, "restore must quarantine");
    drop(directory);

    // An entry left pending, as a restore of an older format leaves it: the
    // start below writes it.
    let pending = data_dir.join(restore::PENDING_AUDIT_FILE);
    let entry = restore::PendingRestoreAudit {
        snapshot: "planted".to_string(),
        files_restored: 1,
        users_quarantined: 1,
    };
    std::fs::write(&pending, rmp_serde::to_vec_named(&entry).expect("encode")).expect("plant");

    // ---- Boot #2: login must be REFUSED while quarantined ----
    {
        let handle = launch(data_dir.clone(), 0, password).await;
        let addr = handle.first_tls_exporter_addr().unwrap();

        // Real wire-level proof: a full SCRAM login gets no session.
        assert_login_refused(addr, password).await;

        handle.shutdown().await;
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    // ---- Offline release ----
    let args = QuarantineReleaseArgs {
        user: "admin".to_string(),
        actor: "test-operator".to_string(),
    };
    let interrupted = quarantine_release::run(&data_dir, &args, &fast_kdf(), || {
        Err(ReleaseError::NewPassword("could not be read"))
    });
    assert!(matches!(interrupted, Err(ReleaseError::NewPassword(_))));
    let directory = FjallUserDirectory::open(data_dir.join("users")).expect("open users dir");
    assert!(
        directory
            .auth_credential_metadata("admin")
            .expect("metadata")
            .expect("admin credential metadata")
            .credentials_quarantined,
        "an interrupted release must leave the account quarantined"
    );
    drop(directory);

    // A snapshot taken before the first token login restores an unused,
    // long-expired bootstrap-token record; the next boot's sweep would
    // randomize the password.
    {
        let meta = ServerMetaStore::open_or_init(data_dir.join("server_meta")).expect("meta");
        meta.set_bootstrap_token("admin", [0; 32], 1, data_dir.join("bootstrap_token.txt"))
            .expect("plant bootstrap record");
    }

    let release = quarantine_release::run(&data_dir, &args, &fast_kdf(), || {
        Ok(Zeroizing::new(new_password.to_vec()))
    })
    .expect("offline release succeeds");
    assert!(release.released, "the quarantined account must be released");

    // ---- Boot #3: only the new password logs in; the row survived ----
    {
        let handle = launch(data_dir.clone(), 0, password).await;
        let addr = handle.first_tls_exporter_addr().unwrap();
        assert_login_refused(addr, password).await;
        let (mut r, mut w, sid, dicts) = login(addr, new_password).await;

        let response = roundtrip(&read_req("qr_items", &dicts), sid, 1, &mut w, &mut r).await;
        let shamir_server::db_handler::DbResponse::Batch { response } = response else {
            panic!("restored repository did not open: {response:?}");
        };
        let rows = &response.results[&shamir_query_types::read::OpSlot(0)].records;
        assert_eq!(rows.len(), 1, "the pre-backup row must survive");
        assert_eq!(row_str(&rows[0], &dicts, "sku"), Some("KEEP"));
        assert_eq!(row_i64(&rows[0], &dicts, "qty"), Some(9));

        let _ = w.shutdown().await;
        let mut tmp = [0u8; 1];
        let _ = r.read(&mut tmp).await;
        handle.shutdown().await;
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    // The release is audited with the operator actor (checked after the
    // shutdown so the users fjall store is unlocked).
    let directory = FjallUserDirectory::open(data_dir.join("users")).expect("open users dir");
    let audit = directory
        .list_auth_key_audit_records()
        .expect("audit records");
    assert!(
        audit.iter().any(|record| {
            record.action == AuthKeyAuditAction::ReleaseQuarantine
                && record.actor == "test-operator"
        }),
        "release must be audited: {audit:?}"
    );
    drop(directory);
    // The server's chain takes it too; the boots above verified the chain the
    // release was appended to.
    let entries = FjallAuditAppender::read_log_for_verify(&data_dir).expect("server audit log");
    assert!(
        entries
            .iter()
            .any(|entry| entry.event == "release_quarantine" && entry.user == "admin"),
        "release must be in the server audit log"
    );
    // One from the restore, one from the pending entry the second boot wrote.
    let restores = entries.iter().filter(|entry| entry.event == "restore");
    assert_eq!(restores.count(), 2);
    assert!(!pending.exists());
}
