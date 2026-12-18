use shamir_query_builder::batch::Batch;
#[cfg(feature = "fjall")]
use shamir_query_builder::doc;
#[cfg(feature = "fjall")]
use shamir_query_builder::write;
#[cfg(feature = "fjall")]
use shamir_query_builder::Query;
#[cfg(feature = "fjall")]
use shamir_query_types::read::OpSlot;

use crate::engine::repo::{BoxRepoFactory, RepoConfig};
use crate::engine::table::TableConfig;
use crate::shamir_db::dict_scope::field_scope;
use crate::shamir_db::ShamirDb;
#[cfg(feature = "fjall")]
use crate::shamir_db::SystemStoreConfig;
use shamir_types::types::value::QueryValue;

// ============================================================================
// System store persistence tests
// ============================================================================

#[cfg(not(feature = "fjall"))]
#[tokio::test]
async fn unavailable_fjall_system_store_returns_error() {
    let path = tempfile::tempdir().unwrap().path().join("system");
    let result =
        crate::shamir_db::SystemStore::init(crate::shamir_db::SystemStoreConfig::Fjall(path)).await;
    match result {
        Err(crate::DbError::Storage(message)) => {
            assert!(message.contains("unavailable fjall backend"))
        }
        Err(error) => panic!("unexpected error: {error}"),
        Ok(_) => panic!("unavailable fjall backend unexpectedly succeeded"),
    }
}

#[tokio::test]
async fn test_create_db_persists() {
    let shamir = ShamirDb::init_memory().await.unwrap();

    shamir.create_db("production").await.expect("create_db");
    assert!(shamir.has_db("production"));

    // Verify persisted in system store
    let dbs = shamir.system_store().load_databases().await.unwrap();
    assert!(dbs.iter().any(|d| d["name"] == "production"));
}

#[tokio::test]
async fn test_remove_db_removes_from_system_store() {
    let shamir = ShamirDb::init_memory().await.unwrap();

    shamir.create_db("temp").await.expect("create_db");
    shamir.remove_db("temp").await.unwrap();

    let dbs = shamir.system_store().load_databases().await.unwrap();
    assert!(!dbs.iter().any(|d| d["name"] == "temp"));
}

#[tokio::test]
async fn test_add_repo_persists() {
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.create_db("production").await.expect("create_db");

    let config = RepoConfig::new("users_db", BoxRepoFactory::in_memory())
        .add_table(TableConfig::new("users"));
    shamir.add_repo("production", config).await.unwrap();

    let repos = shamir.system_store().load_repositories().await.unwrap();
    assert!(repos
        .iter()
        .any(|r| r["repo_name"] == "users_db" && r["db_name"] == "production"));
}

#[tokio::test]
async fn test_remove_repo_removes_from_system_store() {
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.create_db("production").await.expect("create_db");

    let config = RepoConfig::new("temp_repo", BoxRepoFactory::in_memory());
    shamir.add_repo("production", config).await.unwrap();
    shamir.remove_repo("production", "temp_repo").await.unwrap();

    let repos = shamir.system_store().load_repositories().await.unwrap();
    assert!(!repos.iter().any(|r| r["repo_name"] == "temp_repo"));
}

#[tokio::test]
async fn test_system_store_has_tables() {
    let shamir = ShamirDb::init_memory().await.unwrap();

    // System store should have settings, users, roles tables accessible
    let settings = shamir
        .system_store()
        .load_setting("nonexistent")
        .await
        .unwrap();
    assert!(settings.is_none());
}

#[tokio::test]
async fn test_settings_persistence() {
    let shamir = ShamirDb::init_memory().await.unwrap();

    shamir
        .system_store()
        .save_setting("max_connections", &QueryValue::Int(100))
        .await
        .unwrap();

    let val = shamir
        .system_store()
        .load_setting("max_connections")
        .await
        .unwrap();
    assert_eq!(val, Some(QueryValue::Int(100)));
}

