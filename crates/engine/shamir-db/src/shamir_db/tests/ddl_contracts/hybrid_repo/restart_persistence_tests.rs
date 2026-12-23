//! Hybrid-repo DDL persistence: config/catalogue survival across a full
//! `ShamirDb` restart (F-33 Step 4 #838 / Step 5 #839) and the
//! system-store record round-trip.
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

/// `CREATE REPO ... ENGINE 'hybrid'` against a durable `ShamirDb` (a
/// `data_root` exists) must succeed, and the table config
/// (index + schema/validator) created in it must survive a full `ShamirDb`
/// restart against the SAME `data_root` — while a row inserted into the
/// table must NOT survive, since hybrid keeps table data ephemeral
/// in-memory. This is the DDL-surface equivalent of Step 3's lower-level
/// `BoxRepoFactory::hybrid(...)`-built proof, now through the real
/// `CREATE REPO` / `ShamirDb::new` / reattach-on-boot path.
#[tokio::test]
async fn hybrid_repo_config_survives_restart_but_data_is_ephemeral() {
    let dir = tempfile::tempdir().unwrap();
    let sys_path = dir.path().join("meta.redb");

    // === Session 1: CREATE REPO ... ENGINE 'hybrid', add an index +
    // schema (validator), insert a row ===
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
        let resp = shamir
            .execute("appdb", &b.try_build().expect("batch request encoding"))
            .await
            .unwrap();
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
            Some(&shamir_query_types::write::DVal::String(
                "hyrepo".to_owned()
            ))
        );

        // Index on "name" (table config -> __info__ mirror, durable).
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

        // Schema / validator (also table config -> __info__ mirror).
        let mut b = Batch::new();
        b.id(3);
        b.set_table_schema(
            "sch",
            ddl::set_table_schema("items")
                .repo("hyrepo")
                .rules([ddl::field(["name"])
                    .string()
                    .required()
                    .build(scope.resolver.as_ref())
                    .unwrap()]),
        );
        shamir
            .execute("appdb", &b.try_build().expect("batch request encoding"))
            .await
            .unwrap();

        // Insert a row (table DATA -> ephemeral in-memory, must NOT survive).
        let mut b = Batch::new();
        b.id(4);
        b.scopes([scope.scope.clone()]);
        b.try_insert(
            "ins",
            write::Insert::with_repo("hyrepo", "items").row(doc! {
                "name" => "widget",
            }),
            scope.resolver.as_ref(),
        )
        .expect("insert build");
        let resp = shamir
            .execute("appdb", &b.try_build().expect("batch request encoding"))
            .await
            .unwrap();
        assert_eq!(resp.results[&OpSlot(0)].records.len(), 1);
    }

    // === Session 2: reopen on the SAME meta path ===
    let shamir = reinit_with_retry(sys_path).await;
    let db = shamir.get_db("appdb").expect("db must survive restart");
    assert!(
        db.has_repo("hyrepo"),
        "hybrid repo must be re-attached after restart"
    );
    assert!(
        db.has_table("hyrepo", "items"),
        "table catalogue must be restored on init"
    );

    // Table config (index + schema/validator) must have survived — checked
    // via the real DescribeTable DDL introspection surface. The reply is the
    // typed `DescribeTableReceipt` record; the persisted index and schema are
    // asserted from it directly.
    let mut b = Batch::new();
    b.id(5);
    b.describe_table("desc", ddl::describe_table("items").repo("hyrepo"));
    let resp = shamir
        .execute("appdb", &b.try_build().expect("batch request encoding"))
        .await
        .expect("describe_table must succeed as a typed reply");
    let record = &resp.results[&OpSlot(0)].records[0];
    let shamir_query_types::read::QueryRecord::TypedReply(dto) = record else {
        panic!("describe_table must be a typed reply row, got {record:?}")
    };
    let shamir_query_types::read::TypedReplyDto::DescribeTable(receipt) = &**dto else {
        panic!("the typed reply is the describe receipt, got {dto:?}")
    };
    assert_eq!(receipt.table, "items");
    assert_eq!(receipt.repo, "hyrepo");
    assert!(
        receipt.indexes.iter().any(|i| i.name == "name_idx"),
        "name_idx must survive restart in the describe reply, got {:?}",
        receipt.indexes
    );
    assert_eq!(
        receipt.schema.len(),
        1,
        "the 'name' rule must survive restart"
    );

    // Persistence supplement: the field rules survive restart in the
    // catalogue.
    let tables = shamir.system_store().load_tables().await.unwrap();
    let items = tables
        .iter()
        .find(|t| {
            t["db_name"] == "appdb" && t["repo_name"] == "hyrepo" && t["table_name"] == "items"
        })
        .expect("items catalogue row must survive restart");
    // The catalogue schema column stores the numeric field rules (numeric
    // `path` id lists); index survival is asserted from the typed describe
    // receipt above.
    let schema = items.get("schema").expect("schema section present");
    let shamir_types::types::value::QueryValue::List(rules) = schema else {
        panic!("schema column must be a list of numeric rules, got {schema:?}")
    };
    assert_eq!(
        rules.len(),
        1,
        "the single field rule must survive restart, got {rules:?}"
    );

    // But the inserted row must be GONE — table data is ephemeral in-memory.
    let scope = field_scope(&shamir, "appdb", "hyrepo", &["name"]).await;
    let mut b = Batch::new();
    b.id(6);
    b.scopes([scope.scope.clone()]);
    b.try_query(
        "r",
        Query::with_repo("hyrepo", "items").with_scope(scope.resolver.clone()),
    )
    .expect("query build");
    let resp = shamir
        .execute("appdb", &b.try_build().expect("batch request encoding"))
        .await
        .unwrap();
    assert_eq!(
        resp.results[&OpSlot(0)].records.len(),
        0,
        "hybrid repo table data must NOT survive restart (ephemeral by design)"
    );
}

