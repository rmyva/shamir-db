//! Durable-by-default tests for wire-created repos.
//!
//! Verifies that repositories created over the wire (via `CreateRepo` DDL)
//! survive a `ShamirDb` restart when the system store is durable, and that
//! explicit `engine: "in_memory"` remains ephemeral even in a durable home.

use crate::engine::repo::{repo_types::BoxRepoFactory, RepoConfig};
use crate::shamir_db::ShamirDb;
use crate::wait_released::wait_released;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
#[cfg(feature = "fjall")]
use shamir_query_builder::doc;
#[cfg(feature = "fjall")]
use shamir_query_builder::write;
use shamir_query_builder::Query;
use shamir_query_types::read::OpSlot;
#[cfg(feature = "fjall")]
use shamir_storage::durable_dir::synced_under;
use shamir_storage::types::Repo;

#[cfg(feature = "fjall")]
use crate::shamir_db::dict_scope::field_scope;

#[cfg(feature = "fjall")]
use crate::shamir_db::SystemStoreConfig;

/// Reopens once the dropped instance has released its stores.
#[cfg(feature = "fjall")]
async fn reinit_with_retry(sys_path: std::path::PathBuf) -> ShamirDb {
    wait_released(&sys_path).await;
    ShamirDb::init(SystemStoreConfig::Fjall(sys_path))
        .await
        .expect("reopen the system store")
}

/// A repo created via the wire `CreateRepo` op (engine NOT specified) with a
/// durable home must survive a full drop-and-reopen cycle. Data inserted in
/// session 1 must be readable in session 2 — proving both that the redb file
/// was created on disk *and* the catalogue record was persisted correctly.
#[cfg(feature = "fjall")]
#[tokio::test]
async fn boot_groups_tables_by_database_and_repository() {
    let dir = tempfile::tempdir().unwrap();
    let sys_path = dir.path().join("meta");
    {
        let shamir = ShamirDb::init(SystemStoreConfig::Fjall(sys_path.clone()))
            .await
            .unwrap();
        for (db, table) in [("alpha", "one"), ("beta", "two")] {
            shamir.create_db(db).await.unwrap();
            let mut batch = Batch::new();
            batch.id(1);
            batch.create_repo(
                "create",
                ddl::create_repo("shared")
                    .engine("in_memory")
                    .tables([table]),
            );
            shamir
                .execute(db, &batch.try_build().unwrap())
                .await
                .unwrap();
        }
    }
    let reopened = reinit_with_retry(sys_path).await;
    for (db, present, absent) in [("alpha", "one", "two"), ("beta", "two", "one")] {
        let tables = reopened.get_db(db).unwrap().list_tables("shared").unwrap();
        assert!(tables.iter().any(|table| table == present));
        assert!(!tables.iter().any(|table| table == absent));
    }
}

#[cfg(feature = "fjall")]
#[tokio::test]
async fn wire_created_repo_is_durable_across_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let sys_path = dir.path().join("meta.redb");

    // === Session 1: create db + repo (no engine specified) + insert ===
    {
        let shamir = ShamirDb::init(SystemStoreConfig::Fjall(sys_path.clone()))
            .await
            .unwrap();
        shamir.create_db("appdb").await.expect("create_db");

        let mut b = Batch::new();
        b.id(1);
        b.create_repo("cr", ddl::create_repo("data").tables(["items"]));
        let create = b.try_build().expect("batch request encoding");
        let resp = shamir.execute("appdb", &create).await.unwrap();
        // create_repo payload order: created_repo, created, existed
        let shamir_query_types::read::QueryRecord::Result(
            shamir_query_types::write::DVal::Array(vals),
            None,
        ) = &resp.results[&OpSlot(0)].records[0]
        else {
            panic!("expected admin result array");
        };
        assert_eq!(
            vals.first(),
            Some(&shamir_query_types::write::DVal::String("data".to_owned()))
        );

        let mut b = Batch::new();
        b.id(2);
        let rs = field_scope(&shamir, "appdb", "data", &["name", "qty"]).await;
        b.scopes([rs.scope]);
        b.try_insert(
            "ins",
            write::Insert::with_repo("data", "items").row(doc! {
                "name" => "widget",
                "qty" => 42,
            }),
            &*rs.resolver,
        )
        .expect("fixture insert build");
        let insert = b.try_build().expect("batch request encoding");
        let resp = shamir.execute("appdb", &insert).await.unwrap();
        assert_eq!(resp.results[&OpSlot(0)].records.len(), 1);
    }

    // === Session 2: reopen on the SAME meta path, read back ===
    let shamir = reinit_with_retry(sys_path).await;
    let db = shamir.get_db("appdb").expect("db must survive restart");
    assert!(
        db.has_repo("data"),
        "durable repo must be re-attached after restart"
    );

    let mut b = Batch::new();
    b.id(3);
    let rs = field_scope(&shamir, "appdb", "data", &["name", "qty"]).await;
    b.scopes([rs.scope]);
    b.try_query(
        "r",
        Query::with_repo("data", "items").with_scope(std::rc::Rc::clone(&rs.resolver)),
    )
    .expect("fixture query build");
    let read = b.try_build().expect("batch request encoding");
    let resp = shamir.execute("appdb", &read).await.unwrap();
    let records = &resp.results[&OpSlot(0)].records;
    assert_eq!(
        records.len(),
        1,
        "data must survive restart in a durable repo"
    );
    let r0 = crate::shamir_db::dict_scope::served_row(&records[0], &*rs.resolver, &["name", "qty"]);
    assert_eq!(r0.get("name").and_then(|v| v.as_str()), Some("widget"));
    assert_eq!(r0.get("qty").and_then(|v| v.as_i64()), Some(42));
}

