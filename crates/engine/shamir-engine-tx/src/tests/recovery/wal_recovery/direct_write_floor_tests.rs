//! #2836 — what an open knows of direct writes. They have no WAL entry, and the
//! stored marker follows them only with the next drain pass: after a stop the
//! log of each table alone tells their versions.

use std::path::Path;
use std::sync::Mutex;

use bytes::Bytes;
use log::{Level, LevelFilter, Log, Metadata, Record};
use shamir_query_types::batch::VisibilityWait;
use shamir_storage::error::DbError;
use shamir_storage::types::{RecordKey, Repo as _};
use shamir_tx::IsolationLevel;
use shamir_types::types::record_id::RecordId;

use crate::meta::recovery_marker::load_last_committed;
use crate::repo::RepoInstance;
use crate::table::TableManager;
use crate::tx::tests::recovery::direct_write_reopen_tests::{check_count, open, row, runtime};

/// "empty" is opened and never written, "unopened" is only listed.
const TABLES: [&str; 4] = ["a", "b", "empty", "unopened"];

/// What the stopped process was told after its last drain pass.
struct Told {
    /// Of "a", replaced twice.
    replaced: RecordId,
    added: RecordId,
    /// Of "b".
    deleted: RecordId,
    last: RecordId,
    /// The version of `last`, the highest of the repository.
    highest: u64,
}

async fn insert(table: &TableManager, n: i64) -> (RecordId, u64) {
    let written = table
        .insert_with_receipt(&row(table, n).await, VisibilityWait::Strict)
        .await
        .unwrap();
    (written.value, written.commit_version.unwrap())
}

/// The end of the runtime is the stop.
fn write_and_stop(path: &Path) -> Told {
    write_and_stop_with_old_version_time(path, false)
}

/// A stop whose highest direct write's timestamp predates the version below the
/// marker, as it did when an earlier build gave a version out twice.
fn write_and_stop_with_old_version_time(path: &Path, old_version_time: bool) -> Told {
    let before = runtime();
    let (told, no_pass) = before.block_on(async {
        let repo = open(path, &TABLES).await;
        let a = repo.get_table("a").await.unwrap();
        let b = repo.get_table("b").await.unwrap();
        repo.get_table("empty").await.unwrap();
        let (replaced, _) = insert(&a, 1).await;
        let (deleted, covered) = insert(&b, 2).await;
        repo.drainer().drain_all(&repo.core).await.unwrap();
        let no_pass = repo.drainer().test_replaying_lock().await;

        a.set(replaced, &row(&a, 11).await).await.unwrap();
        a.set(replaced, &row(&a, 12).await).await.unwrap();
        let (added, _) = insert(&a, 13).await;
        assert!(b.delete(deleted).await.unwrap());
        let (last, highest) = insert(&b, 21).await;

        let info = repo.tx_info_store().await.unwrap();
        let marker = load_last_committed(&info).await.unwrap().unwrap_or(0);
        assert!(marker <= covered, "the marker covers a write: {marker}");
        let told = Told {
            replaced,
            added,
            deleted,
            last,
            highest,
        };
        if old_version_time {
            let history = repo.core.repo().store_get("__history__b").await.unwrap();
            let mut key = [0; 9];
            key[1..].copy_from_slice(&highest.to_be_bytes());
            history
                .set(
                    RecordKey::from_slice(&key),
                    Bytes::copy_from_slice(&0_u64.to_le_bytes()),
                )
                .await
                .unwrap();
        }
        (told, no_pass)
    });
    drop(before);
    drop(no_pass);
    told
}

async fn check_told(repo: &RepoInstance, told: &Told) {
    let a = repo.get_table("a").await.unwrap();
    assert_eq!(a.get(told.replaced).await.unwrap(), row(&a, 12).await);
    assert_eq!(a.get(told.added).await.unwrap(), row(&a, 13).await);
    check_count(&a, 2, "a").await;
    let b = repo.get_table("b").await.unwrap();
    let deleted = b.get(told.deleted).await;
    assert!(matches!(deleted, Err(DbError::NotFound(_))), "{deleted:?}");
    assert_eq!(b.get(told.last).await.unwrap(), row(&b, 21).await);
    check_count(&b, 1, "b").await;
    for name in ["empty", "unopened"] {
        check_count(&repo.get_table(name).await.unwrap(), 0, name).await;
    }
    for table in [&a, &b] {
        let report = table.verify().await.unwrap();
        assert!(report.is_healthy(), "{report:?}");
    }
}

