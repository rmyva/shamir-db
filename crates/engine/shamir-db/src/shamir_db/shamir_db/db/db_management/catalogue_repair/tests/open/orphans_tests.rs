//! Repository rows without their database: held out, never taken over, and
//! restored on request.

use super::super::support::{database, has_row, open, try_open};

#[tokio::test]
async fn a_repository_without_its_database_is_held_until_restored() {
    let temp = tempfile::tempdir().unwrap();
    let (db, ids) = database(temp.path()).await;
    db.system_store().remove_database("a").await.unwrap();
    drop(db);

    let refused = try_open(temp.path(), false).await;
    let error = refused.err().expect("a strict start refuses");
    assert!(error.to_string().contains("a/main"), "{error}");

    let db = try_open(temp.path(), true).await.expect("held out");
    assert_eq!(
        db.held_out_repositories().await.unwrap(),
        [("a".to_string(), "main".to_string())]
    );
    assert!(!db.has_db("a"));
    assert!(db.create_db("A").await.is_err());
    db.create_db("other").await.unwrap();
    assert!(db.rename_db("other", "a").await.is_err());

    db.adopt_database("a").await.unwrap();
    drop(db);
    let db = open(temp.path()).await;
    assert!(has_row(&db, "a", "main", &ids).await);
}
