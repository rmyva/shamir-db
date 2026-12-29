//! RI-11: full restore-CLI flow — manifest verify, atomic swap,
//! `.pre_restore_backup_*` rollback path, ticket invalidation. The legacy
//! ticket-resume wire is retired: the final assertion checks that a legacy
//! `ResumeInit` frame is refused, after the restore's quarantine release.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use tempfile::TempDir;
use tokio::io::split;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use zeroize::Zeroizing;

use shamir_connect::common::types::BindingMode;

use shamir_transport_tcp::framing::{read_frame, write_frame, MAX_FRAME_SIZE_DEFAULT};
use shamir_transport_tcp::tls::{
    extract_tls_exporter, make_client_config_app_authenticated, AppLayerServerAuth,
};

use shamir_server::backup;
use shamir_server::db_handler::DbResponse;
use shamir_server::restore;

use super::common::{
    create_table_req, fast_kdf, launch, login, read_req, roundtrip, row_i64, row_str, write_row,
    FixtureRow,
};

/// Client → server first frame for the retired session-resume path
/// (mirrors `tests/connection/resume_fast_path.rs`'s wire shape).
#[derive(Serialize, Deserialize)]
struct WireResumeInit {
    #[serde(with = "serde_bytes")]
    ticket: Vec<u8>,
    #[serde(with = "serde_bytes")]
    client_nonce: Vec<u8>,
    binding_mode: u8,
}

/// Server → client response for successful resume (never expected here).
#[derive(Serialize, Deserialize)]
struct WireResumeOk {
    #[serde(with = "serde_bytes")]
    session_id: Vec<u8>,
    expires_at_ns: u64,
}

/// Attempt to resume a session with `ticket` on a fresh connection. Returns
/// `true` iff the server responded with a well-formed `ResumeOkWire`;
/// `false` if the connection was closed or the response did not decode as
/// one (both are "resume rejected" from the caller's point of view).
async fn attempt_resume(addr: std::net::SocketAddr, ticket: Vec<u8>) -> bool {
    let (mut r, mut w, _exporter) = {
        let connector = TlsConnector::from(
            make_client_config_app_authenticated(AppLayerServerAuth::exporter_bound()).unwrap(),
        );
        let server_name = rustls::pki_types::ServerName::try_from("localhost").unwrap();
        let tcp = TcpStream::connect(addr).await.unwrap();
        let tls = connector.connect(server_name, tcp).await.unwrap();
        let exporter = extract_tls_exporter(&tls).unwrap();
        let (r, w) = split(tls);
        (r, w, exporter)
    };

    let mut client_nonce = [0u8; 32];
    shamir_connect::common::crypto::random_bytes(&mut client_nonce);
    let resume_init = WireResumeInit {
        ticket,
        client_nonce: client_nonce.to_vec(),
        binding_mode: BindingMode::TlsExporter.as_u8(),
    };
    write_frame(&mut w, &rmp_serde::to_vec(&resume_init).unwrap())
        .await
        .expect("send resume_init");

    let result = tokio::time::timeout(
        Duration::from_secs(5),
        read_frame(&mut r, MAX_FRAME_SIZE_DEFAULT),
    )
    .await
    .expect("should not hang");

    match result {
        Err(_) => false, // connection closed / read error — rejected
        Ok(bytes) => rmp_serde::from_slice::<WireResumeOk>(&bytes).is_ok(),
    }
}

