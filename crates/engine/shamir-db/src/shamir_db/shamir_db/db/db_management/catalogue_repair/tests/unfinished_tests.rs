//! A rename whose record stays behind, or whose rows are still split: nothing
//! is moved on names alone, and no name of it is used before it is finished.

use std::path::Path;

use shamir_types::types::record_id::RecordId;

use crate::access::{Actor, ResourceMeta};
use crate::shamir_db::system_store::DatabaseIdentity;
use crate::shamir_db::ShamirDb;
use crate::types::value::QueryValue;

use super::super::PendingRename;
use super::support::{add_repository, database, has_row, open, OUTAGE};

// Database `a` with one repository of one table: the new database row, the old
// one, the repository rows, the table rows, then the record is cleared.
const DB_CLEARS: usize = 7;
// The repository rows, the table rows, then the record is cleared.
const REPO_CLEARS: usize = 5;

#[tokio::test]
async fn a_record_left_by_a_finished_database_rename_moves_nothing_more() {
    let temp = tempfile::tempdir().unwrap();
    let (db, ids) = database(temp.path()).await;
    db.system_store().arm_catalogue_write_fault(DB_CLEARS);

    db.rename_db("a", "b").await.unwrap();
    db.create_db("a").await.unwrap();
    let newer = add_repository(&db, temp.path(), "a", "main", "newer").await;
    // Another rename, by anyone, must not touch `b` either.
    db.create_db("c").await.unwrap();
    db.rename_db("c", "d").await.unwrap();
    drop(db);
    let db = open(temp.path()).await;

    assert!(has_row(&db, "b", "main", &ids).await);
    assert!(has_row(&db, "a", "main", &newer).await);
}

#[tokio::test]
async fn a_record_left_by_a_finished_repository_rename_moves_nothing_more() {
    let temp = tempfile::tempdir().unwrap();
    let (db, ids) = database(temp.path()).await;
    db.system_store().arm_catalogue_write_fault(REPO_CLEARS);

    db.rename_repo_as("a", "main", "old", Actor::System)
        .await
        .unwrap();
    let newer = add_repository(&db, temp.path(), "a", "main", "newer").await;
    drop(db);
    let db = open(temp.path()).await;

    assert!(has_row(&db, "a", "old", &ids).await);
    assert!(has_row(&db, "a", "main", &newer).await);
}

#[tokio::test]
async fn a_start_leaves_a_newer_database_to_itself() {
    let temp = tempfile::tempdir().unwrap();
    let (db, ids) = database(temp.path()).await;
    let store = db.system_store();
    let row = store.load_database("a").await.unwrap().unwrap();
    let meta = ResourceMeta::from_record(&row);
    let rename = PendingRename::database("a", "b", &row);
    let mut moved = row.clone();
    let mut newer = row.clone();
    if let QueryValue::Map(fields) = &mut moved {
        fields.insert("name".into(), QueryValue::Str("b".into()));
    }
    if let QueryValue::Map(fields) = &mut newer {
        let identity = DatabaseIdentity::new();
        fields.insert("identity".into(), QueryValue::Str(identity.to_string()));
    }
    db.begin_rename(&rename).await.unwrap();
    store.save_database("b", &moved, &meta).await.unwrap();
    db.move_database_rows("a", "b").await.unwrap();
    // A database of the old name, written without the record being read.
    store.save_database("a", &newer, &meta).await.unwrap();
    drop(db);

    let db = open(temp.path()).await;

    assert!(db.has_db("a") && db.has_db("b"));
    assert!(has_row(&db, "b", "main", &ids).await);
}

#[tokio::test]
async fn a_rename_that_never_began_never_takes_a_later_database() {
    let temp = tempfile::tempdir().unwrap();
    let (db, ids) = database(temp.path()).await;
    db.system_store().arm_catalogue_write_fault(OUTAGE | 1);

    assert!(db.rename_db("a", "b").await.is_err());
    // The record is still there, and no name is used while it is.
    assert!(db.create_db("b").await.is_err());
    db.system_store().arm_catalogue_write_fault(0);
    db.create_db("b").await.unwrap();
    drop(db);
    let db = open(temp.path()).await;

    assert!(has_row(&db, "a", "main", &ids).await);
    assert!(db.get_db("b").unwrap().list_repos().is_empty());
}

/// Two repositories, and the rename of `a` to `b` stopped after the first
/// new repository row: the rows are split between the names.
async fn split_rename(root: &Path) -> (ShamirDb, [Vec<RecordId>; 2]) {
    let (db, main) = database(root).await;
    let side = add_repository(&db, root, "a", "side", "a-side").await;
    db.system_store().arm_catalogue_write_fault(OUTAGE | 4);
    assert!(db.rename_db("a", "b").await.is_err());
    (db, [main, side])
}

#[tokio::test]
async fn a_drop_finishes_a_split_database_rename_first() {
    let temp = tempfile::tempdir().unwrap();
    let (db, _) = split_rename(temp.path()).await;

    assert!(db.remove_db("b").await.is_err());
    db.system_store().arm_catalogue_write_fault(0);
    assert!(db.remove_db("b").await.unwrap());
    drop(db);
    let db = open(temp.path()).await;

    assert!(!db.has_db("a") && !db.has_db("b"));
    assert!(db
        .system_store()
        .load_repositories()
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn a_create_finishes_a_split_database_rename_first() {
    let temp = tempfile::tempdir().unwrap();
    let (db, [main, side]) = split_rename(temp.path()).await;

    assert!(db.create_db("a").await.is_err());
    db.system_store().arm_catalogue_write_fault(0);
    db.create_db("a").await.unwrap();
    assert!(db.get_db("a").unwrap().list_repos().is_empty());
    drop(db);
    let db = open(temp.path()).await;

    assert!(has_row(&db, "b", "main", &main).await);
    assert!(has_row(&db, "b", "side", &side).await);
    assert!(db.get_db("a").unwrap().list_repos().is_empty());
}

#[tokio::test]
async fn a_backup_finishes_an_unfinished_rename_or_fails() {
    let temp = tempfile::tempdir().unwrap();
    let (db, _) = split_rename(temp.path()).await;
    let hold = db.hold_dropped_data().await;

    assert!(db.finish_unfinished_renames().await.is_err());
    db.system_store().arm_catalogue_write_fault(0);
    db.finish_unfinished_renames().await.unwrap();

    let rows = db.system_store().load_repositories().await.unwrap();
    assert!(rows
        .iter()
        .all(|row| row.get("db_name").and_then(QueryValue::as_str) == Some("b")));
    drop(hold);
}
