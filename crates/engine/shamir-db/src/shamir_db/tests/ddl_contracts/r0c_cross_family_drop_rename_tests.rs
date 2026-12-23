//! R0-C (#1010) — DROP INDEX / RENAME INDEX must detect and refuse a
//! PRE-EXISTING cross-family name collision instead of silently resolving
//! to (DROP) the first matching family or (RENAME) every matching family.
//!
//! `CREATE INDEX`'s cross-family preflight (added by this same task) means a
//! collision can no longer be created through the normal DDL surface, so
//! these tests seed the collision directly through `TableManager` internals
//! (bypassing the CREATE preflight, exactly mirroring how a table that
//! predates the #1010 fix could have acquired one) and then drive DROP/RENAME
//! through the real `ShamirDb::execute` batch path to prove the handler-level
//! (DROP) / `TableManager::rename_index` (RENAME) refuse-on-collision guard
//! fires.

use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_types::read::OpSlot;
use shamir_types::core::interner::TouchInd;

use crate::engine::repo::repo_types::BoxRepoFactory;
use crate::engine::repo::RepoConfig;
use crate::engine::table::TableConfig;
use crate::ShamirDb;

use crate::shamir_db::dict_scope::field_scope;

/// In-memory `ShamirDb` with `testdb` / `main` / `items`, plus a regular
/// index and a sorted index BOTH named `"shared_name"` — seeded directly
/// through `TableManager` (the sorted branch bypasses `create_sorted_index_with_include`'s
/// #1010 preflight by calling `SortedIndexManager::register` directly),
/// simulating a pre-existing cross-family collision.
async fn setup_with_collision() -> ShamirDb {
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.create_db("testdb").await.expect("create_db");
    let repo_config =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items"));
    shamir.add_repo("testdb", repo_config).await.unwrap();

    let db = shamir.get_db("testdb").unwrap();
    let table = db.get_table("main", "items").await.unwrap();

    let interner = table.interner_for_test().get().await.unwrap();
    let city_key = match interner.touch_ind("city").unwrap() {
        TouchInd::Exists(k) | TouchInd::New(k) => k.id(),
    };

    table.create_index("shared_name", &["city"]).await.unwrap();

    let name_interned = match interner.touch_ind("shared_name").unwrap() {
        TouchInd::Exists(k) | TouchInd::New(k) => k.id(),
    };
    let sorted_def = crate::engine::index::sorted_index_manager::SortedIndexDefinition::new(
        name_interned,
        vec![city_key],
    );
    table
        .sorted_indexes_for_test()
        .register(sorted_def)
        .await
        .unwrap();

    shamir
}

/// `DROP INDEX "shared_name"` on a table where BOTH a regular and a sorted
/// index carry that name must be REFUSED with a clear diagnostic, not
/// silently resolve to dropping only the first match (the regular index,
/// per the handler's existing resolution order) and leaving the sorted
/// sibling behind.
///
/// This test fails against the pre-fix handler: the short-circuit `||` chain
/// (`drop_index(...) || drop_sorted_index(...) || drop_index2(...)`) would
/// drop ONLY the regular index and return `Ok` with `existed: true`,
/// silently leaving the colliding sorted index intact — the `expect_err`
/// below would panic on an `Ok` response.
#[tokio::test]
async fn drop_index_refuses_pre_existing_cross_family_collision() {
    let shamir = setup_with_collision().await;

    let mut b = Batch::new();
    b.id(1);
    b.drop_index(
        "d",
        ddl::drop_index("shared_name", "items")
            .repo("main")
            .hmac("test-tag")
            .build()
            .expect("valid DROP INDEX operation"),
    );
    let req = b.try_build().expect("batch request encoding");

    let err = shamir
        .execute("testdb", &req)
        .await
        .expect_err("DROP INDEX must refuse when the name collides across families");
    assert_eq!(err.code(), Some("cross_family_collision"));

    // Neither index was touched — both families must still carry the name.
    let db = shamir.get_db("testdb").unwrap();
    let table = db.get_table("main", "items").await.unwrap();
    assert!(
        table.index_exists("shared_name").await,
        "the regular index must be untouched after a refused DROP"
    );
    assert!(
        table.sorted_index_exists("shared_name").await,
        "the sorted index must be untouched after a refused DROP"
    );
}

/// `RENAME INDEX "shared_name" TO "..."` must be refused the same way, via
/// `TableManager::rename_index`'s own collision guard (added by this task) —
/// exercised directly at the engine layer (RENAME's wire op has no dedicated
/// admin-handler collision-refuse check of its own; it delegates entirely to
/// `TableManager::rename_index`, which is where the guard lives).
#[tokio::test]
async fn rename_index_refuses_pre_existing_cross_family_collision() {
    let shamir = setup_with_collision().await;
    let db = shamir.get_db("testdb").unwrap();
    let table = db.get_table("main", "items").await.unwrap();

    let err = table
        .rename_index("shared_name", "renamed", None)
        .await
        .expect_err("RENAME INDEX must refuse when the source name collides across families");
    let msg = err.to_string();
    assert!(
        msg.contains("shared_name"),
        "the error must name the colliding index: {msg}"
    );

    // Neither index was touched — both families must still carry the
    // ORIGINAL name, and "renamed" must not exist anywhere.
    assert!(table.index_exists("shared_name").await);
    assert!(table.sorted_index_exists("shared_name").await);
    assert!(!table.index_exists("renamed").await);
    assert!(!table.sorted_index_exists("renamed").await);
}