#[tokio::test]
async fn test_multiple_repos_persist() {
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.create_db("production").await.expect("create_db");

    let config1 = RepoConfig::new("users_db", BoxRepoFactory::in_memory())
        .add_table(TableConfig::new("users"));
    let config2 = RepoConfig::new("products_db", BoxRepoFactory::in_memory())
        .add_table(TableConfig::new("products"));

    shamir.add_repo("production", config1).await.unwrap();
    shamir.add_repo("production", config2).await.unwrap();

    let repos = shamir.system_store().load_repositories().await.unwrap();
    let prod_repos: Vec<_> = repos
        .iter()
        .filter(|r| r["db_name"] == "production")
        .collect();
    assert_eq!(prod_repos.len(), 2);
}

// ============================================================================
// I.2 — table catalogue persistence (recovery data-replay enablement)
// ============================================================================

/// Count records returned by a `{"from": <table>}` read through the
/// high-level execute pipeline.
#[cfg(feature = "fjall")]
async fn read_count(shamir: &ShamirDb, db: &str, repo: &str, table: &str) -> usize {
    let mut b = Batch::new();
    b.id(1);
    b.try_query("q", Query::with_repo(repo, table))
        .expect("fixture query build");
    let req = b.to_request_via_msgpack().expect("batch request encoding");
    let resp = shamir.execute(db, &req).await.unwrap();
    resp.results[&OpSlot(0)].records.len()
}

/// Re-open the system store, retrying briefly while the previous session's
/// store still holds the redb file lock.
///
/// The system store is MemBuffer-wrapped, whose background flusher is woken
/// immediately on drop (`Notify::notify_one`) but releases the underlying
/// redb lock only once it has drained and exited — a few milliseconds
/// *after* the owning `ShamirDb` is dropped. Polling here is deterministic:
/// it returns as soon as the lock is free, and the bound only guards
/// against a genuinely stuck open. This is a test artifact of dropping and
/// re-opening the same on-disk store inside one process; production opens
/// the store exactly once per run.
#[cfg(feature = "fjall")]
async fn reinit_with_retry(sys_path: std::path::PathBuf) -> ShamirDb {
    for _ in 0..100 {
        match ShamirDb::init(SystemStoreConfig::Fjall(sys_path.clone())).await {
            Ok(shamir) => return shamir,
            Err(_) => tokio::time::sleep(std::time::Duration::from_millis(20)).await,
        }
    }
    ShamirDb::init(SystemStoreConfig::Fjall(sys_path))
        .await
        .expect("system store still locked after retries")
}

/// I.2 core proof: a repo + table created over a disk-backed (redb) store
/// must still exist after the ShamirDb is dropped and re-initialised over
/// the SAME underlying store — WITHOUT re-creating the table — and its
/// data must be readable. Before this fix `init` re-attached repos with an
/// empty table list, so the table didn't exist on restart.
#[cfg(feature = "fjall")]
#[tokio::test]
async fn table_catalogue_survives_restart() {
    let sys_dir = tempfile::tempdir().unwrap();
    let repo_dir = tempfile::tempdir().unwrap();
    let sys_path = sys_dir.path().join("system.redb");
    let repo_path = repo_dir.path().join("data.fjall");

    // === Session 1: create repo + table, write a record ===
    {
        let shamir = ShamirDb::init(SystemStoreConfig::Fjall(sys_path.clone()))
            .await
            .unwrap();
        shamir.create_db("production").await.expect("create_db");

        // `fjall_raw` (unbuffered): writes are durable on return and the
        // store releases synchronously on drop, so the repo store is
        // immediately re-openable by session 2.
        let config = RepoConfig::new("data", BoxRepoFactory::fjall_raw(repo_path.clone()))
            .add_table(TableConfig::new("users"));
        shamir.add_repo("production", config).await.unwrap();

        // Durable write through the high-level execute pipeline (execute_set
        // persists interner + counter).
        let mut b = Batch::new();
        b.id(1);
        let rs = field_scope(&shamir, "production", "data", &["name", "email"]).await;
        b.scopes([rs.scope]);
        b.try_insert(
            "ins",
            write::Insert::with_repo("data", "users").row(doc! {
                "name" => "Alice",
                "email" => "alice@example.com",
            }),
            &*rs.resolver,
        )
        .expect("fixture insert build");
        let ins = b.to_request_via_msgpack().expect("batch request encoding");
        let resp = shamir.execute("production", &ins).await.unwrap();
        assert_eq!(resp.results[&OpSlot(0)].records.len(), 1);

        assert_eq!(read_count(&shamir, "production", "data", "users").await, 1);
    }

    // === Session 2: re-init over the SAME store ===
    let shamir = reinit_with_retry(sys_path).await;

    // The table must EXIST after init, without anyone re-creating it.
    let db = shamir.get_db("production").expect("db restored");
    assert!(
        db.has_repo("data"),
        "repo should be re-attached from system store"
    );
    assert!(
        db.has_table("data", "users"),
        "table catalogue must be restored on init (I.2)"
    );

    // And its data must be readable through the restored table.
    assert_eq!(
        read_count(&shamir, "production", "data", "users").await,
        1,
        "row written before restart must be readable after restart"
    );
}

