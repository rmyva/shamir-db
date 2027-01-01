use crate::access::ResourceMeta;
use crate::engine::repo::{BoxRepoFactory, RepoConfig};
use crate::engine::table::TableConfig;
use crate::query::batch::BatchRequest;
use crate::shamir_db::ShamirDb;
use crate::types::value::QueryValue;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_types::read::{OpSlot, QueryRecord};
use shamir_query_types::write::DVal;

use crate::shamir_db::dict_scope::field_scope;

async fn fixture() -> ShamirDb {
    ShamirDb::init_memory().await.unwrap()
}

async fn schema_db() -> ShamirDb {
    let db = fixture().await;
    db.create_db("testdb").await.unwrap();
    db.add_repo(
        "testdb",
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("users")),
    )
    .await
    .unwrap();
    db
}

async fn schema_request(db: &ShamirDb, kind: &str) -> BatchRequest {
    let scope = field_scope(db, "testdb", "main", &["email"]).await;
    let mut batch = Batch::new();
    batch.id(1);
    batch.scopes([scope.scope.clone()]);
    let rule = || {
        ddl::field(["email"])
            .string()
            .build(scope.resolver.as_ref())
            .unwrap()
    };
    match kind {
        "set" => {
            batch.set_table_schema("schema", ddl::set_table_schema("users").rules(vec![rule()]))
        }
        "add" => batch.add_schema_rule(
            "schema",
            ddl::add_schema_rule("users")
                .rule(rule())
                .build(scope.resolver.as_ref())
                .unwrap(),
        ),
        _ => batch.remove_schema_rule(
            "schema",
            ddl::remove_schema_rule("users", ["email"])
                .build(scope.resolver.as_ref())
                .unwrap(),
        ),
    };
    batch.try_build().expect("build request")
}

#[tokio::test]
async fn schema_handlers_take_namespace_before_repository_admission() {
    let db = schema_db().await;
    let repository = db.get_db("testdb").unwrap().get_repo("main").unwrap();
    for kind in ["set", "add", "remove"] {
        let namespace_guard = db.lock_replication_control().await;
        let request = schema_request(&db, kind).await;
        let mut operation = Box::pin(db.execute("testdb", &request));
        assert!(futures::poll!(&mut operation).is_pending());
        let mut admission = Box::pin(repository.write_domain().admit());
        assert!(futures::poll!(&mut admission).is_ready());
        drop(admission);
        drop(operation);
        drop(namespace_guard);
        let response = db.execute("testdb", &request).await.unwrap();
        assert!(response.results.contains_key(&OpSlot(0)));
    }
}

#[tokio::test]
async fn table_resource_meta_update_waits_for_namespace_before_catalogue_rmw() {
    let db = fixture().await;
    db.create_db("testdb").await.unwrap();
    db.add_repo(
        "testdb",
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("users")),
    )
    .await
    .unwrap();
    let path = crate::access::ResourcePath::table("testdb", "main", "users");
    let namespace_guard = db.lock_replication_control().await;
    let meta = ResourceMeta::open();
    let mut update = Box::pin(db.set_resource_meta(&path, &meta));
    assert!(futures::poll!(&mut update).is_pending());
    drop(namespace_guard);
    update.await.unwrap();
    assert_eq!(db.resource_meta(&path).await.unwrap(), ResourceMeta::open());
}

