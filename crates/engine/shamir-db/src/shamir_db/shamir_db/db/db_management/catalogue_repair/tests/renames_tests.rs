//! A rename cut short is finished, or forgotten, never left in part.

use shamir_query_builder::batch::Batch;
use shamir_query_builder::doc;
use shamir_query_builder::response::BatchResponseExt;
use shamir_query_builder::write::insert;
use shamir_query_types::read::QueryRecord;
use shamir_test_diag::FlakeGuard;
use shamir_types::types::record_id::RecordId;

use crate::access::{Actor, ResourceMeta};
use crate::engine::table::TableConfig;
use crate::shamir_db::dict_scope::field_scope;
use crate::shamir_db::ShamirDb;
use crate::types::value::QueryValue;

use super::super::PendingRename;
use super::support::{database, has_row, open};

#[tokio::test]
async fn a_database_rename_that_fails_midway_is_finished() {
    let temp = tempfile::tempdir().unwrap();
    let (db, ids) = database(temp.path()).await;
    // The new database row, the removal of the old, then the repository row.
    db.system_store().arm_catalogue_write_fault(3);

    // Completed on the spot, so reported as done.
    db.rename_db("a", "b").await.unwrap();
    assert!(db.has_db("b") && !db.has_db("a"));
    drop(db);
    let db = open(temp.path()).await;

    assert!(db.has_db("b") && !db.has_db("a"));
    assert!(has_row(&db, "b", "main", &ids).await);
    assert!(db.held_out_repositories().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_repository_rename_that_fails_midway_is_finished() {
    let temp = tempfile::tempdir().unwrap();
    let (db, ids) = database(temp.path()).await;
    // The new repository row, the removal of the old, then the table row.
    db.system_store().arm_catalogue_write_fault(3);

    db.rename_repo_as("a", "main", "moved", Actor::System)
        .await
        .unwrap();
    drop(db);
    let db = open(temp.path()).await;

    assert!(has_row(&db, "a", "moved", &ids).await);
    assert!(!db.get_db("a").unwrap().has_repo("main"));
}

#[tokio::test]
async fn a_start_finishes_a_database_rename_a_crash_cut_short() {
    let temp = tempfile::tempdir().unwrap();
    let (db, ids) = database(temp.path()).await;
    let store = db.system_store();
    let mut row = store.load_database("a").await.unwrap().unwrap();
    let meta = ResourceMeta::from_record(&row);
    let rename = PendingRename::database("a", "b", &row);
    if let QueryValue::Map(fields) = &mut row {
        fields.insert("name".into(), QueryValue::Str("b".into()));
    }
    db.begin_rename(&rename).await.unwrap();
    store.save_database("b", &row, &meta).await.unwrap();
    store.remove_database("a").await.unwrap();
    drop(db);

    let db = open(temp.path()).await;

    assert!(db.has_db("b") && !db.has_db("a"));
    assert!(has_row(&db, "b", "main", &ids).await);
}

#[tokio::test]
async fn a_start_forgets_a_rename_that_had_changed_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let (db, ids) = database(temp.path()).await;
    let row = db.system_store().load_database("a").await.unwrap().unwrap();
    db.begin_rename(&PendingRename::database("a", "b", &row))
        .await
        .unwrap();
    drop(db);

    let db = open(temp.path()).await;

    assert!(db.has_db("a") && !db.has_db("b"));
    assert!(has_row(&db, "a", "main", &ids).await);
}

/// A table whose row names no store id, as one created before them.
async fn legacy_table(db: &ShamirDb, name: &str) {
    let meta = ResourceMeta::owned_enforced(Actor::System);
    db.system_store()
        .save_table("a", "main", name, false, None, &meta)
        .await
        .unwrap();
    let repo = db.get_db("a").unwrap().get_repo("main").unwrap();
    let permit = repo.write_domain().admit().await.unwrap();
    repo.add_table_admitted(TableConfig::new(name), &permit)
        .await
        .unwrap();
}

/// Commits one row through the journal and answers its id.
async fn commit_row(db: &ShamirDb, table: &str, name: &str) -> RecordId {
    let dictionary = field_scope(db, "a", "main", &["name"]).await;
    let mut batch = Batch::new();
    batch.transactional();
    batch.scopes([dictionary.scope]);
    let handle = batch
        .try_insert(
            "row",
            insert(table).row(doc! { "name" => name }),
            dictionary.resolver.as_ref(),
        )
        .unwrap();
    let response = db.execute("a", &batch.build()).await.unwrap();
    match response.result(&handle).unwrap().records.as_slice() {
        [QueryRecord::Full(_, Some(id))] => *id,
        other => panic!("expected the inserted row, got {other:?}"),
    }
}

/// Which of `ids` table `table` holds.
async fn holds(db: &ShamirDb, table: &str, ids: &[RecordId]) -> Vec<bool> {
    let table = db.get_db("a").unwrap().get_table("main", table).await;
    let found = table.unwrap().get_many(ids).await.unwrap();
    found.iter().map(Option::is_some).collect()
}

/// Journal writes of a table without a store id apply by name: a table created
/// again under that name must not receive them.
#[tokio::test]
async fn a_start_keeps_old_journal_writes_out_of_a_table_created_again() {
    let guard = FlakeGuard::new("a_start_keeps_old_journal_writes_out_of_a_table_created_again");
    let temp = tempfile::tempdir().unwrap();
    let (db, _) = database(temp.path()).await;
    legacy_table(&db, "legacy").await;
    let old = commit_row(&db, "legacy", "old").await;
    db.rename_table("a", "main", "legacy", "moved")
        .await
        .unwrap();
    guard.mark("renamed: removal of the old stores is scheduled");
    db.add_table("a", "main", "legacy", false).await.unwrap();
    let fresh = commit_row(&db, "legacy", "fresh").await;
    guard.mark("table created again and written, flushing");
    db.flush_all().await.unwrap();
    guard.mark("flushed");
    drop(db);

    let db = open(temp.path()).await;

    assert_eq!(holds(&db, "legacy", &[old, fresh]).await, [false, true]);
    assert_eq!(holds(&db, "moved", &[old, fresh]).await, [true, false]);
}
