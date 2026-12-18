//! Tests for ShamirDb::flush_all — draining repo MemBuffers on graceful
//! shutdown so buffered commits survive a drop-and-reopen cycle.

use shamir_query_builder::batch::Batch;
use shamir_query_builder::doc;
use shamir_query_builder::write;
#[cfg(feature = "fjall")]
use shamir_query_builder::Query;
use shamir_query_types::read::OpSlot;

use crate::engine::repo::{BoxRepoFactory, RepoConfig};
use crate::engine::table::TableConfig;
#[cfg(feature = "fjall")]
use crate::shamir_db::dict_scope::field_scope;
#[cfg(feature = "fjall")]
#[cfg(feature = "fjall")]
use crate::shamir_db::SystemStoreConfig;
use crate::ShamirDb;

/// Re-open the system store, retrying briefly while the previous session's
/// store still holds the redb file lock (the MemBuffer-wrapped store releases
/// the lock a few ms after the owning `ShamirDb` is dropped).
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

/// A buffered commit (autocommit / execute) in a redb+MemBuffer repo is NOT
/// flushed to disk by default — only the ~500 ms background tick or an
/// explicit `flush()` drains the buffer. This test proves that `flush_all`
/// drains every repo's buffers so the data survives a full drop-and-reopen
/// cycle, closing the buffered-commit loss window on graceful shutdown.
#[cfg(feature = "fjall")]
#[tokio::test]
async fn buffered_commit_survives_graceful_flush_all() {
    let dir = tempfile::tempdir().unwrap();
    let sys_path = dir.path().join("meta.redb");
    let repo_path = dir.path().join("data.redb");

    // === Session 1: create durable repo + table, insert, flush_all, drop ===
    {
        let shamir = ShamirDb::init(SystemStoreConfig::Fjall(sys_path.clone()))
            .await
            .unwrap();
        shamir.create_db("appdb").await.expect("create_db");

        let config = RepoConfig::new("data", BoxRepoFactory::fjall(&repo_path))
            .add_table(TableConfig::new("items"));
        shamir.add_repo("appdb", config).await.unwrap();

        // Insert via execute (autocommit — buffered, NOT flushed by default).
        let mut b = Batch::new();
        b.id(1);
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
        let insert = b.to_request_via_msgpack().expect("batch request encoding");
        let resp = shamir.execute("appdb", &insert).await.unwrap();
        assert_eq!(resp.results[&OpSlot(0)].records.len(), 1);

        // Flush all buffers to durable backing — the shutdown drain path.
        shamir.flush_all_for_test().await.unwrap();
    }

    // === Session 2: reopen on the SAME meta path, read back ===
    let shamir = reinit_with_retry(sys_path).await;
    let db = shamir.get_db("appdb").expect("db must survive restart");
    assert!(
        db.has_repo("data"),
        "durable repo must be re-attached after restart"
    );

    let mut b = Batch::new();
    b.id(2);
    let rs = field_scope(&shamir, "appdb", "data", &["name", "qty"]).await;
    b.scopes([rs.scope]);
    b.try_query(
        "r",
        Query::with_repo("data", "items").with_scope(std::rc::Rc::clone(&rs.resolver)),
    )
    .expect("fixture query build");
    let read = b.to_request_via_msgpack().expect("batch request encoding");
    let resp = shamir.execute("appdb", &read).await.unwrap();
    let records = &resp.results[&OpSlot(0)].records;
    assert_eq!(
        records.len(),
        1,
        "data must survive restart after flush_all"
    );
    let r0 = crate::shamir_db::dict_scope::served_row(&records[0], &*rs.resolver, &["name", "qty"]);
    assert_eq!(r0.get("name").and_then(|v| v.as_str()), Some("widget"));
    assert_eq!(r0.get("qty").and_then(|v| v.as_i64()), Some(42));
}

/// `flush_all` on an in-memory home must return Ok without panicking —
/// flush on a non-durable store is a harmless no-op.
#[tokio::test]
async fn flush_all_is_safe_on_in_memory_home() {
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.create_db("testdb").await.expect("create_db");

    let config =
        RepoConfig::new("scratch", BoxRepoFactory::in_memory()).add_table(TableConfig::new("tmp"));
    shamir.add_repo("testdb", config).await.unwrap();

    // Insert a record so the table's stores are materialised.
    let mut b = Batch::new();
    b.id(1);
    let rs = field_scope(&shamir, "testdb", "scratch", &["val"]).await;
    b.scopes([rs.scope]);
    b.try_insert(
        "ins",
        write::Insert::with_repo("scratch", "tmp").row(doc! {
            "val" => "hello",
        }),
        &*rs.resolver,
    )
    .expect("fixture insert build");
    let insert = b.to_request_via_msgpack().expect("batch request encoding");
    let resp = shamir.execute("testdb", &insert).await.unwrap();
    assert_eq!(resp.results[&OpSlot(0)].records.len(), 1);

    // flush_all must succeed — no panic, no error.
    shamir.flush_all_for_test().await.unwrap();
}
