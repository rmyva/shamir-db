//! `create_table` with a schema writes one catalogue row: when that write
//! fails there is no table, no row and no validator, and the name stays free.

use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::write::{doc, insert};

use crate::query::batch::BatchError;
use crate::shamir_db::dict_scope::field_scope;
use crate::shamir_db::shamir_db::schema_management::schema_validator_name;
use crate::ShamirDb;

async fn create_items(db: &ShamirDb) -> Result<(), BatchError> {
    let scope = field_scope(db, "testdb", "main", &["name"]).await;
    let rule = ddl::field(["name"])
        .string()
        .build(scope.resolver.as_ref())
        .expect("build rule");
    let mut batch = Batch::new();
    batch.id(1);
    batch.scopes([scope.scope.clone()]);
    batch.create_table("ct", ddl::create_table("items").schema([rule]));
    db.execute(
        "testdb",
        &batch.try_build().expect("batch request encoding"),
    )
    .await
    .map(drop)
}

#[tokio::test]
async fn a_failed_catalogue_write_leaves_no_table_and_no_rules() {
    let db = ShamirDb::init_memory().await.unwrap();
    db.create_db("testdb").await.expect("create_db");
    let mut batch = Batch::new();
    batch.id(1);
    batch.create_repo("cr", ddl::create_repo("main"));
    db.execute(
        "testdb",
        &batch.try_build().expect("batch request encoding"),
    )
    .await
    .expect("create_repo");

    db.system_store().arm_catalogue_write_fault(1);
    create_items(&db)
        .await
        .expect_err("the catalogue write fails");
    let instance = db.get_db("testdb").unwrap();
    assert!(!instance.has_table("main", "items"));
    assert!(db
        .system_store()
        .load_table_record("testdb", "main", "items")
        .await
        .expect("catalogue read")
        .is_none());
    let name = schema_validator_name("testdb", "main", "items");
    assert!(db.validators.id_for_name(&name).is_none());

    create_items(&db).await.expect("the name stays free");
    let scope = field_scope(&db, "testdb", "main", &["name"]).await;
    let mut batch = Batch::new();
    batch.id(2);
    batch.scopes([scope.scope.clone()]);
    batch
        .try_insert(
            "ins",
            insert("items").row(doc().set("name", 1_i64).expect("row field")),
            scope.resolver.as_ref(),
        )
        .expect("insert builds");
    db.execute(
        "testdb",
        &batch.try_build().expect("batch request encoding"),
    )
    .await
    .expect_err("the rules of the new table are in force");
}
