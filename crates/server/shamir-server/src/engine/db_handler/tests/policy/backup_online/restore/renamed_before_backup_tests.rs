//! A backup taken after a table rename restores, and no rename runs inside one.

use std::cell::Cell;
use std::sync::Arc;
use std::time::Duration;

use shamir_db::engine::table::TableConfig;
use shamir_db::{DbError, ShamirDb, SystemStoreConfig};
use shamir_types::access::{Actor, ResourceMeta};

use super::dropped_during_backup_tests::{back_up, restore_and_boot, rows};
use super::fixture::{bounded, insert_row_in, on_big_stack, Fixture};
use crate::backup_online::{EngineBackupPort, PortRunState};
use crate::sync::durability::backup::online::wal_capture::{OnlineBackupPort, PortError};

fn insert(fixture: &Fixture, table: &str, name: &str) {
    fixture
        .runtime
        .block_on(bounded(
            "insert",
            insert_row_in(&fixture.db, "app", "main", table, name),
        ))
        .expect("insert");
}

fn rename(fixture: &Fixture, from: &str, to: &str) -> Result<(), DbError> {
    fixture.runtime.block_on(bounded(
        "rename",
        fixture.db.rename_table("app", "main", from, to),
    ))
}

fn create(fixture: &Fixture, table: &str) {
    fixture
        .runtime
        .block_on(fixture.db.add_table("app", "main", table, false))
        .expect("create table");
}

/// Back up, restore and boot, then compare each table's rows.
fn assert_restored(fixture: &Fixture, expected: &[(&str, &[&str])], absent: &[&str]) {
    let snapshot = back_up(fixture, || {});
    let (_report, db) = restore_and_boot(fixture, &snapshot);
    for (table, names) in expected {
        assert_eq!(rows(fixture, &db, "app", "main", table), *names, "{table}");
    }
    for table in absent {
        assert!(!db.get_db("app").expect("app").has_table("main", table));
    }
}

#[test]
fn a_table_renamed_before_a_backup_restores_under_its_new_name() {
    on_big_stack(|| {
        let fixture = Fixture::new();
        insert(&fixture, "extra", "kept");
        rename(&fixture, "extra", "moved").expect("rename");

        assert_restored(&fixture, &[("moved", &["kept"])], &["extra"]);
        drop(fixture);
    })
    .expect("test thread");
}

#[test]
fn the_old_name_created_again_does_not_receive_the_renamed_rows() {
    on_big_stack(|| {
        let fixture = Fixture::new();
        insert(&fixture, "extra", "old");
        rename(&fixture, "extra", "moved").expect("rename");
        create(&fixture, "extra");
        insert(&fixture, "extra", "fresh");

        assert_restored(&fixture, &[("moved", &["old"]), ("extra", &["fresh"])], &[]);
        drop(fixture);
    })
    .expect("test thread");
}

/// A backup finishes a rename left in part, or says that it cannot.
#[test]
fn a_backup_never_copies_an_unfinished_rename_in_part() {
    on_big_stack(|| {
        let fixture = Fixture::new();
        insert(&fixture, "extra", "kept");
        // Every write from the removal of the old repository row on fails.
        let outage = (1 << (usize::BITS - 1)) | 2;
        fixture.db.system_store().arm_catalogue_write_fault(outage);
        let renamed = fixture
            .db
            .rename_repo_as("app", "main", "other", Actor::System);
        fixture
            .runtime
            .block_on(bounded("rename", renamed))
            .expect_err("the catalogue cannot be written");
        let port = EngineBackupPort::new(
            Arc::clone(&fixture.db),
            fixture.workspace.clone(),
            fixture.runtime.handle().clone(),
            Arc::new(PortRunState::new()),
        );
        assert!(matches!(port.catalogue(), Err(PortError::RenameUnfinished)));
        drop(port);
        fixture.db.system_store().arm_catalogue_write_fault(0);

        let snapshot = back_up(&fixture, || {});
        let (_report, db) = restore_and_boot(&fixture, &snapshot);
        assert_eq!(rows(&fixture, &db, "app", "other", "extra"), ["kept"]);
        assert!(!db.get_db("app").expect("app").has_repo("main"));
        drop(db);
        drop(fixture);
    })
    .expect("test thread");
}

