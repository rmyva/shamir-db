//! Drop-function acknowledgements over catalogue-only rows (rv_db_55b0a5d9):
//! admin-route IF EXISTS drops report a `[dropped_function, existed]`
//! positional array.

use crate::access::{Actor, ResourceMeta};
use crate::shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_types::read::OpSlot;
use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;

#[tokio::test]
async fn rv_db_55b0a5d9_catalogue_only_function_counts_as_existing() {
    let db = ShamirDb::init_memory().await.unwrap();
    let mut orphan = new_map();
    orphan.insert("name".to_string(), QueryValue::Str("orphan".to_string()));
    orphan.insert("wasm_b64".to_string(), QueryValue::Str("bad".to_string()));
    db.system_store()
        .save_function("orphan", &QueryValue::Map(orphan), &ResourceMeta::open())
        .await
        .unwrap();
    assert!(db.drop_function_as("orphan", Actor::System).await.unwrap());
    assert!(db
        .system_store()
        .load_function("orphan")
        .await
        .unwrap()
        .is_none());
}

/// Admin-route IF EXISTS over a durable catalogue-only function: the first
/// drop reports `existed: true` and removes the row; a second IF EXISTS drop
/// is a silent `existed: false` no-op (it must NOT skip catalogue-only rows).
#[tokio::test]
async fn rv_db_55b0a5d9_admin_if_exists_second_drop_reports_false() {
    let db = ShamirDb::init_memory().await.unwrap();
    db.create_db("testdb").await.unwrap();
    let mut orphan = new_map();
    orphan.insert("name".to_string(), QueryValue::Str("orphan".to_string()));
    orphan.insert("wasm_b64".to_string(), QueryValue::Str("bad".to_string()));
    db.system_store()
        .save_function("orphan", &QueryValue::Map(orphan), &ResourceMeta::open())
        .await
        .unwrap();
    let mut first = Batch::new();
    first.id(1);
    first.op(
        "drop",
        ddl::drop_function("orphan")
            .hmac("test-hmac")
            .if_exists()
            .build()
            .expect("build DropFunction"),
    );
    let resp = db
        .execute(
            "testdb",
            &first.try_build().expect("batch request encoding"),
        )
        .await
        .unwrap();
    let shamir_query_types::read::QueryRecord::Result(value, None) =
        &resp.results[&OpSlot(0)].records[0]
    else {
        panic!(
            "drop ack should be a result record, got {:?}",
            resp.results[&OpSlot(0)].records
        );
    };
    let shamir_query_types::write::DVal::Array(values) = value else {
        panic!("drop ack payload should be a positional array, got {value:?}");
    };
    let [shamir_query_types::write::DVal::String(name), shamir_query_types::write::DVal::Bool(existed)] =
        values.as_slice()
    else {
        panic!("drop ack payload should be [dropped_function, existed], got {values:?}");
    };
    assert_eq!(name, "orphan", "the ack must name the dropped function");
    assert!(
        *existed,
        "the orphan function existed before the first drop"
    );

    let mut second = Batch::new();
    second.id(2);
    second.op(
        "drop",
        ddl::drop_function("orphan")
            .hmac("test-hmac")
            .if_exists()
            .build()
            .expect("build DropFunction"),
    );
    let resp = db
        .execute(
            "testdb",
            &second.try_build().expect("batch request encoding"),
        )
        .await
        .unwrap();
    let shamir_query_types::read::QueryRecord::Result(value, None) =
        &resp.results[&OpSlot(0)].records[0]
    else {
        panic!(
            "drop ack should be a result record, got {:?}",
            resp.results[&OpSlot(0)].records
        );
    };
    let shamir_query_types::write::DVal::Array(values) = value else {
        panic!("drop ack payload should be a positional array, got {value:?}");
    };
    let [shamir_query_types::write::DVal::String(name), shamir_query_types::write::DVal::Bool(existed)] =
        values.as_slice()
    else {
        panic!("drop ack payload should be [dropped_function, existed], got {values:?}");
    };
    assert_eq!(name, "orphan", "the ack must name the dropped function");
    assert!(
        !*existed,
        "the orphan function no longer existed at the second drop"
    );
}