#[tokio::test]
async fn invalid_foreign_key_action_blocks_schema_rewrite_without_persisting() {
    let db = ShamirDb::init_memory().await.unwrap();
    db.create_db("testdb").await.unwrap();
    db.add_repo(
        "testdb",
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items")),
    )
    .await
    .unwrap();
    let manager = db.resolve_repo_interner("testdb", "main").await.unwrap();
    let interner = manager.get().await.unwrap();
    let first = interner.touch_ind("first").unwrap().into_key().id();
    let second = interner.touch_ind("second").unwrap().into_key().id();
    let make_rule = |id, fk: bool| {
        let mut rule = shamir_types::types::common::new_map();
        rule.insert(
            "path".into(),
            crate::types::value::QueryValue::List(vec![crate::types::value::QueryValue::Int(
                id as i64,
            )]),
        );
        rule.insert(
            "type".into(),
            crate::types::value::QueryValue::Str("string".into()),
        );
        if fk {
            let mut foreign = shamir_types::types::common::new_map();
            foreign.insert(
                "ref_table".into(),
                crate::types::value::QueryValue::Str("parents".into()),
            );
            foreign.insert(
                "ref_field".into(),
                crate::types::value::QueryValue::Str("id".into()),
            );
            foreign.insert(
                "on_delete".into(),
                crate::types::value::QueryValue::Str("invalid".into()),
            );
            rule.insert(
                "foreign_key".into(),
                crate::types::value::QueryValue::Map(foreign),
            );
        }
        crate::types::value::QueryValue::Map(rule)
    };
    let mut record = db
        .system_store()
        .load_table_record("testdb", "main", "items")
        .await
        .unwrap()
        .unwrap();
    if let crate::types::value::QueryValue::Map(ref mut fields) = record {
        fields.insert(
            "schema".into(),
            crate::types::value::QueryValue::List(vec![
                make_rule(first, false),
                make_rule(second, true),
            ]),
        );
    }
    db.system_store().save_table_meta(&record).await.unwrap();
    let before = db
        .system_store()
        .load_table_record("testdb", "main", "items")
        .await
        .unwrap()
        .unwrap();
    let mut batch = Batch::new();
    batch.id(0);
    let scope = field_scope(&db, "testdb", "main", &["first"]).await;
    batch.remove_schema_rule(
        "remove",
        ddl::remove_schema_rule("items", ["first"])
            .repo("main")
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    assert!(db
        .execute("testdb", &batch.try_build().unwrap())
        .await
        .is_err());
    let after = db
        .system_store()
        .load_table_record("testdb", "main", "items")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(before, after);
}

#[tokio::test]
async fn rv_db_9257b8e1_removing_missing_rule_keeps_schema_version() {
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.create_db("testdb").await.unwrap();
    shamir
        .add_repo(
            "testdb",
            RepoConfig::new("main", crate::engine::repo::BoxRepoFactory::in_memory())
                .add_table(TableConfig::new("items")),
        )
        .await
        .unwrap();
    let mut persisted = shamir_types::types::common::new_map();
    persisted.insert(
        "db_name".into(),
        crate::types::value::QueryValue::Str("testdb".into()),
    );
    persisted.insert(
        "repo_name".into(),
        crate::types::value::QueryValue::Str("main".into()),
    );
    persisted.insert(
        "table_name".into(),
        crate::types::value::QueryValue::Str("items".into()),
    );
    persisted.insert(
        "enable_indexes".into(),
        crate::types::value::QueryValue::Bool(false),
    );
    persisted.insert(
        "schema_version".into(),
        crate::types::value::QueryValue::Int(0),
    );
    let persisted_value = crate::types::value::QueryValue::Map(persisted);
    shamir
        .system_store()
        .save_table_meta(&persisted_value)
        .await
        .unwrap();
    let initial = shamir
        .system_store()
        .load_table_record("testdb", "main", "items")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        initial
            .get("schema_version")
            .and_then(|value| value.as_i64()),
        Some(0)
    );

    let mut batch = Batch::new();
    batch.id(0);
    let scope = field_scope(&shamir, "testdb", "main", &["does_not_exist"]).await;
    batch.remove_schema_rule(
        "remove",
        ddl::remove_schema_rule("items", ["does_not_exist"])
            .repo("main")
            .build(scope.resolver.as_ref())
            .unwrap(),
    );
    let request = batch.try_build().expect("batch request encoding");
    let response = shamir.execute("testdb", &request).await.unwrap();
    let result = &response.results[&OpSlot(0)];
    let record = &result.records[0];
    let crate::query::read::QueryRecord::TypedReply(dto) = record else {
        panic!("remove_schema_rule payload should be a typed reply row, got {record:?}");
    };
    let shamir_query_types::read::TypedReplyDto::SchemaReceipt(receipt) = &**dto else {
        panic!("the typed reply is the schema receipt, got {dto:?}");
    };
    let shamir_query_types::read::receipts::SchemaReceiptDto::Mutation {
        operation_tag,
        receipt,
    } = receipt
    else {
        panic!("remove_schema_rule is a schema mutation receipt, got {receipt:?}");
    };
    assert_eq!(*operation_tag, 54);
    assert_eq!(
        receipt.table, None,
        "members absent from the reply stay omitted"
    );
    assert_eq!(receipt.repo, None);
    assert_eq!(receipt.ok, None);
    assert_eq!(receipt.removed, Some(Some(false)));
    assert_eq!(
        receipt.schema_version, 0,
        "removed must be false and schema_version must be 0"
    );

    let schema = shamir
        .system_store()
        .load_table_record("testdb", "main", "items")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        schema
            .get("schema_version")
            .and_then(|value| value.as_i64()),
        Some(0)
    );
}
