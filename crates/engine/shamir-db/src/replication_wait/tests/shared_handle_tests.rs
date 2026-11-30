use std::sync::Arc;
use std::time::Duration;

use crate::engine::repo::{BoxRepoFactory, RepoConfig};
use crate::ShamirDb;
use shamir_test_diag::FlakeGuard;

#[tokio::test]
async fn facade_and_repo_accessor_return_one_shared_handle() {
    let guard = FlakeGuard::with_watchdog(
        "repl_accessor_returns_shared_repo_handle",
        Duration::from_secs(5),
    );
    let db = ShamirDb::init_memory().await.unwrap();
    assert!(db.changelog_tail_notify("absent", "main").is_none());
    db.create_db("app").await.unwrap();
    assert!(db.changelog_tail_notify("app", "missing").is_none());
    db.add_repo("app", RepoConfig::new("main", BoxRepoFactory::in_memory()))
        .await
        .unwrap();
    let repo = db.get_db("app").unwrap().get_repo("main").unwrap();
    // The journal is set up lazily by the first read: before it the accessor answers `None`.
    assert!(db.changelog_tail_notify("app", "main").is_none());
    db.read_changelog_from_journal("app", "main", 1, 1)
        .await
        .unwrap();
    let facade_first = db.changelog_tail_notify("app", "main").unwrap();
    let facade_second = db.changelog_tail_notify("app", "main").unwrap();
    let engine = repo.changelog_tail_notify().unwrap();
    assert!(Arc::ptr_eq(&facade_first, &facade_second));
    assert!(Arc::ptr_eq(&facade_first, &engine));
    guard.mark("facade-engine-pointer-equal");
    guard.note("absent-database", "None");
    guard.note("absent-repository", "None");
}
