//! A repository whose store or journal directory is gone stays closed until
//! the loss is accepted, and nothing else of the catalogue changes.

use std::path::{Path, PathBuf};

use crate::types::value::QueryValue;
use crate::wait_released::wait_released;

use super::super::support::{add_repository, database, has_row, open};
use crate::shamir_db::shamir_db::repo_parts;

/// The directories of `a/main` that the case deletes, by which part is gone.
fn deleted_parts(store: &Path, gone: &str) -> Vec<PathBuf> {
    let [store_dir, journal] = repo_parts(store);
    match gone {
        "store" => vec![store_dir],
        "journal" => vec![journal],
        _ => vec![store_dir, journal],
    }
}

#[tokio::test]
async fn a_repository_with_a_deleted_directory_stays_lost_until_accepted() {
    for gone in ["store", "journal", "both"] {
        let temp = tempfile::tempdir().unwrap();
        let (db, _) = database(temp.path()).await;
        let sibling = add_repository(&db, temp.path(), "a", "side", "a-side").await;
        let sibling_store = temp.path().join("a-side");
        let row = db
            .system_store()
            .load_repository_record("a", "main")
            .await
            .unwrap()
            .unwrap();
        let store = PathBuf::from(row["path"].as_str().unwrap());
        let deleted = deleted_parts(&store, gone);
        drop(db);
        wait_released(&store).await;
        wait_released(&sibling_store).await;
        for part in &deleted {
            std::fs::remove_dir_all(part).unwrap();
        }

        let db = open(temp.path()).await;
        // Exactly the lost repository is closed; the sibling is untouched.
        let lost = db.lost_repositories().await.unwrap();
        let expected: Vec<(String, String, PathBuf)> = deleted
            .iter()
            .map(|part| ("a".to_string(), "main".to_string(), part.clone()))
            .collect();
        assert_eq!(lost.len(), 1, "case {gone}");
        assert!(expected.contains(&lost[0]), "case {gone}: {lost:?}");
        assert!(!db.get_db("a").unwrap().has_repo("main"));
        assert!(!deleted.iter().any(|part| part.exists()), "nothing created");
        assert!(has_row(&db, "a", "side", &sibling).await);

        db.accept_repository_loss("a", "main").await.unwrap();
        drop(db);
        wait_released(&sibling_store).await;
        let db = open(temp.path()).await;
        assert!(db.get_db("a").unwrap().has_repo("main"));
        assert!(has_row(&db, "a", "side", &sibling).await);
    }
}

/// An old repository row without the `on_disk` field opens without the loss
/// check, and its rows survive the reopen.
#[tokio::test]
async fn an_old_row_without_on_disk_opens_without_a_loss_check() {
    let temp = tempfile::tempdir().unwrap();
    let (db, ids) = database(temp.path()).await;
    let store = temp.path().join("a-main");
    let mut row = db
        .system_store()
        .load_repository_record("a", "main")
        .await
        .unwrap()
        .unwrap();
    if let QueryValue::Map(fields) = &mut row {
        assert!(fields.shift_remove("on_disk").is_some());
    } else {
        panic!("the repository record is a map");
    }
    // The save merges with the stored row, so the old shape is written as a
    // fresh row: the catalogued one is removed first.
    db.system_store()
        .remove_repository("a", "main")
        .await
        .unwrap();
    db.system_store().save_repository_meta(&row).await.unwrap();
    let rewritten = db
        .system_store()
        .load_repository_record("a", "main")
        .await
        .unwrap()
        .unwrap();
    assert!(rewritten.get("on_disk").is_none());
    drop(db);
    wait_released(&store).await;
    let db = open(temp.path()).await;

    assert!(db.lost_repositories().await.unwrap().is_empty());
    assert!(db.get_db("a").unwrap().has_repo("main"));
    assert!(has_row(&db, "a", "main", &ids).await);
}
