//! `doctor --apply` against a lost repository: without `--accept-loss` the
//! loss is only reported, with it the repository opens at the next start,
//! and the loss stays per-repository.

use std::path::{Path, PathBuf};
use std::time::Duration;

use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::shamir_db::SystemStoreConfig;
use shamir_db::types::value::{InnerValue, QueryValue};
use shamir_db::ShamirDb;
use shamir_types::types::record_id::RecordId;

use crate::doctor::{DoctorArgs, DoctorReport};

use super::super::format_stamp::support::config;

/// The system store the doctor opens (`doctor.rs` derives it from `data_dir`).
fn system_store(dir: &Path) -> SystemStoreConfig {
    SystemStoreConfig::Fjall(dir.join("shamir_db_meta.redb"))
}

/// The journal directory of a repository store directory: a sibling with
/// `.shamirwal` appended (`repo_dirs.rs::wal_dir`).
fn journal_of(store_dir: &Path) -> PathBuf {
    let name = store_dir
        .file_name()
        .expect("store dir name")
        .to_os_string();
    let mut journal = name;
    journal.push(".shamirwal");
    store_dir.with_file_name(journal)
}

/// Opens once the dropped engine released the store lock.
async fn open_engine(dir: &Path) -> ShamirDb {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        match ShamirDb::init(system_store(dir)).await {
            Ok(db) => return db,
            Err(error) if error.to_string().contains("Locked") => {
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "store still locked: {error}"
                );
            }
            Err(error) => panic!("open: {error}"),
        }
    }
}

/// Removes a directory once nothing holds it (Windows keeps the handle for a
/// moment after drop).
async fn remove_dir_when_free(dir: &Path) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        match std::fs::remove_dir_all(dir) {
            Ok(()) => return,
            Err(error) => {
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "still held: {error}"
                );
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Database `lost` with disk repository `main`, database `kept` with disk
/// repository `side`, each with one row. `add_repo` opens the repository
/// (creating the store and journal folders) before it persists the catalogue
/// row, so the check runs as soon as `add_repo` returned, before any further
/// writes: each row exists with both of its folders on disk. After the engine
/// is dropped the journal
/// folder of `lost/main` vanishes — the state `lost_repositories` reports
/// (`on_disk` row, missing directory).
async fn lost_fixture(dir: &Path) -> (PathBuf, PathBuf, Vec<RecordId>) {
    let db = ShamirDb::init(system_store(dir)).await.expect("init");
    db.create_db("lost").await.expect("create_db");
    db.create_db("kept").await.expect("create_db");

    let lost_dir = dir.join("lost-main");
    db.add_repo(
        "lost",
        RepoConfig::new("main", BoxRepoFactory::fjall_raw(&lost_dir))
            .add_table(TableConfig::new("t")),
    )
    .await
    .expect("add lost repository");

    // The loss precondition, checked when the row is written: as soon as
    // `add_repo` returned, the row is durable with both folders on disk.
    let lost_row = db
        .system_store()
        .load_repository_record("lost", "main")
        .await
        .expect("catalogue")
        .expect("repository row");
    let store_dir = PathBuf::from(
        lost_row
            .get("path")
            .and_then(QueryValue::as_str)
            .expect("row carries its path"),
    );
    let journal = journal_of(&store_dir);
    assert!(store_dir.is_dir(), "store written with the row");
    assert!(journal.is_dir(), "journal written with the row");

    let kept_dir = dir.join("kept-side");
    db.add_repo(
        "kept",
        RepoConfig::new("side", BoxRepoFactory::fjall_raw(&kept_dir))
            .add_table(TableConfig::new("t")),
    )
    .await
    .expect("add kept repository");

    let kept_row = db
        .system_store()
        .load_repository_record("kept", "side")
        .await
        .expect("catalogue")
        .expect("repository row");
    let kept_store = PathBuf::from(
        kept_row
            .get("path")
            .and_then(QueryValue::as_str)
            .expect("row carries its path"),
    );
    let kept_journal = journal_of(&kept_store);
    assert!(kept_store.is_dir(), "store written with the row");
    assert!(kept_journal.is_dir(), "journal written with the row");

    let mut kept_ids = Vec::new();
    for (db_name, repo) in [("lost", "main"), ("kept", "side")] {
        let table = db
            .get_db(db_name)
            .expect("database")
            .get_table(repo, "t")
            .await
            .expect("table");
        let ids = table
            .insert_many(&[InnerValue::Str("kept".into())])
            .await
            .expect("insert");
        if repo == "side" {
            kept_ids = ids;
        }
    }
    db.flush_all().await.expect("flush");

    drop(db);
    remove_dir_when_free(&journal).await;
    (store_dir, journal, kept_ids)
}

fn doctor_args(apply: bool, accept_loss: bool) -> DoctorArgs {
    DoctorArgs {
        db: None,
        repo: None,
        table: None,
        apply,
        accept_loss,
        pretty: false,
        json: false,
    }
}

/// Without `--accept-loss` the doctor refuses: it reports the loss but
/// changes nothing — the journal stays gone and the repository stays closed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn doctor_apply_without_accept_loss_refuses_to_repair_a_lost_repository() {
    let temp = tempfile::tempdir().expect("tempdir");
    let (store_dir, journal, _) = lost_fixture(temp.path()).await;
    assert!(!journal.exists(), "the journal is the lost part");

    let report: DoctorReport = crate::doctor::run(&config(temp.path()), &doctor_args(true, false))
        .await
        .expect("doctor runs and scans the healthy tables");
    assert!(report.healthy, "{report:?}");

    // Nothing was repaired: the journal folder was not recreated ...
    assert!(!journal.exists(), "refusal must not create the journal");
    assert!(store_dir.is_dir(), "the store folder is untouched");
    // ... and a restart still finds the repository lost.
    let db = open_engine(temp.path()).await;
    let lost = db.lost_repositories().await.expect("catalogue");
    assert_eq!(lost.len(), 1, "the repository is still lost: {lost:?}");
    assert_eq!(lost[0].0, "lost");
    assert_eq!(lost[0].1, "main");
    assert_eq!(lost[0].2, journal);
    assert!(!db.get_db("lost").expect("database").has_repo("main"));
}