/// Red while the floor came from the marker, the WAL and the checkpoint: the
/// rows were hidden, and the next writes got their versions once more.
#[test]
fn acknowledged_direct_writes_are_there_after_two_stops() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("repo");
    let told = write_and_stop(&path);

    // Stopped again with nothing done but the open.
    let after = runtime();
    after.block_on(async {
        let repo = open(&path, &TABLES).await;
        let gate = repo.tx_gate().await.unwrap();
        assert_eq!(gate.last_committed(), told.highest);
    });
    drop(after);

    let after = runtime();
    after.block_on(async {
        let repo = open(&path, &TABLES).await;
        check_told(&repo, &told).await;
        let mut last = told.highest;
        for name in ["a", "b", "empty"] {
            let table = repo.get_table(name).await.unwrap();
            let (_, version) = insert(&table, 30).await;
            assert!(version > last, "{name}: {version} was given before");
            last = version;
        }
    });
    drop(after);
}

/// The highest version stands in the log of a table that this open does not
/// know, as that of a dropped one whose stores are still there.
#[test]
fn an_unlisted_table_keeps_its_versions() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("repo");
    let told = write_and_stop(&path);

    let after = runtime();
    after.block_on(async {
        let repo = open(&path, &["a"]).await;
        let a = repo.get_table("a").await.unwrap();
        let (_, version) = insert(&a, 30).await;
        assert!(version > told.highest, "{version} was given before");
    });
    drop(after);

    let after = runtime();
    after.block_on(async {
        let repo = open(&path, &TABLES).await;
        let b = repo.get_table("b").await.unwrap();
        assert_eq!(b.get(told.last).await.unwrap(), row(&b, 21).await);
        check_count(&b, 1, "b").await;
    });
    drop(after);
}

/// The versions a reader of the first snapshot needs stay while the rows are
/// replaced and removed.
#[test]
fn a_snapshot_right_after_the_open_keeps_its_rows() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("repo");
    let told = write_and_stop(&path);

    let after = runtime();
    after.block_on(async {
        let repo = open(&path, &TABLES).await;
        check_told(&repo, &told).await;
        let a = repo.get_table("a").await.unwrap();
        let (tx, _pin) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
        a.set(told.replaced, &row(&a, 14).await).await.unwrap();
        a.set(told.replaced, &row(&a, 15).await).await.unwrap();
        assert!(a.delete(told.added).await.unwrap());
        repo.drainer().drain_all(&repo.core).await.unwrap();

        for (id, n) in [(told.replaced, 12), (told.added, 13)] {
            let seen = a.read_one_tx(id, Some(&tx)).await.unwrap();
            assert_eq!(seen, row(&a, n).await);
        }
        assert_eq!(a.get(told.replaced).await.unwrap(), row(&a, 15).await);
        check_count(&a, 1, "a").await;
    });
    drop(after);
}

/// The runner gives each test its own process, so the logger is this test's.
static WARNINGS: Warnings = Warnings(Mutex::new(Vec::new()));

struct Warnings(Mutex<Vec<String>>);

impl Log for Warnings {
    fn enabled(&self, metadata: &Metadata) -> bool {
        metadata.level() <= Level::Warn
    }
    fn log(&self, record: &Record) {
        if self.enabled(record.metadata()) {
            self.0.lock().unwrap().push(record.args().to_string());
        }
    }
    fn flush(&self) {}
}

#[test]
fn the_open_warns_about_direct_writes_older_than_ones_below() {
    log::set_logger(&WARNINGS).unwrap();
    log::set_max_level(LevelFilter::Warn);
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("repo");
    write_and_stop_with_old_version_time(&path, true);

    let after = runtime();
    after.block_on(async { drop(open(&path, &TABLES).await) });
    drop(after);

    let mut said = WARNINGS.0.lock().unwrap().clone();
    said.retain(|line| line.contains("An earlier build hid them"));
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains(r#"in ["b"]"#), "{said:?}");
}

#[test]
fn the_open_names_the_written_tables_once() {
    log::set_logger(&WARNINGS).unwrap();
    log::set_max_level(LevelFilter::Warn);
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("repo");
    write_and_stop(&path);
    for _ in 0..2 {
        let after = runtime();
        after.block_on(async { drop(open(&path, &TABLES).await) });
        drop(after);
    }

    let mut said = WARNINGS.0.lock().unwrap().clone();
    said.retain(|line| line.contains("not stopped cleanly"));
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains(r#"["a", "b"]"#), "{said:?}");
    assert!(said[0].contains("run `repair`"), "{said:?}");
}