#[tokio::test]
async fn concurrent_create_table_serializes_duplicate_and_if_not_exists() {
    let db = schema_db().await;
    let create_request = |if_not_exists: bool| {
        let mut batch = Batch::new();
        batch.id(1);
        let name = if if_not_exists { "dupe_ignore" } else { "dupe" };
        let op = if if_not_exists {
            ddl::create_table(name).repo("main").if_not_exists().build()
        } else {
            ddl::create_table(name).repo("main").build()
        };
        batch.create_table("create", op);
        batch.try_build().expect("build request")
    };
    let request = create_request(false);
    let namespace_guard = db.lock_replication_control().await;
    let mut create = Box::pin(db.execute("testdb", &request));
    assert!(futures::poll!(&mut create).is_pending());
    let table_created = db
        .add_table_as_locked::<false>(
            "testdb",
            "main",
            "dupe",
            false,
            crate::access::Actor::System,
            &namespace_guard,
        )
        .await;
    assert!(table_created.is_ok());
    drop(namespace_guard);
    assert!(create.await.is_err());
    let duplicate = db.execute("testdb", &request).await;
    assert!(duplicate.is_err());

    let request = create_request(true);
    let namespace_guard = db.lock_replication_control().await;
    let mut create = Box::pin(db.execute("testdb", &request));
    assert!(futures::poll!(&mut create).is_pending());
    db.add_table_as_locked::<false>(
        "testdb",
        "main",
        "dupe_ignore",
        false,
        crate::access::Actor::System,
        &namespace_guard,
    )
    .await
    .unwrap();
    drop(namespace_guard);
    let ignored = create.await.unwrap();
    // create_table(if_not_exists) payload order: created_table, repo, created, existed
    let QueryRecord::Result(DVal::Array(vals), None) = &ignored.results[&OpSlot(0)].records[0]
    else {
        panic!("expected admin result array");
    };
    assert_eq!(
        vals.as_slice(),
        &[
            DVal::String("dupe_ignore".to_string()),
            DVal::String("main".to_string()),
            DVal::Bool(false),
            DVal::Bool(true)
        ],
        "if_not_exists create must report created=false (index 2), existed=true (index 3)"
    );
    let already_exists = db.execute("testdb", &request).await.unwrap();
    let QueryRecord::Result(DVal::Array(vals), None) =
        &already_exists.results[&OpSlot(0)].records[0]
    else {
        panic!("expected admin result array");
    };
    assert_eq!(
        vals.as_slice(),
        &[
            DVal::String("dupe_ignore".to_string()),
            DVal::String("main".to_string()),
            DVal::Bool(false),
            DVal::Bool(true)
        ],
        "duplicate if_not_exists create must report created=false (index 2), existed=true (index 3)"
    );
}

#[tokio::test]
async fn rv_db_30ac7f3a_rename_fails_closed_on_malformed_sibling_schema() {
    let db = fixture().await;
    db.create_db("testdb").await.unwrap();
    db.add_repo(
        "testdb",
        RepoConfig::new("repo", BoxRepoFactory::in_memory())
            .add_table(TableConfig::new("parent"))
            .add_table(TableConfig::new("child")),
    )
    .await
    .unwrap();

    let mut child = db
        .system_store()
        .load_table_record("testdb", "repo", "child")
        .await
        .unwrap()
        .unwrap();
    let QueryValue::Map(fields) = &mut child else {
        panic!("table catalogue record must be a map");
    };
    fields.insert(
        "schema".to_string(),
        QueryValue::List(vec![QueryValue::Int(1)]),
    );
    db.system_store().save_table_meta(&child).await.unwrap();

    let renamed = db.rename_table("testdb", "repo", "parent", "renamed").await;
    assert!(matches!(renamed, Err(crate::DbError::Validation(_))));
    let instance = db.get_db("testdb").unwrap();
    assert!(instance.has_table("repo", "parent"));
    assert!(!instance.has_table("repo", "renamed"));
}

/// Catalogue reads of one rename in a repository with so many other tables.
async fn rename_catalogue_reads(siblings: usize) -> usize {
    let db = fixture().await;
    db.create_db("testdb").await.unwrap();
    let mut config = RepoConfig::new("repo", BoxRepoFactory::in_memory());
    for index in 0..siblings {
        config = config.add_table(TableConfig::new(format!("sibling-{index}")));
    }
    config = config.add_table(TableConfig::new("target"));
    db.add_repo("testdb", config).await.unwrap();

    let store = db.system_store();
    store
        .load_table_record("testdb", "repo", "target")
        .await
        .unwrap()
        .unwrap();
    store.reset_table_catalogue_reads();
    db.rename_table("testdb", "repo", "target", "renamed")
        .await
        .unwrap();
    store.table_catalogue_read_count()
}