/// `extract_storage_type` / `extract_path` round-trip: a hybrid repo's
/// persisted system-store record must read back `engine == "hybrid"` and
/// `path` set to the expected `<data_root>/<db>/<repo>` directory —
/// mirroring `durable_repo_file_mirrors_db_repo_tree`'s fjall check.
#[tokio::test]
async fn hybrid_repo_persists_engine_and_path_in_system_store() {
    let dir = tempfile::tempdir().unwrap();
    let sys_path = dir.path().join("meta");

    let shamir = ShamirDb::init(SystemStoreConfig::Fjall(sys_path.clone()))
        .await
        .unwrap();
    shamir.create_db("appdb").await.expect("create_db");

    let mut b = Batch::new();
    b.id(1);
    b.create_repo("cr", ddl::create_repo("hyrepo").engine("hybrid"));
    shamir
        .execute("appdb", &b.try_build().expect("batch request encoding"))
        .await
        .unwrap();

    let repos = shamir.system_store().load_repositories().await.unwrap();
    let record = repos
        .iter()
        .find(|r| r["db_name"] == "appdb" && r["repo_name"] == "hyrepo")
        .expect("hybrid repo record must be persisted");

    assert_eq!(
        record["engine"].as_str(),
        Some("hybrid"),
        "persisted engine field must read back 'hybrid'"
    );

    let expected_path = dir.path().join("appdb").join("hyrepo");
    assert_eq!(
        record["path"].as_str(),
        Some(expected_path.to_string_lossy().as_ref()),
        "persisted path must be the hybrid repo's info_path directory"
    );

    // The directory must actually exist on disk (fjall __info__/__interner__
    // mirror), mirroring `durable_repo_file_mirrors_db_repo_tree`.
    assert!(
        expected_path.exists(),
        "hybrid repo's info directory must exist at {}",
        expected_path.display()
    );
}