/// A table created via `ShamirDb::add_table` (the path the executor's
/// `CreateTable` now routes through) must survive a restart.
#[cfg(feature = "fjall")]
#[tokio::test]
async fn table_added_after_repo_survives_restart() {
    let sys_dir = tempfile::tempdir().unwrap();
    let repo_dir = tempfile::tempdir().unwrap();
    let sys_path = sys_dir.path().join("system.redb");
    let repo_path = repo_dir.path().join("data.fjall");

    {
        let shamir = ShamirDb::init(SystemStoreConfig::Fjall(sys_path.clone()))
            .await
            .unwrap();
        shamir.create_db("production").await.expect("create_db");

        // Repo created with NO inline tables (fjall_raw for synchronous
        // release on drop).
        let config = RepoConfig::new("data", BoxRepoFactory::fjall_raw(repo_path.clone()));
        shamir.add_repo("production", config).await.unwrap();

        // Table added afterwards — persisted via add_table.
        shamir
            .add_table("production", "data", "events", false)
            .await
            .unwrap();

        let mut b = Batch::new();
        b.id(1);
        let rs = field_scope(&shamir, "production", "data", &["kind"]).await;
        b.scopes([rs.scope]);
        b.try_insert(
            "ins",
            write::Insert::with_repo("data", "events").row(doc! {
                "kind" => "click",
            }),
            &*rs.resolver,
        )
        .expect("fixture insert build");
        let ins = b.to_request_via_msgpack().expect("batch request encoding");
        shamir.execute("production", &ins).await.unwrap();
    }

    let shamir = reinit_with_retry(sys_path).await;
    let db = shamir.get_db("production").expect("db restored");
    assert!(
        db.has_table("data", "events"),
        "table added via add_table must be restored after restart"
    );
    assert_eq!(read_count(&shamir, "production", "data", "events").await, 1);
}

/// A table dropped via `ShamirDb::drop_table` must NOT reappear after a
/// restart — its catalogue entry must be removed.
#[cfg(feature = "fjall")]
#[tokio::test]
async fn dropped_table_does_not_resurrect_after_restart() {
    let sys_dir = tempfile::tempdir().unwrap();
    let repo_dir = tempfile::tempdir().unwrap();
    let sys_path = sys_dir.path().join("system.redb");
    let repo_path = repo_dir.path().join("data.fjall");

    {
        let shamir = ShamirDb::init(SystemStoreConfig::Fjall(sys_path.clone()))
            .await
            .unwrap();
        shamir.create_db("production").await.expect("create_db");

        let config = RepoConfig::new("data", BoxRepoFactory::fjall_raw(repo_path.clone()))
            .add_table(TableConfig::new("keep"))
            .add_table(TableConfig::new("scratch"));
        shamir.add_repo("production", config).await.unwrap();

        // Drop one of the two tables.
        let removed = shamir
            .drop_table("production", "data", "scratch")
            .await
            .unwrap();
        assert!(removed);
    }

    let shamir = reinit_with_retry(sys_path).await;
    let db = shamir.get_db("production").expect("db restored");
    assert!(
        db.has_table("data", "keep"),
        "surviving table must still be present"
    );
    assert!(
        !db.has_table("data", "scratch"),
        "dropped table must not resurrect after restart"
    );
}