#[tokio::test]
async fn rv_db_72e8717c_rename_reads_table_catalogue_once_for_many_siblings() {
    let many = rename_catalogue_reads(16).await;
    assert_eq!(rename_catalogue_reads(1).await, many);
    assert!(many <= 8, "{many} catalogue reads");
}

#[tokio::test]
async fn rv_db_370d8ac1_table_facades_wait_for_namespace_guard() {
    let db = fixture().await;
    let guard = db.lock_replication_control().await;

    let mut add = Box::pin(db.add_table("missing-db", "repo", "table", false));
    assert!(futures::poll!(&mut add).is_pending());
    drop(guard);
    assert!(matches!(add.await, Err(crate::DbError::NotFound(_))));

    let guard = db.lock_replication_control().await;
    let mut drop_table = Box::pin(db.drop_table("missing-db", "repo", "table"));
    assert!(futures::poll!(&mut drop_table).is_pending());
    drop(guard);
    assert!(matches!(drop_table.await, Err(crate::DbError::NotFound(_))));

    let guard = db.lock_replication_control().await;
    let mut rename = Box::pin(db.rename_table("missing-db", "repo", "old", "new"));
    assert!(futures::poll!(&mut rename).is_pending());
    drop(guard);
    assert!(matches!(rename.await, Err(crate::DbError::NotFound(_))));
}

#[tokio::test]
async fn rv_db_c57ea68c_repo_creation_waits_for_namespace_guard() {
    let db = fixture().await;
    let config = RepoConfig::new("repo", BoxRepoFactory::in_memory());
    let guard = db.lock_replication_control().await;
    let mut create = Box::pin(db.add_repo_as_with_durability(
        "missing-db",
        config,
        crate::access::Actor::System,
        None,
    ));
    assert!(futures::poll!(&mut create).is_pending());
    drop(guard);
    assert!(matches!(create.await, Err(crate::DbError::NotFound(_))));
}

/// The reply of an index that is already there may not read as a creation: a
/// new sorted index answers `[name, table, false, true]`.
#[tokio::test]
async fn existing_sorted_index_reply_differs_from_a_creation() {
    let db = schema_db().await;
    let scope = field_scope(&db, "testdb", "main", &["email"]).await;
    let mut batch = Batch::new();
    batch.id(1);
    batch.scopes([scope.scope.clone()]);
    batch.create_index(
        "index",
        ddl::create_index("by_email", "users")
            .field("email")
            .sorted()
            .if_not_exists()
            .try_build(scope.resolver.as_ref())
            .unwrap(),
    );
    let request = batch.try_build().expect("build request");
    let text = |value: &str| DVal::String(value.to_string());
    let expected = [
        vec![
            text("by_email"),
            text("users"),
            DVal::Bool(false),
            DVal::Bool(true),
        ],
        vec![
            text("by_email"),
            text("users"),
            text("main"),
            DVal::Bool(false),
            DVal::Bool(true),
        ],
    ];
    for values in expected {
        let response = db.execute("testdb", &request).await.unwrap();
        let QueryRecord::Result(DVal::Array(actual), None) =
            &response.results[&OpSlot(0)].records[0]
        else {
            panic!("expected admin result array");
        };
        assert_eq!(actual, &values);
    }
}

#[tokio::test]
async fn a_busy_repository_does_not_hold_the_namespace_lock() {
    let db = schema_db().await;
    let repository = db.get_db("testdb").unwrap().get_repo("main").unwrap();
    // What an index build holds for its whole run.
    let building = repository.write_domain().admit().await.unwrap();
    let mut waiting = Box::pin(db.add_table("testdb", "main", "later", false));
    assert!(futures::poll!(&mut waiting).is_pending());

    let other = db.create_db("other");
    tokio::time::timeout(std::time::Duration::from_secs(30), other)
        .await
        .expect("a change in another database waited for the busy repository")
        .unwrap();

    drop(building);
    waiting.await.unwrap();
}
