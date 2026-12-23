//! Durable-by-default tests for wire-created repos.
//!
//! Verifies that repositories created over the wire (via `CreateRepo` DDL)
//! survive a `ShamirDb` restart when the system store is durable, and that
//! explicit `engine: "in_memory"` remains ephemeral even in a durable home.

use shamir_query_builder::batch::Batch;
#[cfg(feature = "fjall")]
use shamir_query_builder::ddl;
#[cfg(feature = "fjall")]
use shamir_query_builder::doc;
#[cfg(feature = "fjall")]
use shamir_query_builder::write;
#[cfg(feature = "fjall")]
use shamir_query_builder::Query;
#[cfg(feature = "fjall")]
use shamir_query_types::read::OpSlot;

#[cfg(feature = "fjall")]
#[cfg(feature = "fjall")]
use crate::shamir_db::dict_scope::field_scope;

#[cfg(feature = "fjall")]
use crate::shamir_db::SystemStoreConfig;
#[cfg(feature = "fjall")]
use crate::ShamirDb;

/// Re-open the system store, retrying briefly while the previous session's
/// store still holds the redb file lock (the MemBuffer-wrapped store releases
/// the lock a few ms after the owning `ShamirDb` is dropped). Mirrors the
/// helper in `execute_tests`.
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
