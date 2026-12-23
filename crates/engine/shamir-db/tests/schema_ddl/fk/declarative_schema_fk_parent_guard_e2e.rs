//! A foreign key names its parent by name, so a referenced table can be
//! neither renamed nor dropped. The parent sits in a repository other than
//! `main`, with its own dictionary.

use shamir_db::engine::repo::repo_types::BoxRepoFactory;
use shamir_db::engine::repo::RepoConfig;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::write::Insert;
use shamir_types::mpack;
use shamir_types::types::value::QueryValue;

use crate::record_names::record_field_names;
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
    let scope = field_scope(&db, DB, REPO, &["dept_id"]).await;
    let resolver = scope.resolver.as_ref();
    let rule = ddl::field(["dept_id"])
        .int()
        .foreign_key("departments", "dept_id")
        .build(resolver)
        .expect("build rule");
    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope.scope.clone()]);
    b.create_table("parent", ddl::create_table("departments").repo(REPO));
    b.create_index(
        "ix",
        ddl::create_index("dept_id_idx", "departments")
            .repo(REPO)
            .field("dept_id")
            .build(resolver)
            .expect("build index"),
    );
    db.execute(DB, &b.try_build().expect("batch request encoding"))
        .await
        .expect("indexed parent");
    let mut b = Batch::new();
    b.id(2);
    b.scopes([scope.scope.clone()]);
    b.create_table(
        "child",
        ddl::create_table("employees").repo(REPO).schema([rule]),
    );
    db.execute(DB, &b.try_build().expect("batch request encoding"))
        .await
        .expect("referencing child");
    db
}

async fn insert(db: &ShamirDb, table: &str, record: QueryValue) -> Result<(), String> {
    insert_in(db, REPO, table, record).await
}

async fn insert_in(
    db: &ShamirDb,
    repo: &str,
    table: &str,
    record: QueryValue,
) -> Result<(), String> {
    let scope = field_scope(db, DB, repo, &record_field_names(&record)).await;
    let mut b = Batch::new();
    b.id(3);
    b.transactional();
    b.scopes([scope.scope.clone()]);
    b.try_insert(
        "ins",
        Insert::with_repo(repo, table).row(record_doc(&record, scope.resolver.as_ref())),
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

async fn refusal(db: &ShamirDb, b: Batch) -> String {
    let error = db
        .execute(DB, &b.try_build().expect("batch request encoding"))
        .await
        .expect_err("a referenced table is kept");
    format!("{}: {error}", error.code().unwrap_or("uncoded"))
}

#[tokio::test]
async fn a_referenced_table_is_neither_renamed_nor_dropped() {
    let db = setup().await;

    let mut b = Batch::new();
    b.id(4);
    b.rename_table("rt", ddl::rename_table("departments", "units").repo(REPO));
    let error = refusal(&db, b).await;
    assert!(
        error.contains("referenced by a foreign key"),
        "got: {error}"
    );

    for cascade in [false, true] {
        let mut drop_parent = ddl::drop_table("departments")
            .repo(REPO)
            .hmac("direct-db-test");
        if cascade {
            drop_parent = drop_parent.cascade();
        }
        let mut b = Batch::new();
        b.id(5);
        b.drop_table("dt", drop_parent.build().expect("build drop"));
        let error = refusal(&db, b).await;
        assert!(error.starts_with("still_referenced"), "got: {error}");
    }

    let instance = db.get_db(DB).unwrap();
    assert!(instance.has_table(REPO, "departments"));
    assert!(!instance.has_table(REPO, "units"));
    insert(&db, "departments", mpack!({ "dept_id": 1 }))
        .await
        .expect("parent row");
    insert(&db, "employees", mpack!({ "dept_id": 2 }))
        .await
        .expect_err("the key still points at the parent");
    insert(&db, "employees", mpack!({ "dept_id": 1 }))
        .await
        .expect("the parent row is found through its own dictionary");
}

/// The parent is the table of that name in the child's repository, also when
/// `main` has a table of the same name.
#[tokio::test]
async fn a_table_of_the_same_name_in_main_is_not_the_parent() {
    let db = setup().await;
    db.add_repo(DB, RepoConfig::new("main", BoxRepoFactory::in_memory()))
        .await
        .expect("add_repo");
    let mut b = Batch::new();
    b.id(6);
    b.create_table("other", ddl::create_table("departments").repo("main"));
    db.execute(DB, &b.try_build().expect("batch request encoding"))
        .await
        .expect("a namesake");
    insert_in(&db, "main", "departments", mpack!({ "dept_id": 2 }))
        .await
        .expect("namesake row");

    insert(&db, "employees", mpack!({ "dept_id": 2 }))
        .await
        .expect_err("the namesake row is not a parent");
}
