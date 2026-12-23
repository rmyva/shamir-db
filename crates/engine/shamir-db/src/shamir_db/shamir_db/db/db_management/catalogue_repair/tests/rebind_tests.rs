//! Validator bindings and schema validator names follow a renamed table,
//! repository or database, after a crash too.

use shamir_engine::validator::{RecordFields, Validation, ValidatorCtx, WriteOp};
use shamir_types::types::record_id::RecordId;

use crate::access::Actor;
use crate::shamir_db::shamir_db::schema_management::schema_validator_name;
use crate::shamir_db::ShamirDb;
use crate::types::value::QueryValue;

use super::support::{database, open, OUTAGE};

/// A validator `guard` bound to `a/main/t`.
async fn bind_guard(db: &ShamirDb) -> RecordId {
    let id = db
        .register_native_validator(
            "guard",
            false,
            |_new: Option<&dyn RecordFields>,
             _old: Option<&dyn RecordFields>,
             _ctx: &ValidatorCtx<'_>| Validation::accept(),
        )
        .await
        .unwrap();
    db.bind_validator("a", "main", "t", "guard", vec![WriteOp::Insert], 1000)
        .await
        .unwrap();
    id
}

async fn recorded(db: &ShamirDb) -> Vec<String> {
    let row = db.system_store().load_validator("guard").await.unwrap();
    row.expect("validator row")
        .get("bound_in")
        .and_then(QueryValue::as_array)
        .expect("bound_in")
        .iter()
        .filter_map(|table| table.as_str().map(str::to_string))
        .collect()
}

#[tokio::test]
async fn a_repository_rename_moves_the_bindings() {
    let temp = tempfile::tempdir().unwrap();
    let (db, _) = database(temp.path()).await;
    let id = bind_guard(&db).await;

    db.rename_repo_as("a", "main", "moved", Actor::System)
        .await
        .unwrap();

    assert_eq!(db.validators().bound_tables(&id), ["a/moved/t"]);
    assert_eq!(recorded(&db).await, ["a/moved/t"]);
    assert!(db.drop_table("a", "moved", "t").await.unwrap());
    assert!(!db.validators().is_bound(&id));
}

#[tokio::test]
async fn a_table_rename_moves_the_bindings() {
    let temp = tempfile::tempdir().unwrap();
    let (db, _) = database(temp.path()).await;
    let id = bind_guard(&db).await;

    db.rename_table("a", "main", "t", "u").await.unwrap();

    assert_eq!(db.validators().bound_tables(&id), ["a/main/u"]);
    assert_eq!(recorded(&db).await, ["a/main/u"]);
    assert!(db.drop_table("a", "main", "u").await.unwrap());
    assert!(!db.validators().is_bound(&id));
}

#[tokio::test]
async fn a_start_moves_the_bindings_a_repository_rename_left() {
    let temp = tempfile::tempdir().unwrap();
    let (db, _) = database(temp.path()).await;
    bind_guard(&db).await;
    // The repository rows, the table rows, then the validator record.
    db.system_store().arm_catalogue_write_fault(OUTAGE | 5);

    assert!(db
        .rename_repo_as("a", "main", "moved", Actor::System)
        .await
        .is_err());
    assert_eq!(recorded(&db).await, ["a/main/t"]);
    drop(db);
    let db = open(temp.path()).await;

    assert_eq!(recorded(&db).await, ["a/moved/t"]);
}

#[tokio::test]
async fn a_start_moves_the_bindings_a_table_rename_left() {
    let temp = tempfile::tempdir().unwrap();
    let (db, _) = database(temp.path()).await;
    bind_guard(&db).await;
    // The table row, then the validator record.
    db.system_store().arm_catalogue_write_fault(OUTAGE | 2);

    db.rename_table("a", "main", "t", "u").await.unwrap();
    assert_eq!(recorded(&db).await, ["a/main/t"]);
    drop(db);
    let db = open(temp.path()).await;

    assert_eq!(recorded(&db).await, ["a/main/u"]);
}

#[tokio::test]
async fn a_schema_validator_takes_the_new_route() {
    let temp = tempfile::tempdir().unwrap();
    let (db, _) = database(temp.path()).await;
    let id = RecordId::new();
    db.compile_table_schema("a", "main", "t", id, Vec::new())
        .await
        .unwrap();

    db.rename_repo_as("a", "main", "moved", Actor::System)
        .await
        .unwrap();
    db.rename_db("a", "b").await.unwrap();

    let name = schema_validator_name("b", "moved", "t");
    assert_eq!(db.validators().id_for_name(&name), Some(id));
    // A change of the schema finds its validator, and the old route is free.
    db.compile_table_schema("b", "moved", "t", id, Vec::new())
        .await
        .unwrap();
    let old = schema_validator_name("a", "main", "t");
    assert_eq!(db.validators().id_for_name(&old), None);
}
