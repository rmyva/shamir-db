//! A schema given to `create_table`: the table and its rules appear together
//! or not at all. The repository is not `main`, so it has its own dictionary.

use shamir_db::engine::repo::repo_types::BoxRepoFactory;
use shamir_db::engine::repo::RepoConfig;
use shamir_db::shamir_db::SystemStoreConfig;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::write::Insert;
use shamir_query_types::read::OpSlot;
use shamir_types::access::{Actor, ResourceMeta, ResourcePath};
use shamir_types::mpack;
use shamir_types::types::value::QueryValue;

use crate::record_names::{record_field_names, schema_get_receipt, SchemaGetReceipt};
use crate::record_util::record_doc;
use crate::scope_util::field_scope;

const DB: &str = "testdb";
const REPO: &str = "app";

async fn setup() -> ShamirDb {
    let db = ShamirDb::init_memory().await.unwrap();
    db.create_db(DB).await.expect("create_db");
    db.add_repo(DB, RepoConfig::new(REPO, BoxRepoFactory::in_memory()))
        .await
        .expect("add_repo");
    db
}

async fn create_with_rules(
    db: &ShamirDb,
    actor: Actor,
    table: &str,
    rules: Vec<ddl::FieldBuilder>,
    fields: &[&str],
    if_not_exists: bool,
) -> Result<(), String> {
    let scope = field_scope(db, DB, REPO, fields).await;
    let rules: Vec<_> = rules
        .into_iter()
        .map(|rule| rule.build(scope.resolver.as_ref()).expect("build rule"))
        .collect();
    let mut create = ddl::create_table(table).repo(REPO).schema(rules);
    if if_not_exists {
        create = create.if_not_exists();
    }
    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope.scope.clone()]);
    b.create_table("ct", create);
    db.execute_as(actor, DB, &b.try_build().expect("batch request encoding"))
        .await
        .map(drop)
        .map_err(|e| format!("{}: {e}", e.code().unwrap_or("uncoded")))
}

fn people_rules() -> Vec<ddl::FieldBuilder> {
    vec![
        ddl::field(["name"]).string().required(),
        ddl::field(["age"]).int(),
    ]
}

async fn create_people(db: &ShamirDb) {
    create_with_rules(
        db,
        Actor::System,
        "people",
        people_rules(),
        &["name", "age"],
        false,
    )
    .await
    .expect("create people with rules");
}

/// A transactional insert, so rules that look up other rows run too.
async fn insert(db: &ShamirDb, table: &str, record: QueryValue) -> Result<(), String> {
    let scope = field_scope(db, DB, REPO, &record_field_names(&record)).await;
    let mut b = Batch::new();
    b.id(2);
    b.transactional();
    b.scopes([scope.scope.clone()]);
    b.try_insert(
        "ins",
        Insert::with_repo(REPO, table).row(record_doc(&record, scope.resolver.as_ref())),
        scope.resolver.as_ref(),
    )
    .expect("insert builds");
    let response = db
        .execute(DB, &b.try_build().expect("batch request encoding"))
        .await
        .map_err(|e| e.to_string())?;
    match response.transaction {
        Some(tx) if !tx.is_committed() => Err(format!("{:?}", tx.reason)),
        _ => Ok(()),
    }
}

async fn schema_of(db: &ShamirDb, table: &str) -> SchemaGetReceipt {
    let mut b = Batch::new();
    b.id(3);
    b.get_table_schema("gs", ddl::get_table_schema(table).repo(REPO));
    let response = db
        .execute(DB, &b.try_build().expect("batch request encoding"))
        .await
        .expect("get_table_schema");
    schema_get_receipt(&response.results[&OpSlot(0)].records[0])
}

async fn assert_absent(db: &ShamirDb, table: &str) {
    assert!(
        !db.get_db(DB).unwrap().has_table(REPO, table),
        "'{table}' must not be registered"
    );
    let row = db
        .system_store()
        .load_table_record(DB, REPO, table)
        .await
        .expect("catalogue read");
    assert!(
        row.is_none(),
        "'{table}' must have no catalogue row: {row:?}"
    );
}

#[tokio::test]
async fn rules_given_to_create_table_are_enforced_from_creation() {
    let db = setup().await;
    create_people(&db).await;

    let schema = schema_of(&db, "people").await;
    assert_eq!(schema.schema_version, 1);
    assert_eq!(schema.schema.len(), 2);
    assert!(
        schema.schema.iter().all(|rule| rule.keyset_safe),
        "rules of a new table hold for every row it will ever have"
    );

    insert(&db, "people", mpack!({ "age": 1 }))
        .await
        .expect_err("a required field is missing");
    insert(&db, "people", mpack!({ "name": "a", "age": "old" }))
        .await
        .expect_err("a field has the wrong type");
    insert(&db, "people", mpack!({ "name": "a", "age": 1 }))
        .await
        .expect("a conforming row");
}