/// When the caller explicitly requests `engine: "in_memory"` inside a durable
/// home, the repo is ephemeral: data does NOT survive a restart. This test
/// verifies the opt-in ephemeral escape hatch works correctly.
#[cfg(feature = "fjall")]
#[tokio::test]
async fn explicit_in_memory_repo_is_ephemeral() {
    let dir = tempfile::tempdir().unwrap();
    let sys_path = dir.path().join("meta.redb");

    // === Session 1: create in_memory repo explicitly, insert ===
    {
        let shamir = ShamirDb::init(SystemStoreConfig::Fjall(sys_path.clone()))
            .await
            .unwrap();
        shamir.create_db("appdb").await.expect("create_db");

        let mut b = Batch::new();
        b.id(1);
        b.create_repo(
            "cr",
            ddl::create_repo("scratch")
                .engine("in_memory")
                .tables(["tmp"]),
        );
        let create = b.try_build().expect("batch request encoding");
        shamir.execute("appdb", &create).await.unwrap();

        let mut b = Batch::new();
        b.id(2);
        let rs = field_scope(&shamir, "appdb", "scratch", &["val"]).await;
        b.scopes([rs.scope]);
        b.try_insert(
            "ins",
            write::Insert::with_repo("scratch", "tmp").row(doc! {
                "val" => "gone",
            }),
            &*rs.resolver,
        )
        .expect("fixture insert build");
        let insert = b.try_build().expect("batch request encoding");
        let resp = shamir.execute("appdb", &insert).await.unwrap();
        assert_eq!(resp.results[&OpSlot(0)].records.len(), 1);
    }

    // === Session 2: repo is re-attached (catalogue persisted), but data is gone ===
    let shamir = reinit_with_retry(sys_path).await;
    let db = shamir.get_db("appdb").expect("db must survive restart");
    assert!(
        db.has_repo("scratch"),
        "ephemeral repo catalogue must survive restart"
    );

    let mut b = Batch::new();
    b.id(3);
    let rs = field_scope(&shamir, "appdb", "scratch", &["val"]).await;
    b.scopes([rs.scope]);
    b.try_query(
        "r",
        Query::with_repo("scratch", "tmp").with_scope(std::rc::Rc::clone(&rs.resolver)),
    )
    .expect("fixture query build");
    let read = b.try_build().expect("batch request encoding");
    let resp = shamir.execute("appdb", &read).await.unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records.len(),
        0,
        "in_memory repo data must NOT survive restart"
    );
}

/// A durable wire-created repo "data" in db "appdb" must produce a directory at
/// `<data_root>/appdb/data` on disk (fjall is directory-based),
/// mirroring the db→repo tree.
#[cfg(feature = "fjall")]
#[tokio::test]
async fn durable_repo_file_mirrors_db_repo_tree() {
    let dir = tempfile::tempdir().unwrap();
    let sys_path = dir.path().join("meta");

    let shamir = ShamirDb::init(SystemStoreConfig::Fjall(sys_path.clone()))
        .await
        .unwrap();
    shamir.create_db("appdb").await.expect("create_db");

    let mut b = Batch::new();
    b.id(1);
    b.create_repo("cr", ddl::create_repo("data").tables(["items"]));
    let create = b.try_build().expect("batch request encoding");
    shamir.execute("appdb", &create).await.unwrap();

    let expected = dir.path().join("appdb").join("data");
    assert!(
        expected.exists(),
        "durable repo directory must exist at {}",
        expected.display()
    );
}