/// Full brief-described flow (RI-11 Part 4):
///   boot #1 → write data → shutdown →
///   `backup::backup` → boot #2 → write MORE data → shutdown →
///   `restore::restore` (pointing at the boot #1 snapshot) → release the
///   restore quarantine → boot #3 →
///   assert the boot #2 writes are GONE (rolled back to the snapshot) →
///   assert a legacy `ResumeInit` frame is REFUSED (the ticket-resume wire
///   is retired) → assert a `.pre_restore_backup_*` sibling directory
///   exists.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn restore_cli_rolls_back_data_and_invalidates_tickets() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let password: &[u8] = b"correct horse battery staple RI-11";

    let data_temp = TempDir::new().unwrap();
    let data_dir = data_temp.path().to_path_buf();

    // ---- Boot #1: create table, write ONE row ----
    let port = {
        let handle = launch(data_dir.clone(), 0, password).await;
        let addr = handle.first_tls_exporter_addr().unwrap();
        let port = addr.port();

        let (mut r, mut w, sid, dicts) = login(addr, password).await;

        let res = roundtrip(&create_table_req("ri11_items"), sid, 1, &mut w, &mut r).await;
        assert!(matches!(res, DbResponse::Batch { .. }), "create_table");
        let res = write_row(
            &dicts,
            FixtureRow {
                table: "ri11_items",
                sku: "PRE",
                qty: 1,
            },
            sid,
            2,
            &mut w,
            &mut r,
        )
        .await;
        assert!(matches!(res, DbResponse::Batch { .. }), "pre-backup write");

        let _ = w.shutdown().await;
        let mut tmp = [0u8; 1];
        let _ = r.read(&mut tmp).await;
        handle.shutdown().await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        port
    };

    // ---- Backup: snapshot the state as of boot #1 ----
    let backup_dest = TempDir::new().unwrap();
    let report = backup::backup(&data_dir, backup_dest.path()).expect("backup ok");
    assert!(
        report.files_copied > 0,
        "backup must copy at least one file"
    );
    assert!(
        report.manifest_path.exists(),
        "backup must write manifest.json"
    );

    // ---- Boot #2: write MORE data so post-backup state differs from the snapshot ----
    {
        let handle = launch(data_dir.clone(), port, password).await;
        let addr = handle.first_tls_exporter_addr().unwrap();
        let (mut r, mut w, sid, post_dicts) = login(addr, password).await;

        let res = write_row(
            &post_dicts,
            FixtureRow {
                table: "ri11_items",
                sku: "POST",
                qty: 2,
            },
            sid,
            1,
            &mut w,
            &mut r,
        )
        .await;
        assert!(matches!(res, DbResponse::Batch { .. }), "post-backup write");

        let _ = w.shutdown().await;
        let mut tmp = [0u8; 1];
        let _ = r.read(&mut tmp).await;
        handle.shutdown().await;
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

    // ---- Restore: point at the boot #1 snapshot, via the real restore()
    // entry point (not a hand-rolled copy) ----
    let parent = data_dir.parent().unwrap().to_path_buf();

    let restore_report =
        restore::restore(&report.dest_dir, &data_dir, false).expect("restore succeeds");
    assert!(restore_report.files_restored > 0);
    assert_eq!(
        restore_report.users_invalidated, 1,
        "the single admin account's tickets must be invalidated"
    );
    assert_eq!(restore_report.users_quarantined, 1);
    let pre_restore_backup = restore_report
        .pre_restore_backup
        .clone()
        .expect("a pre-existing data_dir must be preserved as a sibling");
    assert!(
        pre_restore_backup.exists(),
        ".pre_restore_backup_* sibling must exist on disk"
    );

    // Independently confirm the sibling matches the expected naming
    // convention (`.pre_restore_backup_<timestamp>`) by scanning the
    // parent directory — not just trusting the report's own field.
    let found_pre_restore_sibling = std::fs::read_dir(&parent)
        .unwrap()
        .filter_map(|e| e.ok())
        .any(|e| {
            e.file_name()
                .to_string_lossy()
                .contains(".pre_restore_backup_")
        });
    assert!(
        found_pre_restore_sibling,
        "a .pre_restore_backup_* sibling directory must be discoverable under {}",
        parent.display()
    );

    // The restore quarantined every restored credential; release the
    // bootstrap admin account (offline path) before booting #3.
    let release = shamir_server::quarantine_release::run(
        &data_dir,
        &shamir_server::quarantine_release::QuarantineReleaseArgs {
            user: "admin".to_string(),
            actor: "test-operator".to_string(),
        },
        &fast_kdf(),
        || Ok(Zeroizing::new(password.to_vec())),
    )
    .expect("release restored credential quarantine");
    assert!(
        release.released,
        "the restore must have quarantined the account"
    );

    // ---- Boot #3: against the now-restored data_dir ----
    let handle = launch(data_dir.clone(), port, password).await;
    let addr = handle.first_tls_exporter_addr().unwrap();
    assert_eq!(addr.port(), port, "third boot reuses same port");

    let (mut r, mut w, sid, dicts) = login(addr, password).await;
    let res = roundtrip(&read_req("ri11_items", &dicts), sid, 1, &mut w, &mut r).await;
    match res {
        DbResponse::Batch { response } => {
            let rd = response
                .results
                .get(&shamir_query_types::read::OpSlot(0))
                .expect("rd alias must exist after restore");
            assert_eq!(
                rd.records.len(),
                1,
                "only the PRE-backup row must survive restore — the POST-backup \
                 write must be rolled back"
            );
            assert_eq!(row_str(&rd.records[0], &dicts, "sku"), Some("PRE"));
            assert_eq!(row_i64(&rd.records[0], &dicts, "qty"), Some(1));
        }
        DbResponse::Error { fault } => {
            let (code, message) = shamir_server::db_handler::db_fault_parts(&fault);
            panic!("expected restored data, got error {{ code: {code:?}, message: {message:?} }}");
        }
        other => panic!("expected Batch, got {:?}", other),
    }

    // ---- A legacy `ResumeInit` frame must now be REFUSED — the ticket
    // resume path was retired; the restore also invalidated all tickets. ----
    let resumed = attempt_resume(addr, vec![0xAB; 64]).await;
    assert!(
        !resumed,
        "a legacy ticket resume must be refused after the ticket resume path \
         was retired"
    );

    let _ = w.shutdown().await;
    let mut tmp = [0u8; 1];
    let _ = r.read(&mut tmp).await;
    handle.shutdown().await;
}
