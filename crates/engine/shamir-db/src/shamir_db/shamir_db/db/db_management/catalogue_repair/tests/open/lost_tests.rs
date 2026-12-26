//! A repository whose directory is gone stays closed until the loss is accepted.

use super::super::support::{database, open};

#[tokio::test]
async fn a_repository_without_its_directory_is_not_created_empty() {
    for journal in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let (db, _) = database(temp.path()).await;
        let row = db
            .system_store()
            .load_repository_record("a", "main")
            .await
            .unwrap()
            .unwrap();
        let store = std::path::PathBuf::from(row["path"].as_str().unwrap());
        let mut gone = store.clone();
        if journal {
            let mut name = store.file_name().unwrap().to_os_string();
            name.push(".shamirwal");
            gone.set_file_name(name);
        }
        drop(db);
        crate::wait_released::wait_released(&store).await;
        std::fs::remove_dir_all(&gone).unwrap();

        let db = open(temp.path()).await;
        assert!(!db.get_db("a").unwrap().has_repo("main"));
        assert!(!gone.exists(), "nothing was created");
        assert_eq!(db.lost_repositories().await.unwrap().len(), 1);

        db.accept_repository_loss("a", "main").await.unwrap();
        drop(db);
        let db = open(temp.path()).await;
        assert!(db.get_db("a").unwrap().has_repo("main"));
    }
}