/// A new repository, its tables and its WAL are durable in their parents before
/// anything is acknowledged; reopening them creates nothing and syncs again.
#[cfg(feature = "fjall")]
#[tokio::test]
async fn new_repository_directories_are_synced_and_existing_ones_are_not() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let sys_path = root.join("meta");
    let db_dir = root.join("appdb");
    let repo_dir = db_dir.join("main");
    let wal_dir = db_dir.join("main.shamirwal");
    {
        let shamir = ShamirDb::init(SystemStoreConfig::Fjall(sys_path.clone()))
            .await
            .unwrap();
        shamir.create_db("appdb").await.unwrap();
        let mut batch = Batch::new();
        batch.id(1);
        batch.create_repo("create", ddl::create_repo("main").tables(["items"]));
        shamir
            .execute("appdb", &batch.try_build().unwrap())
            .await
            .unwrap();
        let repo = shamir.get_db("appdb").unwrap().get_repo("main").unwrap();
        repo.repo_wal().await.unwrap();
    }
    let synced = synced_under(root);
    for entry in [&sys_path, &db_dir, &repo_dir, &wal_dir] {
        assert!(
            synced
                .iter()
                .any(|sync| sync.new_entry.as_ref() == Some(entry)
                    && Some(sync.dir.as_path()) == entry.parent()),
            "{entry:?} is not durable in its parent: {synced:?}"
        );
    }
    for store in [&sys_path, &repo_dir] {
        let keyspaces = store.join("keyspaces");
        assert!(
            synced.iter().any(|sync| sync.dir == keyspaces),
            "{keyspaces:?} is not synced: {synced:?}"
        );
    }

    let reopened = reinit_with_retry(sys_path).await;
    let repo = reopened.get_db("appdb").unwrap().get_repo("main").unwrap();
    repo.repo_wal().await.unwrap();
    let again = synced_under(root).split_off(synced.len());
    assert!(
        again.iter().all(|sync| sync.new_entry.is_none()),
        "{again:?}"
    );
    for dir in [db_dir.clone(), repo_dir.join("keyspaces")] {
        assert!(
            again.iter().any(|sync| sync.dir == dir),
            "{dir:?} is not synced at reopen: {again:?}"
        );
    }
}

async fn assert_first_read_is_warm(
    db: &ShamirDb,
    db_name: &str,
    repo_name: &str,
    table_name: &str,
) {
    let repo = db.get_db(db_name).unwrap().get_repo(repo_name).unwrap();
    let stores = repo.table_stores(table_name);
    assert_eq!(stores.len(), 3);
    let backing = repo.seed_backing_repo();
    let mut existing = backing.stores_list().await.unwrap();
    existing.sort();
    for store in stores {
        assert!(
            existing.contains(&store),
            "DDL left '{store}' unopened before its first read"
        );
    }

    let before_read = repo.table_release_probes(table_name);
    assert_eq!(before_read.len(), 2, "DDL must publish the table manager");
    let mut batch = Batch::new();
    batch.id(1);
    batch.query(
        "read",
        Query::with_repo(repo_name, table_name).unwrap_build(),
    );
    let request = batch.try_build().unwrap();
    let response = db.execute(db_name, &request).await.unwrap();
    assert!(response.results[&OpSlot(0)].records.is_empty());

    let after_read = repo.table_release_probes(table_name);
    assert_eq!(after_read.len(), before_read.len());
    assert!(before_read
        .iter()
        .zip(&after_read)
        .all(|(before, after)| before.ptr_eq(after)));
    let mut existing_after = backing.stores_list().await.unwrap();
    existing_after.sort();
    assert_eq!(
        existing, existing_after,
        "the first read must open no stores"
    );
}

#[tokio::test]
async fn create_table_opens_stores_before_reply_and_first_read_is_warm() {
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.create_db("ddl_open").await.unwrap();
    shamir
        .add_repo(
            "ddl_open",
            RepoConfig::new("main", BoxRepoFactory::in_memory()),
        )
        .await
        .unwrap();

    let mut batch = Batch::new();
    batch.id(1);
    batch.op("create", ddl::create_table("items").repo("main").build());
    let request = batch.try_build().unwrap();
    let response = shamir.execute("ddl_open", &request).await.unwrap();
    assert_eq!(response.results[&OpSlot(0)].records.len(), 1);

    assert_first_read_is_warm(&shamir, "ddl_open", "main", "items").await;
}

#[tokio::test]
async fn create_repo_with_tables_opens_stores_before_reply_and_first_read_is_warm() {
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.create_db("repo_open").await.unwrap();

    let mut batch = Batch::new();
    batch.id(1);
    batch.create_repo("create", ddl::create_repo("main").tables(["items"]));
    let request = batch.try_build().unwrap();
    let response = shamir.execute("repo_open", &request).await.unwrap();
    assert_eq!(response.results[&OpSlot(0)].records.len(), 1);

    assert_first_read_is_warm(&shamir, "repo_open", "main", "items").await;
}

#[cfg(feature = "fjall")]
#[tokio::test]
async fn create_table_on_persistent_repo_opens_stores_before_first_read() {
    let dir = tempfile::tempdir().unwrap();
    let shamir = ShamirDb::init(SystemStoreConfig::Fjall(dir.path().join("system")))
        .await
        .unwrap();
    shamir.create_db("persistent").await.unwrap();
    let repo_path = dir.path().join("repo");
    shamir
        .add_repo(
            "persistent",
            RepoConfig::new("main", BoxRepoFactory::fjall(repo_path)),
        )
        .await
        .unwrap();

    let mut batch = Batch::new();
    batch.id(1);
    batch.op("create", ddl::create_table("items").repo("main").build());
    let request = batch.try_build().unwrap();
    shamir.execute("persistent", &request).await.unwrap();

    assert_first_read_is_warm(&shamir, "persistent", "main", "items").await;
}
