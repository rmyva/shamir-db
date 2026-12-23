//! A WASM validator created over the network refuses a write.

use shamir_client::builder::batch::Batch;
use shamir_client::builder::ddl;
use shamir_client::builder::doc;
use shamir_client::builder::write::insert;
use shamir_client::builder::Query;
use shamir_client::ClientError;
use shamir_query_types::batch::BatchResponse;
use shamir_query_types::read::OpSlot;
use shamir_query_types::WriteOp;

use super::fixture::{module_returning, Fixture, TABLE};

/// msgpack `["refused"]`: one record-level error.
const REFUSE: &[u8] = b"\x91\xa7refused";
/// msgpack `nil`: valid.
const ACCEPT: &[u8] = b"\xc0";

async fn insert_row(fixture: &Fixture) -> Result<BatchResponse, ClientError> {
    let dict = crate::util::field_dict(&fixture.client, &fixture.db, "main", &["name"]).await;
    let mut batch = Batch::new();
    batch.id(2);
    batch
        .try_insert(
            "row",
            insert(TABLE).rows([doc! { "name" => "alice" }]),
            dict.as_ref(),
        )
        .expect("insert builder");
    fixture.client.execute(&fixture.db, batch.build()).await
}

async fn row_count(fixture: &Fixture) -> usize {
    let mut batch = Batch::new();
    batch.id(3);
    batch
        .try_query("rows", Query::from(TABLE))
        .expect("query builder");
    let response = fixture
        .client
        .execute(&fixture.db, batch.build())
        .await
        .expect("read");
    response.results[&OpSlot(0)].records.len()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn validator_refuses_a_write_until_it_is_replaced() {
    let fixture = Fixture::boot("validatordb").await;

    fixture
        .admin(
            ddl::create_validator("guard")
                .wasm(module_returning(REFUSE))
                .build()
                .expect("create builder"),
        )
        .await;
    fixture
        .admin(
            ddl::bind_validator("guard", TABLE)
                .db(fixture.db.as_str())
                .ops([WriteOp::Insert])
                .priority(1000)
                .build(),
        )
        .await;
    let bindings = fixture
        .client
        .list_validators(&fixture.db, "main", TABLE)
        .await
        .expect("list validators");
    assert_eq!(bindings.validators.len(), 1);

    let refused = insert_row(&fixture).await;
    assert!(
        matches!(refused, Err(ClientError::Db { .. })),
        "the validator must refuse the write, got {refused:?}"
    );
    assert_eq!(row_count(&fixture).await, 0);

    let replace = |tag: String| {
        ddl::create_validator("guard")
            .wasm(module_returning(ACCEPT))
            .replace()
            .hmac(tag)
            .build()
            .expect("replace builder")
    };
    let tag = fixture.sign(&replace(String::new()));
    fixture.admin(replace(tag)).await;
    insert_row(&fixture).await.expect("accepted write");
    assert_eq!(row_count(&fixture).await, 1);

    fixture
        .admin(
            ddl::unbind_validator("guard", TABLE)
                .db(fixture.db.as_str())
                .build(),
        )
        .await;
    let drop_op = |tag: String| {
        ddl::drop_validator("guard")
            .hmac(tag)
            .build()
            .expect("drop builder")
    };
    let tag = fixture.sign(&drop_op(String::new()));
    fixture.admin(drop_op(tag)).await;

    fixture.shutdown().await;
}