/// With `--apply --accept-loss` the doctor performs the repair: the missing
/// journal folder is recreated and the repository opens at the next start.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn doctor_apply_with_accept_loss_repairs_a_lost_repository() {
    let temp = tempfile::tempdir().expect("tempdir");
    let (store_dir, journal, _) = lost_fixture(temp.path()).await;
    assert!(!journal.exists(), "the journal is the lost part");

    let report: DoctorReport = crate::doctor::run(&config(temp.path()), &doctor_args(true, true))
        .await
        .expect("doctor runs");
    assert!(report.healthy, "{report:?}");

    // The observable repair: the journal folder exists again.
    assert!(journal.is_dir(), "accept-loss recreates the journal");
    assert!(store_dir.is_dir(), "the store folder stays in place");
    // And the repository opens at the next start.
    let db = open_engine(temp.path()).await;
    assert!(
        db.lost_repositories().await.expect("catalogue").is_empty(),
        "nothing is lost any more"
    );
    assert!(db.get_db("lost").expect("database").has_repo("main"));
}

/// Control: the loss is per-repository — the sibling `kept/side` stays open
/// and readable through both runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_doctor_loss_run_leaves_the_sibling_repository_untouched() {
    let temp = tempfile::tempdir().expect("tempdir");
    let (_, _, kept_ids) = lost_fixture(temp.path()).await;
    let kept_dir = temp.path().join("kept-side");
    let kept_journal = journal_of(&kept_dir);
    assert!(kept_dir.is_dir() && kept_journal.is_dir());

    let report: DoctorReport = crate::doctor::run(&config(temp.path()), &doctor_args(true, false))
        .await
        .expect("refusing run");
    assert!(report.healthy, "{report:?}");

    let report: DoctorReport = crate::doctor::run(&config(temp.path()), &doctor_args(true, true))
        .await
        .expect("accepting run");
    assert!(report.healthy, "{report:?}");

    // The sibling never lost anything, and neither run touched it.
    assert!(kept_dir.is_dir(), "sibling store untouched");
    assert!(kept_journal.is_dir(), "sibling journal untouched");
    let db = open_engine(temp.path()).await;
    let table = db
        .get_db("kept")
        .expect("database")
        .get_table("side", "t")
        .await
        .expect("table");
    let rows = table.get_many(&kept_ids).await.expect("read");
    assert_eq!(rows.len(), 1);
    assert!(rows[0].is_some(), "the sibling row is intact");
}