#[tokio::test]
async fn rules_of_a_created_table_survive_a_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let system = dir.path().join("system");
    let db = ShamirDb::init(SystemStoreConfig::Fjall(system.clone()))
        .await
        .unwrap();
    db.create_db(DB).await.expect("create_db");
    db.add_repo(
        DB,
        RepoConfig::new(REPO, BoxRepoFactory::fjall(dir.path().join("repo"))),
    )
    .await
    .expect("add_repo");
    create_people(&db).await;
    drop(db);

    let mut attempts = 0;
    let db = loop {
        match ShamirDb::init(SystemStoreConfig::Fjall(system.clone())).await {
            Ok(db) => break db,
            // The dropped engine releases its lock when its tasks finish.
            Err(e) if attempts < 100 && e.to_string().contains("Locked") => {
                attempts += 1;
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            Err(e) => panic!("reopen: {e}"),
        }
    };
    insert(&db, "people", mpack!({ "age": 1 }))
        .await
        .expect_err("the rules are in force after a reopen");
    insert(&db, "people", mpack!({ "name": "a" }))
        .await
        .expect("a conforming row");
}

#[tokio::test]
async fn refused_rules_leave_no_table() {
    let db = setup().await;
    let cases: [(ddl::FieldBuilder, &str); 6] = [
        (
            ddl::field(["name"]).string().unique(),
            "unique_requires_index",
        ),
        (
            ddl::field(["name"]).int().foreign_key("nowhere", "id"),
            "fk_requires_index",
        ),
        (
            ddl::field(["name"]).int().foreign_key("refused", "id"),
            "fk_requires_index",
        ),
        (
            ddl::field(["name", "id"]).int().default(1_i64),
            "nested_path_transform_not_supported",
        ),
        (ddl::field(["name"]).type_tag("bogus_type"), "bad_schema"),
        (
            ddl::field(["name"]).int().foreign_key_on_delete(
                "refused",
                "id",
                shamir_query_types::admin::FkAction::Cascade,
            ),
            "self_referential_cascade_not_supported",
        ),
    ];
    for (rule, code) in cases {
        let error = create_with_rules(
            &db,
            Actor::System,
            "refused",
            vec![rule],
            &["name", "id"],
            false,
        )
        .await
        .expect_err("the rules must be refused");
        assert!(error.starts_with(code), "expected {code}, got: {error}");
        assert_absent(&db, "refused").await;
    }

    // The name stays free.
    create_with_rules(
        &db,
        Actor::System,
        "refused",
        people_rules(),
        &["name", "age"],
        false,
    )
    .await
    .expect("a valid schema under the same name");
    insert(&db, "refused", mpack!({ "age": 1 }))
        .await
        .expect_err("its rules are in force");
}

#[tokio::test]
async fn if_not_exists_on_a_present_table_changes_nothing() {
    let db = setup().await;
    let mut b = Batch::new();
    b.id(1);
    b.create_table("ct", ddl::create_table("people").repo(REPO));
    db.execute(DB, &b.try_build().expect("batch request encoding"))
        .await
        .expect("plain table");

    create_with_rules(
        &db,
        Actor::System,
        "people",
        people_rules(),
        &["name", "age"],
        true,
    )
    .await
    .expect("a no-op");

    let schema = schema_of(&db, "people").await;
    assert_eq!(schema.schema_version, 0);
    assert!(schema.schema.is_empty());
    insert(&db, "people", mpack!({ "age": "old" }))
        .await
        .expect("no rules were added");
}

#[tokio::test]
async fn foreign_key_of_a_new_table_needs_manage_and_an_index_on_the_parent() {
    let db = setup().await;
    let owner = Actor::User(7);
    for path in [ResourcePath::database(DB), ResourcePath::store(DB, REPO)] {
        db.set_resource_meta(
            &path,
            &ResourceMeta {
                owner: owner.clone(),
                group: None,
                mode: 0o700,
            },
        )
        .await
        .unwrap();
    }
    let mut b = Batch::new();
    b.id(1);
    b.create_table("ct", ddl::create_table("departments").repo(REPO));
    db.execute(DB, &b.try_build().expect("batch request encoding"))
        .await
        .expect("parent table of the system");
    let scope = field_scope(&db, DB, REPO, &["dept_id"]).await;
    let mut b = Batch::new();
    b.id(2);
    b.scopes([scope.scope.clone()]);
    b.create_index(
        "ix",
        ddl::create_index("dept_id_idx", "departments")
            .repo(REPO)
            .field("dept_id")
            .build(scope.resolver.as_ref())
            .expect("build index"),
    );
    db.execute(DB, &b.try_build().expect("batch request encoding"))
        .await
        .expect("parent index");

    let rules = || {
        vec![ddl::field(["dept_id"])
            .int()
            .foreign_key("departments", "dept_id")]
    };
    let error = create_with_rules(&db, owner, "employees", rules(), &["dept_id"], false)
        .await
        .expect_err("the author may not manage the parent");
    assert!(error.starts_with("access_denied"), "got: {error}");
    assert_absent(&db, "employees").await;

    create_with_rules(
        &db,
        Actor::System,
        "employees",
        rules(),
        &["dept_id"],
        false,
    )
    .await
    .expect("parent indexed and managed");
    insert(&db, "departments", mpack!({ "dept_id": 1 }))
        .await
        .expect("parent row");
    insert(&db, "employees", mpack!({ "dept_id": 2 }))
        .await
        .expect_err("no such parent row");
    insert(&db, "employees", mpack!({ "dept_id": 1 }))
        .await
        .expect("the parent row exists");
}
