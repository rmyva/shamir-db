//! What a starting backup waits for, and what it refuses meanwhile.

use std::time::Duration;

use futures::poll;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_types::access::{Actor, ResourceMeta, ResourcePath};

use crate::engine::repo::{BoxRepoFactory, RepoConfig};
use crate::engine::table::TableConfig;

use super::support::open;

#[tokio::test]
async fn a_backup_waits_for_a_migration_run_whose_steps_stay_free() {
    let temp = tempfile::tempdir().unwrap();
    let db = open(temp.path()).await;
    let run = db.hold_off_backup_for_migration().expect("no backup runs");

    let backup = db.hold_dropped_data_within(Duration::from_secs(60));
    tokio::pin!(backup);
    assert!(poll!(&mut backup).is_pending(), "the run is under way");
    // A step of the run is not refused by the backup queued behind it.
    assert!(db.hold_off_backup("a step").is_ok());
    assert!(db.hold_off_backup_for_migration().is_err(), "no new run");

    drop(run);
    let held = backup.await.expect("the run has ended");
    assert!(db.hold_off_backup("a change").is_err());
    assert!(db.hold_off_backup_for_migration().is_err());
    drop(held);
    assert!(db.hold_off_backup_for_migration().is_ok());
}

#[tokio::test]
async fn a_backup_that_gives_up_leaves_no_waiter() {
    let temp = tempfile::tempdir().unwrap();
    let db = open(temp.path()).await;
    let _run = db.hold_off_backup_for_migration().expect("no backup runs");

    let wait = Duration::from_millis(50);
    assert!(db.hold_dropped_data_within(wait).await.is_none());
    assert!(db.hold_off_backup_for_migration().is_ok());
    assert!(db.hold_off_backup("a change").is_ok());
}

/// Who may not manage the table learns nothing of a running backup.
#[tokio::test]
async fn a_schema_change_is_authorized_before_the_backup_is_looked_at() {
    let temp = tempfile::tempdir().unwrap();
    let db = open(temp.path()).await;
    db.create_db("app").await.unwrap();
    let factory = BoxRepoFactory::in_memory();
    let config = RepoConfig::new("main", factory).add_table(TableConfig::new("items"));
    db.add_repo("app", config).await.unwrap();
    let meta = |mode| ResourceMeta {
        owner: Actor::System,
        group: None,
        mode,
    };
    for path in [
        ResourcePath::database("app"),
        ResourcePath::store("app", "main"),
    ] {
        db.set_resource_meta(&path, &meta(0o777)).await.unwrap();
    }
    db.set_resource_meta(&ResourcePath::table("app", "main", "items"), &meta(0o700))
        .await
        .unwrap();
    let _backup = db.hold_dropped_data().await;

    let mut batch = Batch::new();
    batch.id(1);
    batch.op("set", ddl::set_table_schema("items").build());
    let request = batch.try_build().expect("batch");
    let error = db
        .execute_as(Actor::User(8), "app", &request)
        .await
        .expect_err("not this caller's table");
    assert_eq!(error.code(), Some("access_denied"), "{error}");
}

#[tokio::test]
async fn the_dropped_tables_are_compacted_again_only_once_doubled() {
    let temp = tempfile::tempdir().unwrap();
    let db = open(temp.path()).await;
    let reclaimer = &db.reclaimer;
    let route = ("app", "main");
    assert!(!reclaimer.compaction_due(route, 31, 32));
    assert!(reclaimer.compaction_due(route, 32, 32));

    // A compaction that kept 31 of them: the next waits for 62.
    reclaimer.note_compacted(route, 31);
    assert!(!reclaimer.compaction_due(route, 32, 32));
    assert!(!reclaimer.compaction_due(route, 61, 32));
    assert!(reclaimer.compaction_due(route, 62, 32));

    // Another repository under the same name has a list of its own.
    assert!(!reclaimer.compaction_due(route, 1, 32));
    assert!(reclaimer.compaction_due(route, 32, 32));
    reclaimer.note_compacted(route, 31);
    let gone = [("app".to_string(), "main".to_string())];
    reclaimer.forget_dropped_rows(&gone).await;
    assert!(reclaimer.compaction_due(route, 32, 32));
}

/// A cascade removes indexes before the table: a backup copying meanwhile
/// would restore the table with half of them, so the drop is refused whole.
#[tokio::test]
async fn a_cascading_drop_is_refused_whole_while_a_backup_copies() {
    let temp = tempfile::tempdir().unwrap();
    let db = open(temp.path()).await;
    db.create_db("app").await.unwrap();
    let config =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items"));
    db.add_repo("app", config).await.unwrap();
    let table = db.get_table("app", "main", "items").await.unwrap();
    table.create_index("by_name", &["name"]).await.unwrap();
    let backup = db.hold_dropped_data().await;

    let mut batch = Batch::new();
    batch.op(
        "drop",
        ddl::drop_table("items")
            .repo("main")
            .cascade()
            .hmac("x")
            .build()
            .expect("op"),
    );
    let request = batch.try_build().expect("batch");
    let error = db
        .execute("app", &request)
        .await
        .expect_err("the copy holds the data still");

    assert_eq!(error.code(), Some("tx_conflict"), "{error:?}");
    let table = db.get_table("app", "main", "items").await.unwrap();
    assert!(table.any_index_exists("by_name").await);
    drop(backup);
    db.execute("app", &request).await.expect("after the backup");
}
