//! A drop that overlaps an online backup. The real protocol runs over the real
//! port; the drop happens after the last seal and before the system catalogue
//! is copied. The restored copy must open and hold what was not dropped.

use std::cell::Cell;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::{ShamirDb, SystemStoreConfig};

use super::fixture::{bounded, insert_row_in, on_big_stack, read_rows_in, Fixture};
use crate::backup_online::{EngineBackupPort, PortRunState};
use crate::sync::durability::backup::online::copy_engine::CopyOptions;
use crate::sync::durability::backup::online::progress::{BackupProgress, CancelFlag};
use crate::sync::durability::backup::online::protocol::{run_online_backup, SealRecopyCap};
use crate::sync::durability::backup::online::wal_capture::{
    CapturedPoint, OnlineBackupPort, PortError, RepoSource,
};
use crate::sync::durability::backup::restore::{restore_with_probe, RestoreReport};

/// The real port, running `during` once every captured repository is sealed.
struct AfterLastSeal<'a> {
    port: &'a EngineBackupPort,
    // The protocol calls the port from the test thread only.
    seals_left: Cell<usize>,
    during: Cell<Option<Box<dyn FnOnce() + 'a>>>,
}

impl OnlineBackupPort for AfterLastSeal<'_> {
    fn catalogue(&self) -> Result<Vec<RepoSource>, PortError> {
        let repos = self.port.catalogue()?;
        self.seals_left.set(repos.len());
        Ok(repos)
    }

    fn acquire_pins(&self) -> Result<(), PortError> {
        self.port.acquire_pins()
    }

    fn capture_point(&self, repo: &str) -> Result<CapturedPoint, PortError> {
        self.port.capture_point(repo)
    }

    fn capture_system_store(&self) -> Result<u64, PortError> {
        self.port.capture_system_store()
    }

    fn seal_point(&self, repo: &str) -> Result<CapturedPoint, PortError> {
        self.port.seal_point(repo)
    }

    fn seal_point_before(
        &self,
        repo: &str,
        deadline: Option<Instant>,
        cancel: &CancelFlag,
    ) -> Result<CapturedPoint, PortError> {
        self.port.seal_point_before(repo, deadline, cancel)
    }

    fn begin_copy(&self) {
        self.port.begin_copy();
    }

    fn begin_verify(&self) {
        self.port.begin_verify();
    }

    fn validate_copied_data_dir(&self, copied: &std::path::Path) -> Result<(), PortError> {
        self.port.validate_copied_data_dir(copied)
    }

    fn end_seal(&self, repo: &str) {
        self.port.end_seal(repo);
        let left = self.seals_left.get();
        self.seals_left.set(left.saturating_sub(1));
        if left == 1 {
            if let Some(during) = self.during.take() {
                during();
            }
        }
    }

    fn release_pins(&self) {
        self.port.release_pins();
    }
}

/// Run one online backup with `during` in its copy window.
pub(super) fn back_up<'a>(fixture: &'a Fixture, during: impl FnOnce() + 'a) -> PathBuf {
    let port = EngineBackupPort::new(
        Arc::clone(&fixture.db),
        fixture.workspace.clone(),
        fixture.runtime.handle().clone(),
        Arc::new(PortRunState::new()),
    );
    let wrapped = AfterLastSeal {
        port: &port,
        seals_left: Cell::new(0),
        during: Cell::new(Some(Box::new(during))),
    };
    let report = run_online_backup(
        &wrapped,
        &fixture.workspace,
        &fixture.dest_root,
        &CancelFlag::default(),
        &mut BackupProgress::new(),
        &CopyOptions::default(),
        &SealRecopyCap::default(),
    )
    .expect("online backup");
    report.dest_dir
}

pub(super) fn restore_and_boot(
    fixture: &Fixture,
    snapshot: &std::path::Path,
) -> (RestoreReport, ShamirDb) {
    let target = fixture.target_data_dir();
    let report = restore_with_probe(snapshot, &target, false, |_| {
        panic!("legacy liveness probe must not run for an online snapshot");
    })
    .expect("the copy must restore");
    let db = fixture
        .runtime
        .block_on(bounded(
            "boot restored data dir",
            ShamirDb::init(SystemStoreConfig::Fjall(target.join("shamir_db_meta.redb"))),
        ))
        .expect("boot restored engine");
    (report, db)
}

pub(super) fn rows(
    fixture: &Fixture,
    db: &ShamirDb,
    db_name: &str,
    repo: &str,
    table: &str,
) -> Vec<String> {
    fixture
        .runtime
        .block_on(bounded("read rows", read_rows_in(db, db_name, repo, table)))
        .expect("read rows")
}

/// A second file-backed repository with one row, so a restore has something
/// that was not dropped.
fn add_kept_repo(fixture: &Fixture, db_name: &str) {
    fixture
        .runtime
        .block_on(bounded("add kept repository", async {
            let factory = BoxRepoFactory::fjall_raw(fixture.workspace.join("repos/kept"));
            let config = RepoConfig::new("kept", factory)
                .add_table(TableConfig::new("rows").with_new_store_id());
            fixture
                .db
                .add_repo(db_name, config)
                .await
                .expect("add kept");
            insert_row_in(&fixture.db, db_name, "kept", "rows", "kept_row")
                .await
                .expect("kept row");
        }));
}