/// A table without a store id: its journal entries record no incarnation, as
/// those of WAL version 4 do not.
fn add_table_without_store_id(fixture: &Fixture, table: &str) {
    fixture.runtime.block_on(bounded("legacy table", async {
        fixture
            .db
            .system_store()
            .save_table(
                "app",
                "main",
                table,
                false,
                None,
                &ResourceMeta::owned_enforced(Actor::System),
            )
            .await
            .expect("catalogue row");
        let repo = fixture
            .db
            .get_db("app")
            .expect("app")
            .get_repo("main")
            .expect("main");
        let permit = repo.write_domain().admit().await.expect("admit");
        repo.add_table_admitted(TableConfig::new(table), &permit)
            .await
            .expect("register");
    }));
}

#[test]
fn entries_without_an_incarnation_follow_a_rename() {
    on_big_stack(|| {
        let fixture = Fixture::new();
        add_table_without_store_id(&fixture, "legacy");
        insert(&fixture, "legacy", "old");
        rename(&fixture, "legacy", "moved").expect("rename");
        create(&fixture, "legacy");
        insert(&fixture, "legacy", "fresh");

        assert_restored(
            &fixture,
            &[("moved", &["old"]), ("legacy", &["fresh"])],
            &[],
        );
        drop(fixture);
    })
    .expect("test thread");
}

#[test]
fn a_rename_interrupted_before_its_row_keeps_the_old_rows() {
    on_big_stack(|| {
        let fixture = Fixture::new();
        insert(&fixture, "extra", "wanted");
        fixture.db.system_store().arm_catalogue_write_fault(1);
        assert!(rename(&fixture, "extra", "moved").is_err());

        assert_restored(&fixture, &[("extra", &["wanted"])], &["moved"]);
        drop(fixture);
    })
    .expect("test thread");
}

/// Stop the engine and open its data directory again.
fn restart(fixture: &mut Fixture) {
    let placeholder = fixture
        .runtime
        .block_on(ShamirDb::init_memory())
        .expect("placeholder engine");
    drop(std::mem::replace(&mut fixture.db, Arc::new(placeholder)));
    let meta = fixture.workspace.join("shamir_db_meta.redb");
    let reopened = fixture.runtime.block_on(bounded("restart", async {
        // The dropped instance may hold a fjall file lock for a moment.
        loop {
            match ShamirDb::init(SystemStoreConfig::Fjall(meta.clone())).await {
                Ok(db) => break db,
                Err(error) if error.to_string().contains("Locked") => {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                Err(error) => panic!("restart: {error}"),
            }
        }
    }));
    fixture.db = Arc::new(reopened);
}

#[test]
fn a_rename_interrupted_after_its_row_restores_under_the_new_name() {
    on_big_stack(|| {
        let mut fixture = Fixture::new();
        insert(&fixture, "extra", "wanted");
        // The row commits; neither its flush nor the check of it succeeds.
        fixture.db.system_store().arm_durability_tail_faults(2);
        assert!(rename(&fixture, "extra", "moved").is_err());
        restart(&mut fixture);

        assert_restored(&fixture, &[("moved", &["wanted"])], &["extra"]);
        drop(fixture);
    })
    .expect("test thread");
}

#[test]
fn a_rename_is_refused_while_a_backup_runs() {
    on_big_stack(|| {
        let fixture = Fixture::new();
        insert(&fixture, "extra", "kept");
        let tried = Cell::new(false);
        let snapshot = back_up(&fixture, || {
            let refused = rename(&fixture, "extra", "moved");
            assert!(matches!(refused, Err(DbError::Conflict(_))), "{refused:?}");
            tried.set(true);
        });
        assert!(tried.get());

        let (_report, db) = restore_and_boot(&fixture, &snapshot);
        assert_eq!(rows(&fixture, &db, "app", "main", "extra"), ["kept"]);
        drop(db);
        rename(&fixture, "extra", "moved").expect("rename after the backup");
        drop(fixture);
    })
    .expect("test thread");
}
