use std::path::Path;
use std::time::Duration;

use shamir_types::types::record_id::RecordId;

use crate::engine::repo::{BoxRepoFactory, RepoConfig};
use crate::engine::table::TableConfig;
use crate::shamir_db::{ShamirDb, SystemStoreConfig};
use crate::types::value::InnerValue;
use crate::DbResult;

pub(super) fn config(root: &Path) -> SystemStoreConfig {
    SystemStoreConfig::Fjall(root.join("system"))
}

/// Retries while a dropped instance still holds a fjall file lock.
pub(super) async fn try_open(root: &Path, hold_orphans: bool) -> DbResult<ShamirDb> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        let opened = if hold_orphans {
            ShamirDb::init_holding_orphans(config(root), Default::default()).await
        } else {
            ShamirDb::init(config(root)).await
        };
        match opened {
            Err(error)
                if error.to_string().contains("Locked")
                    && tokio::time::Instant::now() < deadline =>
            {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            opened => return opened,
        }
    }
}

pub(super) async fn open(root: &Path) -> ShamirDb {
    try_open(root, false).await.expect("open")
}

/// Arms every catalogue write from the n-th on to fail.
pub(super) const OUTAGE: usize = 1 << (usize::BITS - 1);

/// Database `a` with a disk repository `main`, one table `t` and one row.
pub(super) async fn database(root: &Path) -> (ShamirDb, Vec<RecordId>) {
    let db = open(root).await;
    db.create_db("a").await.unwrap();
    let ids = add_repository(&db, root, "a", "main", "a-main").await;
    (db, ids)
}

/// A disk repository in directory `dir`, with table `t` and one row.
pub(super) async fn add_repository(
    db: &ShamirDb,
    root: &Path,
    db_name: &str,
    repo: &str,
    dir: &str,
) -> Vec<RecordId> {
    let factory = BoxRepoFactory::fjall_raw(root.join(dir));
    let config = RepoConfig::new(repo, factory).add_table(TableConfig::new("t"));
    db.add_repo(db_name, config).await.unwrap();
    let table = db
        .get_db(db_name)
        .unwrap()
        .get_table(repo, "t")
        .await
        .unwrap();
    let ids = table
        .insert_many(&[InnerValue::Str("kept".into())])
        .await
        .unwrap();
    db.flush_all().await.unwrap();
    ids
}

/// The row of table `t` is there, under these names.
pub(super) async fn has_row(db: &ShamirDb, db_name: &str, repo: &str, ids: &[RecordId]) -> bool {
    let table = db
        .get_db(db_name)
        .expect("database")
        .get_table(repo, "t")
        .await
        .expect("table");
    table.get_many(ids).await.expect("read")[0].is_some()
}
