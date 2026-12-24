use std::time::Duration;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_types::admin::Retention;
use shamir_storage::types::Repo;
use tokio::runtime::Builder;

use crate::engine::repo::{BoxRepo, BoxRepoFactory, RepoConfig};
use crate::engine::table::TableConfig;
use crate::engine::tx::IsolationLevel;
use crate::shamir_db::ShamirDb;
use crate::types::value::InnerValue;

use super::support::{open, write_row};

async fn database_with_table(root: &std::path::Path) -> ShamirDb {
    let db = open(root).await;
    db.create_db("app").await.unwrap();
    let factory = BoxRepoFactory::fjall_raw(root.join("app").join("main"));
    let config = RepoConfig::new("main", factory).add_table(TableConfig::new("items"));
    db.add_repo("app", config).await.unwrap();
    db
}

async fn any_listed(backing: &BoxRepo, stores: &[String]) -> bool {
    let listed = backing.stores_list().await.unwrap();
    stores.iter().any(|store| listed.contains(store))
}

async fn all_leave(backing: &BoxRepo, stores: &[String]) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    while any_listed(backing, stores).await {
        assert!(
            tokio::time::Instant::now() < deadline,
            "the dropped table's stores were never removed"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn drop_table_removes_its_stores_once_unused() {
    let temp = tempfile::tempdir().unwrap();
    let db = database_with_table(temp.path()).await;
    let ids = write_row(&db, "main", "items").await;
    let repo = db.get_db("app").unwrap().get_repo("main").unwrap();
    let stores = repo.table_stores("items");
    let backing = repo.seed_backing_repo();
    let reader = repo.get_table("items").await.unwrap();

    assert!(db.drop_table("app", "main", "items").await.unwrap());
    // Longer than several removal retries.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(any_listed(&backing, &stores).await);
    assert!(reader.get_many(&ids).await.unwrap()[0].is_some());
    drop(reader);

    all_leave(&backing, &stores).await;
}

#[test]
fn a_dropped_tables_stores_are_removed_at_the_next_start() {
    let temp = tempfile::tempdir().unwrap();
    let runtime = Builder::new_current_thread().enable_all().build().unwrap();
    let (reader, stores) = runtime.block_on(async {
        let db = database_with_table(temp.path()).await;
        write_row(&db, "main", "items").await;
        let repo = db.get_db("app").unwrap().get_repo("main").unwrap();
        let stores = repo.table_stores("items");
        let reader = repo.get_table("items").await.unwrap();
        assert!(db.drop_table("app", "main", "items").await.unwrap());
        (reader, stores)
    });
    // The server dies before the removal: nothing runs after `block_on`.
    {
        let _context = runtime.enter();
        drop(reader);
    }
    drop(runtime);

    let runtime = Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async {
        let db = open(temp.path()).await;
        let repo = db.get_db("app").unwrap().get_repo("main").unwrap();
        all_leave(&repo.seed_backing_repo(), &stores).await;
    });
}

async fn listed_drops(db: &ShamirDb) -> Vec<String> {
    let records = db.system_store().dropped_tables_of(("app", "main")).await;
    records
        .unwrap()
        .into_iter()
        .map(|table| table.name)
        .collect()
}

/// The list holds the tables the journal still writes about, not every table
/// ever dropped.
#[tokio::test]
async fn the_list_of_dropped_tables_stays_small() {
    let temp = tempfile::tempdir().unwrap();
    let db = database_with_table(temp.path()).await;
    let repo = db.get_db("app").unwrap().get_repo("main").unwrap();
    let written = repo.get_table("items").await.unwrap();
    let (mut tx, snapshot) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    written
        .insert_tx(&InnerValue::Str("journalled".into()), Some(&mut tx))
        .await
        .unwrap();
    repo.commit_tx(tx).await.unwrap();
    drop(snapshot);
    drop(written);
    assert!(db.drop_table("app", "main", "items").await.unwrap());

    for n in 0..100 {
        let name = format!("short_{n}");
        db.add_table("app", "main", &name, false).await.unwrap();
        assert!(db.drop_table("app", "main", &name).await.unwrap());
    }

    let listed = listed_drops(&db).await;
    assert!(listed.len() < 40, "{}", listed.len());
    assert!(listed.iter().any(|name| name == "items"), "{listed:?}");
}

async fn stores_of(backing: &BoxRepo, table: &str) -> Vec<String> {
    let listed = backing.stores_list().await.unwrap();
    let name = format!("{table}--");
    listed
        .into_iter()
        .filter(|store| {
            ["__data__", "__info__", "__history__"]
                .iter()
                .any(|prefix| {
                    store
                        .strip_prefix(prefix)
                        .is_some_and(|rest| rest == table || rest.starts_with(&name))
                })
        })
        .collect()
}

#[tokio::test]
async fn rename_removes_the_old_stores_once_unused() {
    let temp = tempfile::tempdir().unwrap();
    let db = database_with_table(temp.path()).await;
    let ids = write_row(&db, "main", "items").await;
    let repo = db.get_db("app").unwrap().get_repo("main").unwrap();
    let old = repo.table_stores("items");
    let backing = repo.seed_backing_repo();

    db.rename_table("app", "main", "items", "moved")
        .await
        .unwrap();

    all_leave(&backing, &old).await;
    let moved = repo.get_table("moved").await.unwrap();
    assert!(moved.get_many(&ids).await.unwrap()[0].is_some());
}

/// The new stores belong to the live table: its own drop releases them, not
/// the last reader of the old name.
#[tokio::test]
async fn the_end_of_an_old_reader_keeps_the_stores_under_a_new_one() {
    let temp = tempfile::tempdir().unwrap();
    let db = database_with_table(temp.path()).await;
    let ids = write_row(&db, "main", "items").await;
    let repo = db.get_db("app").unwrap().get_repo("main").unwrap();
    let old = repo.table_stores("items");
    let backing = repo.seed_backing_repo();
    let before = repo.get_table("items").await.unwrap();

    db.rename_table("app", "main", "items", "moved")
        .await
        .unwrap();
    let after = repo.get_table("moved").await.unwrap();
    let new = repo.table_stores("moved");
    assert!(db.drop_table("app", "main", "moved").await.unwrap());
    drop(before);
    all_leave(&backing, &old).await;
    // Longer than several removal retries.
    tokio::time::sleep(Duration::from_millis(300)).await;

    assert!(any_listed(&backing, &new).await);
    assert!(after.get_many(&ids).await.unwrap()[0].is_some());
    drop(after);
    all_leave(&backing, &new).await;
}

#[tokio::test]
async fn a_failed_rename_removes_the_copy_and_keeps_the_table() {
    let temp = tempfile::tempdir().unwrap();
    let db = database_with_table(temp.path()).await;
    let ids = write_row(&db, "main", "items").await;
    let repo = db.get_db("app").unwrap().get_repo("main").unwrap();
    let backing = repo.seed_backing_repo();
    // The first catalogue write of a rename is its table row.
    db.system_store().arm_catalogue_write_fault(1);

    assert!(db
        .rename_table("app", "main", "items", "moved")
        .await
        .is_err());

    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    while !stores_of(&backing, "moved").await.is_empty() {
        assert!(tokio::time::Instant::now() < deadline, "the copy stays");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let kept = repo.get_table("items").await.unwrap();
    assert!(kept.get_many(&ids).await.unwrap()[0].is_some());
}

/// The retention is stored before the row that commits the table: a create cut
/// off right after that row keeps it.
#[tokio::test]
async fn a_create_cut_off_after_the_table_row_keeps_its_retention() {
    let temp = tempfile::tempdir().unwrap();
    let db = database_with_table(temp.path()).await;
    let policy = Retention {
        max_count: Some(3),
        ..Retention::default()
    };
    let mut batch = Batch::new();
    batch.op(
        "create",
        ddl::create_table("kept")
            .repo("main")
            .retention(policy)
            .build(),
    );
    let request = batch.try_build().expect("batch");

    // Park at each durable tail until the one that follows the table's row.
    let mut tail = db.system_store().arm_durability_tail_rendezvous(1);
    let server = db.clone();
    let create = tokio::spawn(async move { server.execute("app", &request).await });
    loop {
        tokio::time::timeout(Duration::from_secs(60), tail.parked())
            .await
            .expect("the create reaches a durable tail");
        let row = db.system_store().load_table_record("app", "main", "kept");
        if row.await.unwrap().is_some() {
            break;
        }
        let next = db.system_store().arm_durability_tail_rendezvous(1);
        tail.release();
        tail = next;
    }
    create.abort();
    assert!(create.await.is_err(), "cut off before it answered");
    drop(db);

    let db = open(temp.path()).await;
    let table = db.get_table("app", "main", "kept").await.unwrap();
    let stored = table.retention_config().await.unwrap();
    assert_eq!(stored.and_then(|policy| policy.max_count), Some(3));
}

async fn listed_count(backing: &BoxRepo, stores: &[String]) -> usize {
    let listed = backing.stores_list().await.unwrap();
    stores.iter().filter(|store| listed.contains(store)).count()
}

/// A removal writes the system store when it ends: a flush waits for it
/// instead of certifying that store under the write.
#[tokio::test]
async fn flush_all_waits_for_a_running_removal() {
    let temp = tempfile::tempdir().unwrap();
    let db = database_with_table(temp.path()).await;
    write_row(&db, "main", "items").await;
    let repo = db.get_db("app").unwrap().get_repo("main").unwrap();
    let stores = repo.table_stores("items");
    let backing = repo.seed_backing_repo();
    let reader = repo.get_table("items").await.unwrap();
    assert!(db.drop_table("app", "main", "items").await.unwrap());
    let before = listed_count(&backing, &stores).await;
    let list = db.reclaimer.hold_list().await;
    drop(reader);
    // The first store is gone, its entry cannot be struck: the removal runs.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    while listed_count(&backing, &stores).await == before {
        assert!(tokio::time::Instant::now() < deadline, "no removal ran");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let mut flush = Box::pin(db.flush_all_waiting());
    tokio::select! {
        done = &mut flush => panic!("flushed past a running removal: {done:?}"),
        () = db.reclaimer.flush_waiting() => {}
    }
    drop(list);

    flush.await.unwrap();
}

/// A repository kept busy by a long build may not keep backups from starting.
#[tokio::test]
async fn a_busy_repository_does_not_hold_backups_off() {
    let temp = tempfile::tempdir().unwrap();
    let db = database_with_table(temp.path()).await;
    write_row(&db, "main", "items").await;
    let repo = db.get_db("app").unwrap().get_repo("main").unwrap();
    let reader = repo.get_table("items").await.unwrap();
    assert!(db.drop_table("app", "main", "items").await.unwrap());

    let building = repo.write_domain().admit().await.unwrap();
    drop(reader);
    // Longer than several removal retries.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let backup = db.hold_dropped_data_within(Duration::from_secs(10)).await;
    assert!(
        backup.is_some(),
        "a removal holds backups off while it waits"
    );
    drop(building);
}
