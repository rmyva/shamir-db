use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::ShamirDb;
use std::fs;

use crate::backup::backup;
use crate::restore::{consume_restore_marker, restore, write_restore_marker};

#[tokio::test]
async fn restore_all_repos_once_retry_receipt_and_future_repo() {
    let directory = tempfile::TempDir::new().unwrap();
    let db = ShamirDb::init_memory().await.unwrap();
    db.create_db("app").await.expect("create_db");
    for name in ["one", "two"] {
        db.add_repo("app", RepoConfig::new(name, BoxRepoFactory::in_memory()))
            .await
            .unwrap();
    }
    let database = db.get_db("app").unwrap();
    let one = database.get_repo("one").unwrap();
    let two = database.get_repo("two").unwrap();
    let before_one = one.repo_identity().await.unwrap();
    let before_two = two.repo_identity().await.unwrap();
    let operation = write_restore_marker(directory.path()).unwrap();
    let marker = directory.path().join(".shamir_restore_epoch");
    let marker_bytes = fs::read(&marker).unwrap();
    // Simulate bump-before-marker-removal interruption on the first repo.
    one.apply_restore_operation(operation).await.unwrap();
    consume_restore_marker(directory.path(), &db).await.unwrap();
    assert!(!marker.exists());
    assert_eq!(one.repo_identity().await.unwrap().history_epoch, 1);
    assert_eq!(two.repo_identity().await.unwrap().history_epoch, 1);
    let first_restore_one = one.repo_identity().await.unwrap();
    let first_restore_two = two.repo_identity().await.unwrap();
    assert_ne!(first_restore_one.lineage_id, before_one.lineage_id);
    assert_ne!(first_restore_two.lineage_id, before_two.lineage_id);
    // Simulate marker deletion not surviving restart: durable receipts win.
    fs::write(&marker, marker_bytes).unwrap();
    consume_restore_marker(directory.path(), &db).await.unwrap();
    consume_restore_marker(directory.path(), &db).await.unwrap();
    assert_eq!(one.repo_identity().await.unwrap(), first_restore_one);
    assert_eq!(two.repo_identity().await.unwrap(), first_restore_two);
    db.add_repo(
        "app",
        RepoConfig::new("future", BoxRepoFactory::in_memory()),
    )
    .await
    .unwrap();
    consume_restore_marker(directory.path(), &db).await.unwrap();
    assert_eq!(
        database
            .get_repo("future")
            .unwrap()
            .repo_identity()
            .await
            .unwrap()
            .history_epoch,
        0
    );
    let next = write_restore_marker(directory.path()).unwrap();
    assert_ne!(operation, next, "a copied marker must not be adopted");
    consume_restore_marker(directory.path(), &db).await.unwrap();
    let second_restore_one = one.repo_identity().await.unwrap();
    assert_eq!(second_restore_one.history_epoch, 2);
    assert_ne!(second_restore_one.lineage_id, first_restore_one.lineage_id);
    let second_restore_two = two.repo_identity().await.unwrap();
    assert_eq!(second_restore_two.history_epoch, 2);
    assert_ne!(second_restore_two.lineage_id, first_restore_two.lineage_id);
}

#[tokio::test]
async fn corrupt_restore_marker_refused_without_bump() {
    let directory = tempfile::TempDir::new().unwrap();
    let db = ShamirDb::init_memory().await.unwrap();
    db.create_db("app").await.expect("create_db");
    db.add_repo("app", RepoConfig::new("main", BoxRepoFactory::in_memory()))
        .await
        .unwrap();
    let repo = db.get_db("app").unwrap().get_repo("main").unwrap();
    let before = repo.repo_identity().await.unwrap();
    let marker = directory.path().join(".shamir_restore_epoch");
    fs::write(&marker, b"invalid").unwrap();
    assert!(consume_restore_marker(directory.path(), &db).await.is_err());
    assert!(marker.exists());
    assert_eq!(repo.repo_identity().await.unwrap(), before);
}

#[tokio::test]
async fn physical_restore_replaces_backup_marker_before_publication_and_changes_lineage_per_restore(
) {
    let directory = tempfile::TempDir::new().unwrap();
    let source = directory.path().join("source");
    let snapshots = directory.path().join("snapshots");
    let destination = directory.path().join("restored");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("payload"), b"first backup").unwrap();
    let old = write_restore_marker(&source).unwrap();
    let snapshot = backup(&source, &snapshots).unwrap().dest_dir;
    restore(&snapshot, &destination, true).unwrap();
    let marker_path = destination.join(".shamir_restore_epoch");
    let first_marker = fs::read(&marker_path).unwrap();
    assert_eq!(&first_marker[..4], b"SRE1");
    assert_eq!(first_marker.len(), 20);
    assert_ne!(&first_marker[4..], &old);

    let db = ShamirDb::init_memory().await.unwrap();
    db.create_db("app").await.unwrap();
    db.add_repo("app", RepoConfig::new("main", BoxRepoFactory::in_memory()))
        .await
        .unwrap();
    let repo = db.get_db("app").unwrap().get_repo("main").unwrap();
    let initial = repo.repo_identity().await.unwrap();
    let retry_dir = directory.path().join("marker-retry");
    fs::create_dir(&retry_dir).unwrap();
    let retry_operation = write_restore_marker(&retry_dir).unwrap();
    consume_restore_marker(&retry_dir, &db).await.unwrap();
    let retry_identity = repo.repo_identity().await.unwrap();
    assert_eq!(retry_identity.history_epoch, initial.history_epoch + 1);
    fs::write(
        retry_dir.join(".shamir_restore_epoch"),
        [b"SRE1".as_slice(), retry_operation.as_slice()].concat(),
    )
    .unwrap();
    consume_restore_marker(&retry_dir, &db).await.unwrap();
    assert_eq!(repo.repo_identity().await.unwrap(), retry_identity);

    consume_restore_marker(&destination, &db).await.unwrap();
    let after_first_restore = repo.repo_identity().await.unwrap();
    assert_ne!(after_first_restore.lineage_id, retry_identity.lineage_id);

    // The second restore installs a separately-created backup, rather than
    // replaying the same snapshot; each restore must publish a fresh marker.
    fs::write(source.join("payload"), b"second backup").unwrap();
    let second_snapshots = directory.path().join("second-snapshots");
    let second_snapshot = backup(&source, &second_snapshots).unwrap().dest_dir;
    restore(&second_snapshot, &destination, true).unwrap();
    let second_marker = fs::read(&marker_path).unwrap();
    assert_ne!(&second_marker[4..], &first_marker[4..]);
    assert_eq!(
        fs::read(destination.join("payload")).unwrap(),
        b"second backup"
    );
    consume_restore_marker(&destination, &db).await.unwrap();
    let after_second_restore = repo.repo_identity().await.unwrap();
    assert_eq!(
        after_second_restore.history_epoch,
        after_first_restore.history_epoch + 1
    );
    assert_ne!(
        after_second_restore.lineage_id,
        after_first_restore.lineage_id
    );
}
