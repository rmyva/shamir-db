//! Hybrid-repo index persistence: a surviving index must be genuinely
//! USABLE for post-restart writes — across one restart and across two
//! restarts in a row (F-33 Step 5 #839) — proving interner coherence.
//!
//! Split out of the former `hybrid_repo_ddl_tests.rs` (layout cap); tests
//! are verbatim.

use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::doc;
use shamir_query_builder::write;
use shamir_query_builder::Query;
use shamir_query_types::read::OpSlot;

use crate::shamir_db::dict_scope::field_scope;

use crate::shamir_db::SystemStoreConfig;
use crate::ShamirDb;

use super::helpers::reinit_with_retry;

/// F-33 Step 5 (#839) — a surviving index must be genuinely USABLE for a
/// brand-new post-restart write, which is also the strongest possible
/// functional proof of interner coherence: if the post-restart interner
/// resolved "name" to a different id than the one baked into the surviving
/// index definition, this query would silently return zero results instead
/// of erroring.
#[tokio::test]
async fn hybrid_repo_index_genuinely_usable_post_restart() {
    let dir = tempfile::tempdir().unwrap();
    let sys_path = dir.path().join("meta.redb");

    // === Session 1: CREATE REPO ... ENGINE 'hybrid', index on "name", insert
    // a row, confirm the index finds it pre-restart ===
    {
        let shamir = ShamirDb::init(SystemStoreConfig::Fjall(sys_path.clone()))
            .await
            .unwrap();
        shamir.create_db("appdb").await.expect("create_db");

        let mut b = Batch::new();
        b.id(1);
        b.create_repo(
            "cr",
            ddl::create_repo("hyrepo")
                .engine("hybrid")
                .tables(["items"]),
        );
        shamir
            .execute("appdb", &b.try_build().expect("batch request encoding"))
            .await
            .unwrap();

        let scope = field_scope(&shamir, "appdb", "hyrepo", &["name"]).await;
        let mut b = Batch::new();
        b.id(2);
        b.create_index(
            "idx",
            ddl::create_index("name_idx", "items")
                .repo("hyrepo")
                .field("name")
                .build(scope.resolver.as_ref())
                .unwrap(),
        );
        b.scopes([scope.scope.clone()]);
        shamir
            .execute("appdb", &b.try_build().expect("batch request encoding"))
            .await
            .unwrap();

        let mut b = Batch::new();
        b.id(3);
        b.scopes([scope.scope.clone()]);
        b.try_insert(
            "ins",
            write::Insert::with_repo("hyrepo", "items").row(doc! {
                "name" => "old-widget",
            }),
            scope.resolver.as_ref(),
        )
        .expect("insert build");
        shamir
            .execute("appdb", &b.try_build().expect("batch request encoding"))
            .await
            .unwrap();

        // Pre-restart baseline: the index finds the row.
        let mut b = Batch::new();
        b.id(4);
        b.scopes([scope.scope.clone()]);
        b.try_query(
            "r",
            Query::with_repo("hyrepo", "items")
                .with_scope(scope.resolver.clone())
                .where_eq("name", "old-widget"),
        )
        .expect("query build");
        let resp = shamir
            .execute("appdb", &b.try_build().expect("batch request encoding"))
            .await
            .unwrap();
        assert_eq!(
            resp.results[&OpSlot(0)].records.len(),
            1,
            "pre-restart baseline: index must find the row it was built on"
        );
    }

    // === Session 2: reopen on the SAME meta path ===
    let shamir = reinit_with_retry(sys_path).await;

    // Insert a DIFFERENT row with a NEW value on the same indexed field.
    let scope = field_scope(&shamir, "appdb", "hyrepo", &["name"]).await;
    let mut b = Batch::new();
    b.id(5);
    b.scopes([scope.scope.clone()]);
    b.try_insert(
        "ins2",
        write::Insert::with_repo("hyrepo", "items").row(doc! {
            "name" => "new-widget",
        }),
        scope.resolver.as_ref(),
    )
    .expect("insert build");
    let resp = shamir
        .execute("appdb", &b.try_build().expect("batch request encoding"))
        .await
        .unwrap();
    assert_eq!(resp.results[&OpSlot(0)].records.len(), 1);

    // The query MUST find the new row via the surviving index. A silent
    // interner-id mismatch between the post-restart repo and the surviving
    // index definition would make this return 0 hits instead of erroring.
    let mut b = Batch::new();
    b.id(6);
    b.scopes([scope.scope.clone()]);
    b.try_query(
        "r_new",
        Query::with_repo("hyrepo", "items")
            .with_scope(scope.resolver.clone())
            .where_eq("name", "new-widget"),
    )
    .expect("query build");
    let resp = shamir
        .execute("appdb", &b.try_build().expect("batch request encoding"))
        .await
        .unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records.len(),
        1,
        "surviving index must be usable for a brand-new post-restart write \
         (interner must resolve 'name' to the same id the index was built on)"
    );

    // No stale postings, DDL-level: querying for the OLD pre-restart value
    // via the SAME index must return 0 hits (the row itself is gone —
    // table data is ephemeral by design).
    let mut b = Batch::new();
    b.id(7);
    b.scopes([scope.scope.clone()]);
    b.try_query(
        "r_old",
        Query::with_repo("hyrepo", "items")
            .with_scope(scope.resolver.clone())
            .where_eq("name", "old-widget"),
    )
    .expect("query build");
    let resp = shamir
        .execute("appdb", &b.try_build().expect("batch request encoding"))
        .await
        .unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records.len(),
        0,
        "querying the pre-restart value via the surviving index must find \
         nothing post-restart (no stale postings, data is ephemeral)"
    );
}

