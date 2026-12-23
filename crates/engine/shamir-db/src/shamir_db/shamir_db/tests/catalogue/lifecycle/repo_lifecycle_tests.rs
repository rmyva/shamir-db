//! Repository lifecycle across restart: rename preserves schema catalogue
//! fields, and a moved data directory reopens its own repository stores.

use super::helpers::reopen;
use crate::access::Actor;
use crate::engine::repo::{BoxRepoFactory, RepoConfig};
use crate::engine::table::TableConfig;
use crate::shamir_db::dict_scope::field_scope;
use crate::shamir_db::{ShamirDb, SystemStoreConfig};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;

#[tokio::test]
async fn rv_db_b26124d9_rename_preserves_schema_catalogue_fields() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("system.redb");
    let before_schema;
    let before_validator_id;
    let before_schema_version;
    {
        let db = ShamirDb::init(SystemStoreConfig::Fjall(path.clone()))
            .await
            .unwrap();
        db.create_db("before").await.unwrap();
        let repo_config = RepoConfig::new("old", BoxRepoFactory::in_memory())
            .add_table(TableConfig::new("items"));
        db.add_repo("before", repo_config).await.unwrap();

        // Real schema DDL through the query builder — this stamps
        // schema / schema_validator_id / schema_version in the table catalogue.
        let scope = field_scope(&db, "before", "old", &["email"]).await;
        let rules: Vec<_> = vec![ddl::field(["email"])
            .string()
            .required()
            .build(scope.resolver.as_ref())
            .unwrap()];
        let mut b = Batch::new();
        b.id(1);
        b.scopes([scope.scope.clone()]);
        b.set_table_schema(
            "ss",
            ddl::set_table_schema("items").repo("old").rules(rules),
        );
        db.execute("before", &b.try_build().expect("batch request encoding"))
            .await
            .unwrap();

        let before = db
            .system_store()
            .load_table_record("before", "old", "items")
            .await
            .unwrap()
            .expect("table row must exist pre-rename");
        before_schema = before.get("schema").cloned();
        before_validator_id = before.get("schema_validator_id").cloned();
        before_schema_version = before.get("schema_version").cloned();

        db.rename_repo_as("before", "old", "new", Actor::System)
            .await
            .unwrap();

        db.flush_all_for_test().await.unwrap();
    }
    let db = reopen(path).await;
    let saved = db
        .system_store()
        .load_table_record("before", "new", "items")
        .await
        .unwrap()
        .expect("renamed table row must survive reopen");
    // Exact equality with the pre-rename row's three schema fields.
    assert_eq!(saved.get("schema"), before_schema.as_ref());
    assert_eq!(
        saved.get("schema_validator_id"),
        before_validator_id.as_ref()
    );
    assert_eq!(saved.get("schema_version"), before_schema_version.as_ref());
}

/// A data directory moved to another path still opens its own repository
/// stores: repository paths under it are catalogued relative to it.
#[tokio::test]
async fn moved_data_directory_reopens_its_own_repository_stores() {
    let temp = tempfile::tempdir().unwrap();
    let original = temp.path().join("data");
    let moved = temp.path().join("moved");
    std::fs::create_dir_all(&original).unwrap();
    {
        let db = ShamirDb::init(SystemStoreConfig::Fjall(original.join("system.redb")))
            .await
            .unwrap();
        db.create_db("app").await.unwrap();
        let repo_config =
            RepoConfig::new("main", BoxRepoFactory::fjall(original.join("main.redb")));
        db.add_repo("app", repo_config).await.unwrap();
        db.flush_all_for_test().await.unwrap();
    }
    // The dropped stores release their file handles lazily; a rename
    // refused meanwhile (Windows) is retried.
    let mut renamed = false;
    for _ in 0..100 {
        if std::fs::rename(&original, &moved).is_ok() {
            renamed = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(renamed, "data directory could not be moved");

    let db = reopen(moved.join("system.redb")).await;
    let record = db
        .system_store()
        .load_repository_record("app", "main")
        .await
        .unwrap()
        .expect("repository row must survive the move");
    let path = record.get("path").and_then(|v| v.as_str()).unwrap();
    assert_eq!(
        std::path::Path::new(path),
        moved.join("main.redb"),
        "repository path must resolve under the moved data directory"
    );
    assert!(
        !original.exists(),
        "reopening must not recreate stores at the old location"
    );
}
