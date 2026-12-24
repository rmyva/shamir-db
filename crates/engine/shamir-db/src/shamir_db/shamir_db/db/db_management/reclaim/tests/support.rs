use crate::wait_released::wait_released;
use std::path::{Path, PathBuf};
use std::time::Duration;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_types::types::record_id::RecordId;

use crate::shamir_db::{ShamirDb, SystemStoreConfig};
use crate::types::value::InnerValue;

const WAIT: Duration = Duration::from_secs(60);

/// Opens once no dropped instance holds a store lock.
pub(super) async fn open(root: &Path) -> ShamirDb {
    let system = root.join("system");
    wait_released(&system).await;
    ShamirDb::init(SystemStoreConfig::Fjall(system))
        .await
        .expect("open")
}

pub(super) async fn eventually(what: &str, mut holds: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while !holds() {
        assert!(tokio::time::Instant::now() < deadline, "never: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

pub(super) fn journal_of(dir: &Path) -> PathBuf {
    let mut name = dir.file_name().unwrap().to_os_string();
    name.push(".shamirwal");
    dir.with_file_name(name)
}

/// `CREATE REPO main` over the wire in database `app`.
pub(super) async fn create_repo(db: &ShamirDb, tables: &[&str]) {
    let mut batch = Batch::new();
    batch.id(1);
    batch.create_repo(
        "main",
        ddl::create_repo("main").tables(tables.iter().copied()),
    );
    db.execute("app", &batch.try_build().expect("batch"))
        .await
        .expect("create repo");
}

/// `DROP REPO main CASCADE` over the wire in database `app`.
pub(super) async fn drop_repo(db: &ShamirDb) {
    let mut batch = Batch::new();
    batch.id(2);
    batch.drop_repo(
        "drop",
        ddl::drop_repo("main")
            .hmac("test-hmac")
            .cascade()
            .build()
            .expect("build DropRepo"),
    );
    db.execute("app", &batch.try_build().expect("batch"))
        .await
        .expect("drop repo");
}

pub(super) async fn catalogued_dir(db: &ShamirDb, repo: &str) -> PathBuf {
    let record = db
        .system_store()
        .load_repository_record("app", repo)
        .await
        .unwrap()
        .expect("repository row");
    PathBuf::from(record.get("path").and_then(|path| path.as_str()).unwrap())
}

pub(super) async fn write_row(db: &ShamirDb, repo: &str, table: &str) -> Vec<RecordId> {
    let table = db
        .get_db("app")
        .unwrap()
        .get_table(repo, table)
        .await
        .unwrap();
    table
        .insert_many(&[InnerValue::Str("secret".into())])
        .await
        .unwrap()
}