/// F-33 Step 5 (#839) — two full restart cycles in a row: the surviving
/// index must stay usable and coherent on the SECOND reattach too, not just
/// the first. A "warm-then-cold-again" open sequence is a plausible spot for
/// drift (e.g. accidentally re-persisting/duplicating index state, or losing
/// it) that a single-restart test would not catch.
#[tokio::test]
async fn hybrid_repo_index_stays_usable_across_two_restarts() {
    let dir = tempfile::tempdir().unwrap();
    let sys_path = dir.path().join("meta.redb");

    // === Session 1: CREATE REPO ... ENGINE 'hybrid', index on "name" ===
    {
        let shamir = ShamirDb::init(SystemStoreConfig::Fjall(sys_path.clone()))
            .await
            .unwrap();
        shamir.create_db("appdb").await.expect("create_db");

        let mut b = Batch::new();
        b.id(1);
        b.create_repo(
            "cr",
            ddl::create_repo("hyrepo")
                .engine("hybrid")
                .tables(["items"]),
        );
        shamir
            .execute("appdb", &b.try_build().expect("batch request encoding"))
            .await
            .unwrap();

        let scope = field_scope(&shamir, "appdb", "hyrepo", &["name"]).await;
        let mut b = Batch::new();
        b.id(2);
        b.create_index(
            "idx",
            ddl::create_index("name_idx", "items")
                .repo("hyrepo")
                .field("name")
                .build(scope.resolver.as_ref())
                .unwrap(),
        );
        b.scopes([scope.scope.clone()]);
        shamir
            .execute("appdb", &b.try_build().expect("batch request encoding"))
            .await
            .unwrap();

        let mut b = Batch::new();
        b.id(3);
        b.scopes([scope.scope.clone()]);
        b.try_insert(
            "ins",
            write::Insert::with_repo("hyrepo", "items").row(doc! {
                "name" => "gen1",
            }),
            scope.resolver.as_ref(),
        )
        .expect("insert build");
        shamir
            .execute("appdb", &b.try_build().expect("batch request encoding"))
            .await
            .unwrap();
    }

    // === Session 2: reopen after FIRST restart, write a new generation-2
    // row, confirm both the new write and the surviving config are usable ===
    {
        let shamir = reinit_with_retry(sys_path.clone()).await;
        let scope = field_scope(&shamir, "appdb", "hyrepo", &["name"]).await;

        let mut b = Batch::new();
        b.id(4);
        b.scopes([scope.scope.clone()]);
        b.try_insert(
            "ins2",
            write::Insert::with_repo("hyrepo", "items").row(doc! {
                "name" => "gen2",
            }),
            scope.resolver.as_ref(),
        )
        .expect("insert build");
        let resp = shamir
            .execute("appdb", &b.try_build().expect("batch request encoding"))
            .await
            .unwrap();
        assert_eq!(resp.results[&OpSlot(0)].records.len(), 1);

        let mut b = Batch::new();
        b.id(5);
        b.scopes([scope.scope.clone()]);
        b.try_query(
            "r_gen2",
            Query::with_repo("hyrepo", "items")
                .with_scope(scope.resolver.clone())
                .where_eq("name", "gen2"),
        )
        .expect("query build");
        let resp = shamir
            .execute("appdb", &b.try_build().expect("batch request encoding"))
            .await
            .unwrap();
        assert_eq!(
            resp.results[&OpSlot(0)].records.len(),
            1,
            "index must be usable for a new write after the FIRST restart"
        );

        let mut b = Batch::new();
        b.id(6);
        b.scopes([scope.scope.clone()]);
        b.try_query(
            "r_gen1",
            Query::with_repo("hyrepo", "items")
                .with_scope(scope.resolver.clone())
                .where_eq("name", "gen1"),
        )
        .expect("query build");
        let resp = shamir
            .execute("appdb", &b.try_build().expect("batch request encoding"))
            .await
            .unwrap();
        assert_eq!(
            resp.results[&OpSlot(0)].records.len(),
            0,
            "generation-1 row must be gone after the FIRST restart (ephemeral data)"
        );
    }

    // === Session 3: reopen after the SECOND restart in a row ===
    let shamir = reinit_with_retry(sys_path).await;

    // DescribeTable: the index definition must still be there — no drift on
    // the second reattach (e.g. duplication, or silent loss). The reply is
    // the typed `DescribeTableReceipt` record.
    let mut b = Batch::new();
    b.id(7);
    b.describe_table("desc", ddl::describe_table("items").repo("hyrepo"));
    let resp = shamir
        .execute("appdb", &b.try_build().expect("batch request encoding"))
        .await
        .expect("describe_table must succeed as a typed reply (2nd restart)");
    let record = &resp.results[&OpSlot(0)].records[0];
    let shamir_query_types::read::QueryRecord::TypedReply(dto) = record else {
        panic!("describe_table must be a typed reply row, got {record:?}")
    };
    let shamir_query_types::read::TypedReplyDto::DescribeTable(receipt) = &**dto else {
        panic!("the typed reply is the describe receipt, got {dto:?}")
    };
    let name_idx = receipt
        .indexes
        .iter()
        .filter(|i| i.name == "name_idx")
        .count();
    assert_eq!(
        name_idx, 1,
        "name_idx must survive the SECOND restart exactly once, got {:?}",
        receipt.indexes
    );

    // Persistence supplement: the table's catalogue row survives the
    // SECOND restart (index survival and no-duplication are asserted from
    // the typed describe receipt above, which reads the persisted index
    // registries).
    let tables = shamir.system_store().load_tables().await.unwrap();
    assert!(
        tables.iter().any(|t| {
            t["db_name"] == "appdb" && t["repo_name"] == "hyrepo" && t["table_name"] == "items"
        }),
        "items catalogue row must survive the second restart"
    );

    // A brand-new generation-3 write must be found via the same index —
    // confirming interner coherence holds on the SECOND reattach too.
    let mut b = Batch::new();
    b.id(8);
    let scope = field_scope(&shamir, "appdb", "hyrepo", &["name"]).await;
    b.scopes([scope.scope.clone()]);
    b.try_insert(
        "ins3",
        write::Insert::with_repo("hyrepo", "items").row(doc! {
            "name" => "gen3",
        }),
        scope.resolver.as_ref(),
    )
    .expect("insert build");
    let resp = shamir
        .execute("appdb", &b.try_build().expect("batch request encoding"))
        .await
        .unwrap();
    assert_eq!(resp.results[&OpSlot(0)].records.len(), 1);

    let mut b = Batch::new();
    b.id(9);
    b.scopes([scope.scope.clone()]);
    b.try_query(
        "r_gen3",
        Query::with_repo("hyrepo", "items")
            .with_scope(scope.resolver.clone())
            .where_eq("name", "gen3"),
    )
    .expect("query build");
    let resp = shamir
        .execute("appdb", &b.try_build().expect("batch request encoding"))
        .await
        .unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records.len(),
        1,
        "index must remain usable for a new write after the SECOND restart"
    );

    // And BOTH prior generations' data must remain gone (ephemeral, no
    // resurrection/duplication across the second reattach either).
    let mut b = Batch::new();
    b.id(10);
    b.scopes([scope.scope.clone()]);
    b.try_query(
        "r_all_old",
        Query::with_repo("hyrepo", "items")
            .with_scope(scope.resolver.clone())
            .where_eq("name", "gen2"),
    )
    .expect("query build");
    let resp = shamir
        .execute("appdb", &b.try_build().expect("batch request encoding"))
        .await
        .unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records.len(),
        0,
        "generation-2 row must still be gone after the SECOND restart"
    );
}
