//! Phase F.2 — Durability test for populated-table RENAME.
//!
//! Proves that data committed BEFORE a rename survives a full
//! drop-and-reopen cycle (simulating a cold restart):
//!
//! 1. Create a table on a durable (fjall) system store.
//! 2. Insert N rows.
//! 3. Rename the table (force-drains the MVCC overlay into `__history__`,
//!    then copies stores).
//! 4. Drop the ShamirDb (cold restart).
//! 5. Reopen on the same path.
//! 6. Query the renamed table — ALL rows must be present.
//!
//! This is the critical durability gate: if `drain_to_history` failed to
//! land overlay entries in `__history__` before the store copy, the renamed
//! table would be empty after restart (silent data loss).

use shamir_db::shamir_db::SystemStoreConfig;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::doc;
use shamir_query_builder::write::insert;
use shamir_query_builder::Query;
use shamir_query_types::read::OpSlot;

/// Re-open the system store, retrying briefly while the previous session's
/// store still holds the file lock (mirrors `durable_repo_tests`).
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

/// Populated table rename survives a cold restart: every committed row
/// written before the rename is readable from the renamed table after
/// drop-and-reopen.
#[tokio::test]
async fn rename_populated_survives_cold_restart() {
    // F-68 (#895) cluster D / task #124: install a logger so the
    // `log::debug!`/`log::warn!` diagnostic instrumentation added to the
    // rename/pre_commit lock-and-drain path (see
    // docs/dev-artifacts/prompts/post-alpha/124-f68-cluster-d-hang-instrumentation.md)
    // actually reaches nextest's captured stdout if this test hangs again —
    // without an installed logger, `log`'s macros are silent no-ops.
    // `default_filter_or("debug")` sets the level CI needs (CI sets no
    // `RUST_LOG`) while still letting a local `RUST_LOG=...` override win.
    // `try_init` (not `init`) so a second call in the same process (nextest
    // can run multiple tests per binary) doesn't panic.
    let _ = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("debug"))
        .is_test(true)
        .try_init();

    let dir = tempfile::tempdir().unwrap();
    let sys_path = dir.path().join("meta.redb");

    // === Session 1: create db + repo + table, insert rows, rename ===
    {
        let shamir = ShamirDb::init(SystemStoreConfig::Fjall(sys_path.clone()))
            .await
            .unwrap();
        shamir.create_db("appdb").await.expect("create_db");

        // Create repo (durable — no engine specified) + table.
        let mut b = Batch::new();
        b.id(1);
        b.create_repo("cr", ddl::create_repo("main").tables(["users"]));
        shamir
            .execute(
                "appdb",
                &b.to_request_via_msgpack().expect("batch request encoding"),
            )
            .await
            .unwrap();
        // The repo handle must exist before interning fields and stamping
        // the wire scope, so this runs after the create_repo batch lands.
        let scope = crate::scope_util::field_scope(&shamir, "appdb", "main", &["name"]).await;

        // Insert 3 rows.
        for name in ["Alice", "Bob", "Carol"] {
            let mut b = Batch::new();
            b.id(2);
            b.scopes([scope.scope.clone()]);
            b.insert(
                "ins",
                insert("users")
                    .row(doc! { "name" => name })
                    .build(scope.resolver.as_ref())
                    .unwrap(),
            );
            shamir
                .execute(
                    "appdb",
                    &b.to_request_via_msgpack().expect("batch request encoding"),
                )
                .await
                .unwrap();
        }

        // Rename users → people (force-drains overlay before copy).
        let mut b = Batch::new();
        b.id(3);
        b.rename_table("rn", ddl::rename_table("users", "people").repo("main"));
        let resp = shamir
            .execute(
                "appdb",
                &b.to_request_via_msgpack().expect("batch request encoding"),
            )
            .await
            .unwrap();
        assert_eq!(
            resp.results[&OpSlot(0)].records[0].get_value_str("renamed_table"),
            Some("users")
        );

        // Verify data is readable BEFORE restart (sanity).
        let mut b = Batch::new();
        b.id(4);
        b.scopes([scope.scope.clone()]);
        b.try_query(
            "all",
            Query::from("people").with_scope(std::rc::Rc::clone(&scope.resolver)),
        )
        .unwrap();
        let resp = shamir
            .execute(
                "appdb",
                &b.to_request_via_msgpack().expect("batch request encoding"),
            )
            .await
            .unwrap();
        assert_eq!(
            resp.results[&OpSlot(0)].records.len(),
            3,
            "pre-restart: renamed table must have 3 rows"
        );
    } // ShamirDb dropped here — cold restart.

    // === Session 2: reopen on the SAME path, read back ===
    let shamir = reinit_with_retry(sys_path).await;

    // The renamed table must resolve.
    let mut b = Batch::new();
    b.id(1);
    let read_scope = crate::scope_util::field_scope(&shamir, "appdb", "main", &["name"]).await;
    b.scopes([read_scope.scope.clone()]);
    b.try_query(
        "all",
        Query::from("people").with_scope(std::rc::Rc::clone(&read_scope.resolver)),
    )
    .unwrap();
    let resp = shamir
        .execute(
            "appdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await
        .unwrap();
    let records = &resp.results[&OpSlot(0)].records;
    assert_eq!(
        records.len(),
        3,
        "post-restart: renamed table must still have all 3 rows (durability)"
    );

    // Verify specific names survived.
    let names: shamir_collections::TFxSet<_> = records
        .iter()
        .filter_map(|r| r.get_value_str("name").map(|s| s.to_string()))
        .collect();
    assert!(names.contains("Alice"), "Alice must survive restart");
    assert!(names.contains("Bob"), "Bob must survive restart");
    assert!(names.contains("Carol"), "Carol must survive restart");

    // The old name must NOT resolve after restart.
    let mut b = Batch::new();
    b.id(2);
    b.scopes([read_scope.scope.clone()]);
    b.try_query(
        "old",
        Query::from("users").with_scope(std::rc::Rc::clone(&read_scope.resolver)),
    )
    .unwrap();
    let result = shamir
        .execute(
            "appdb",
            &b.to_request_via_msgpack().expect("batch request encoding"),
        )
        .await;
    assert!(
        result.is_err(),
        "old table name must not resolve after restart"
    );
}
