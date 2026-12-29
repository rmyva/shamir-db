//! Offline diagnostic wiring tests (design 6.2): doctor and access-tree
//! never create a stamp and refuse a newer epoch with the directory
//! unchanged.

use std::fs;

use shamir_sync::format_stamp::{inspect, StampState, STAMP_FILE_NAME};

use crate::access_tree::AccessTreeArgs;
use crate::doctor::{DoctorArgs, DoctorReport};

use super::support::{add_data_entry, config, write_newer_stamp, DirSnapshot};

fn stampless(dir: &std::path::Path) -> bool {
    matches!(
        inspect(dir),
        StampState::Absent {
            leftover_tmp: false
        }
    )
}

fn doctor_args(apply: bool) -> DoctorArgs {
    DoctorArgs {
        db: None,
        repo: None,
        table: None,
        apply,
        accept_loss: false,
        pretty: false,
        json: false,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn doctor_does_not_create_a_stamp_in_stampless_dir() {
    let temp = tempfile::tempdir().expect("tempdir");
    let dir = temp.path().to_path_buf();
    fs::create_dir_all(&dir).expect("data dir");
    add_data_entry(&dir);
    let report: DoctorReport = crate::doctor::run(&config(&dir), &doctor_args(false))
        .await
        .expect("doctor runs");
    assert!(!report.healthy || report.total_tables == 0);
    assert!(stampless(&dir), "doctor must not stamp");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn access_tree_does_not_create_a_stamp_in_stampless_dir() {
    let temp = tempfile::tempdir().expect("tempdir");
    let dir = temp.path().to_path_buf();
    fs::create_dir_all(&dir).expect("data dir");
    add_data_entry(&dir);
    let args = AccessTreeArgs {
        depth: None,
        db: None,
        pretty: false,
        connect: None,
        server_name: "shamir".into(),
        user: None,
        password: None,
    };
    let _ = crate::access_tree::fetch_tree(&config(&dir), &args)
        .await
        .expect("access tree offline");
    assert!(stampless(&dir), "access-tree must not stamp");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn access_tree_refuses_newer_epoch_unchanged() {
    let temp = tempfile::tempdir().expect("tempdir");
    let dir = temp.path().to_path_buf();
    fs::create_dir_all(&dir).expect("data dir");
    add_data_entry(&dir);
    write_newer_stamp(&dir);
    let before = DirSnapshot::take(&dir);
    let args = AccessTreeArgs {
        depth: None,
        db: None,
        pretty: false,
        connect: None,
        server_name: "shamir".into(),
        user: None,
        password: None,
    };
    let err = crate::access_tree::fetch_tree(&config(&dir), &args)
        .await
        .expect_err("refused");
    assert!(
        err.downcast_ref::<shamir_sync::format_stamp::StampError>()
            .is_some_and(|error| matches!(
                error,
                shamir_sync::format_stamp::StampError::NewerEpoch { .. }
            )),
        "expected typed newer-epoch refusal, got {err}"
    );
    before.assert_unchanged(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn doctor_refuses_held_maintenance_lock() {
    let temp = tempfile::tempdir().expect("tempdir");
    let dir = temp.path().to_path_buf();
    add_data_entry(&dir);
    let lock = crate::maintenance_lock::acquire(&dir).expect("hold maintenance lock");
    let before = DirSnapshot::take(&dir);
    let refused = crate::doctor::run(&config(&dir), &doctor_args(false))
        .await
        .expect_err("busy data dir refused");
    assert!(
        refused.downcast_ref::<std::io::Error>().is_some(),
        "busy refusal should retain typed std::io::Error: {refused}"
    );
    before.assert_unchanged(&dir);
    drop(lock);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn access_tree_refuses_held_maintenance_lock() {
    let temp = tempfile::tempdir().expect("tempdir");
    let dir = temp.path().to_path_buf();
    add_data_entry(&dir);
    let lock = crate::maintenance_lock::acquire(&dir).expect("hold maintenance lock");
    let before = DirSnapshot::take(&dir);
    let args = AccessTreeArgs {
        depth: None,
        db: None,
        pretty: false,
        connect: None,
        server_name: "shamir".into(),
        user: None,
        password: None,
    };
    let refused = crate::access_tree::fetch_tree(&config(&dir), &args)
        .await
        .expect_err("busy data dir refused");
    assert!(
        refused.downcast_ref::<std::io::Error>().is_some(),
        "busy refusal should retain typed std::io::Error: {refused}"
    );
    before.assert_unchanged(&dir);
    drop(lock);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn doctor_apply_refuses_newer_epoch_unchanged() {
    let temp = tempfile::tempdir().expect("tempdir");
    let dir = temp.path().to_path_buf();
    add_data_entry(&dir);
    write_newer_stamp(&dir);
    let before = DirSnapshot::take(&dir);
    let err = crate::doctor::run(&config(&dir), &doctor_args(true))
        .await
        .expect_err("refused");
    let newer = shamir_sync::format_stamp::EpochPolicy::compiled()
        .current
        .saturating_add(1);
    assert!(
        err.to_string().contains(&format!("format epoch {newer}")),
        "unexpected error: {err}"
    );
    before.assert_unchanged(&dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn doctor_refuses_newer_epoch_unchanged() {
    let temp = tempfile::tempdir().expect("tempdir");
    let dir = temp.path().to_path_buf();
    fs::create_dir_all(&dir).expect("data dir");
    add_data_entry(&dir);
    write_newer_stamp(&dir);
    let before = DirSnapshot::take(&dir);
    let err = crate::doctor::run(&config(&dir), &doctor_args(false))
        .await
        .expect_err("refused");
    let newer = shamir_sync::format_stamp::EpochPolicy::compiled()
        .current
        .saturating_add(1);
    assert!(
        err.to_string().contains(&format!("format epoch {newer}")),
        "unexpected error: {err}"
    );
    before.assert_unchanged(&dir);
    assert!(dir.join(STAMP_FILE_NAME).is_file(), "stamp still there");
}