/// End-to-end I.2 catalogue persistence check via the system_store API:
/// the per-table records are actually written and reloaded.
#[tokio::test]
async fn table_catalogue_records_are_persisted() {
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.create_db("production").await.expect("create_db");

    let config = RepoConfig::new("data", BoxRepoFactory::in_memory())
        .add_table(TableConfig::new("users"))
        .add_table(TableConfig::new("orders"));
    shamir.add_repo("production", config).await.unwrap();

    let tables = shamir.system_store().load_tables().await.unwrap();
    let names: Vec<&str> = tables
        .iter()
        .filter(|t| t["db_name"] == "production" && t["repo_name"] == "data")
        .filter_map(|t| t["table_name"].as_str())
        .collect();
    assert!(names.contains(&"users"));
    assert!(names.contains(&"orders"));
}

/// Lane fkp5: every fixed system field spelling must be minted when the
/// system store opens, so the lookup-only read paths (`field_target` in
/// `load_database`, the databases-catalogue filters in `create_db`, the
/// cascade drop's `tables`-catalogue filters) never see an un-interned
/// fixed spelling. Session 1 only opens and drops the store, so the
/// reopened store is EMPTY — before the open-time mint, `load_database`'s
/// lookup-only `name` probe against the never-written databases catalogue
/// fails with `system field "name" is not interned` (the `internal`
/// empty-message faults from CI), and the later steps never even run.
#[cfg(feature = "fjall")]
#[tokio::test]
async fn reopened_persistent_system_store_mints_fixed_fields() {
    let sys_dir = tempfile::tempdir().unwrap();
    let sys_path = sys_dir.path().join("system.redb");

    // === Session 1: fresh persistent store, opened and dropped with ZERO rows ===
    {
        // Bound the handle so the block's end drops the store before reopen.
        let shamir = ShamirDb::init(SystemStoreConfig::Fjall(sys_path.clone()))
            .await
            .unwrap();
        let _released = shamir;
    }

    // === Session 2: reopen the SAME persistent store ===
    let shamir = reinit_with_retry(sys_path).await;

    // `load_database` builds a `FieldTarget` for the `name` spelling of the
    // EMPTY databases catalogue — pre-fix this is exactly the
    // `system field "name" is not interned` internal failure from CI;
    // absence of the row must read as `None`, not as an error.
    let loaded = shamir
        .system_store()
        .load_database("production")
        .await
        .expect("load_database on the empty reopened catalogue");
    assert!(loaded.is_none(), "nothing was persisted in session 1");

    // `create_db` over the reopened store, then the reloaded catalogue.
    shamir.create_db("production").await.expect("create_db");
    assert!(shamir.has_db("production"));
    let dbs = shamir.system_store().load_databases().await.unwrap();
    assert!(dbs.iter().any(|d| d["name"] == "production"));

    // A repo + table so the `tables` catalogue carries rows for the cascade.
    let config =
        RepoConfig::new("data", BoxRepoFactory::in_memory()).add_table(TableConfig::new("users"));
    shamir.add_repo("production", config).await.unwrap();

    // Cascade drop: `remove_db` tears down the repo and filters the
    // `tables` catalogue by `db_name`/`repo_name`/`table_name`.
    let removed = shamir.remove_db("production").await.expect("cascade drop");
    assert!(removed, "production must be removed by the cascade drop");
    assert!(!shamir.has_db("production"));
}