fn insert_into_extra(fixture: &Fixture) {
    fixture
        .runtime
        .block_on(bounded(
            "row in extra",
            insert_row_in(&fixture.db, "app", "main", "extra", "doomed"),
        ))
        .expect("row in extra");
}

fn assert_table_gone(fixture: &Fixture, snapshot: &std::path::Path) {
    let (_report, db) = restore_and_boot(fixture, snapshot);
    assert_eq!(
        rows(fixture, &db, "app", "main", "rows"),
        ["before_capture"]
    );
    assert!(!db.get_db("app").expect("app").has_table("main", "extra"));
}

#[test]
fn a_table_dropped_during_a_backup_restores_without_it() {
    on_big_stack(|| {
        let fixture = Fixture::new();
        insert_into_extra(&fixture);
        let snapshot = back_up(&fixture, || {
            fixture
                .runtime
                .block_on(fixture.db.drop_table("app", "main", "extra"))
                .expect("drop table");
        });

        assert_table_gone(&fixture, &snapshot);
        drop(fixture);
    })
    .expect("test thread");
}

#[test]
fn a_table_dropped_before_a_backup_restores_without_it() {
    on_big_stack(|| {
        let fixture = Fixture::new();
        insert_into_extra(&fixture);
        fixture
            .runtime
            .block_on(fixture.db.drop_table("app", "main", "extra"))
            .expect("drop table");
        let snapshot = back_up(&fixture, || {});

        assert_table_gone(&fixture, &snapshot);
        drop(fixture);
    })
    .expect("test thread");
}

#[test]
fn a_table_recreated_during_a_backup_does_not_receive_the_old_rows() {
    on_big_stack(|| {
        let fixture = Fixture::new();
        insert_into_extra(&fixture);
        let snapshot = back_up(&fixture, || {
            fixture.runtime.block_on(async {
                let db = &fixture.db;
                db.drop_table("app", "main", "extra").await.expect("drop");
                db.add_table("app", "main", "extra", false)
                    .await
                    .expect("create again");
            });
        });

        let (_report, db) = restore_and_boot(&fixture, &snapshot);
        assert_eq!(
            rows(&fixture, &db, "app", "main", "rows"),
            ["before_capture"]
        );
        assert!(rows(&fixture, &db, "app", "main", "extra").is_empty());
        drop(db);
        drop(fixture);
    })
    .expect("test thread");
}

fn assert_main_left_out(fixture: &Fixture, report: &RestoreReport, db: &ShamirDb) {
    assert!(
        report
            .excluded_repositories
            .iter()
            .any(|entry| entry == "app/main"),
        "the dropped repository is reported: {:?}",
        report.excluded_repositories
    );
    assert!(db.get_db("app").is_none_or(|app| !app.has_repo("main")));
    assert!(!fixture.target_data_dir().join("repos/main").exists());
}

#[test]
fn a_repository_dropped_during_a_backup_is_left_out_of_the_restore() {
    on_big_stack(|| {
        let fixture = Fixture::new();
        add_kept_repo(&fixture, "app");
        let snapshot = back_up(&fixture, || {
            fixture
                .runtime
                .block_on(fixture.db.remove_repo("app", "main"))
                .expect("drop repository");
        });

        let (report, db) = restore_and_boot(&fixture, &snapshot);
        assert_main_left_out(&fixture, &report, &db);
        assert_eq!(rows(&fixture, &db, "app", "kept", "rows"), ["kept_row"]);
        drop(db);
        drop(fixture);
    })
    .expect("test thread");
}

#[test]
fn a_repository_recreated_during_a_backup_is_left_out_of_the_restore() {
    on_big_stack(|| {
        let fixture = Fixture::new();
        add_kept_repo(&fixture, "app");
        let snapshot = back_up(&fixture, || {
            fixture.runtime.block_on(async {
                let db = &fixture.db;
                db.remove_repo("app", "main").await.expect("drop");
                let factory = BoxRepoFactory::fjall_raw(fixture.workspace.join("repos/main_again"));
                db.add_repo("app", RepoConfig::new("main", factory))
                    .await
                    .expect("create again");
            });
        });

        let (report, db) = restore_and_boot(&fixture, &snapshot);
        assert_main_left_out(&fixture, &report, &db);
        assert_eq!(rows(&fixture, &db, "app", "kept", "rows"), ["kept_row"]);
        drop(db);
        drop(fixture);
    })
    .expect("test thread");
}

#[test]
fn a_database_dropped_during_a_backup_is_left_out_of_the_restore() {
    on_big_stack(|| {
        let fixture = Fixture::new();
        fixture
            .runtime
            .block_on(fixture.db.create_db("other"))
            .expect("create other");
        add_kept_repo(&fixture, "other");
        let snapshot = back_up(&fixture, || {
            fixture
                .runtime
                .block_on(fixture.db.remove_db("app"))
                .expect("drop database");
        });

        let (report, db) = restore_and_boot(&fixture, &snapshot);
        assert!(!db.has_db("app"));
        assert_main_left_out(&fixture, &report, &db);
        assert_eq!(rows(&fixture, &db, "other", "kept", "rows"), ["kept_row"]);
        drop(db);
        drop(fixture);
    })
    .expect("test thread");
}
