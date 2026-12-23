//! Raw-wire duplicate nested aliases must be capped before BatchOp buffers
//! their op into QueryValue and typed decoding collapses duplicate keys.

use std::sync::Arc;

use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::dispatch::RequestHandler;
use shamir_connect::server::session::{Session, SessionPermissions};
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::LocalFieldDictionary;
use shamir_query_builder::write;
use shamir_query_types::read::FieldId;
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::wire::{DbRequest, DbResponse, CURRENT_QUERY_LANG_VERSION};

use crate::db_handler::handler::ShamirDbHandler;

fn session() -> Session {
    Session::new(
        [0xAB; 16],
        "alice".into(),
        SessionPermissions::new(false, false, vec!["read_write".into()]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0; 32],
        0,
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rv_collections_da7d2cd3_builder_insert_cap_is_validated_before_decode() {
    let mut batch = Batch::new();
    batch.id(1);
    let mut b = write::doc();
    for index in 0..1001 {
        b = b
            .set(format!("field_{index}"), index as i64)
            .expect("add document field");
    }
    let insert = write::insert("t")
        .row(b)
        .build(&field_dict())
        .expect("insert builds");
    batch.op("insert", insert);
    let batch_request = batch.try_build().expect("batch request encoding");
    let bytes = wire_encode(&DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "prod".into(),
        batch: batch_request,
    })
    .expect("serialize numeric execute request");

    assert!(
        shamir_query_types::wire::preflight::numeric_caps::validate_numeric_request_caps(&bytes)
            .is_ok()
    );
    let decoded = shamir_query_types::wire::codec::wire_decode::<DbRequest>(&bytes)
        .expect("strict typed decode");
    assert!(matches!(decoded, DbRequest::Execute { .. }));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rv_collections_da7d2cd3_handler_preflights_nested_alias_cap_before_decode() {
    let db = ShamirDb::init_memory().await.expect("init shamir");
    let handler = ShamirDbHandler::new(Arc::new(db));
    let mut inner = Batch::new();
    inner.id(2);
    for index in 0..1001 {
        inner
            .try_query(format!("q{index}"), shamir_query_builder::Query::from("t"))
            .expect("query registers");
    }
    let mut outer = Batch::new();
    outer.id(3);
    outer.sub_batch_no_bind("sub", inner.build());
    let bytes = wire_encode(&DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "prod".into(),
        batch: outer.build(),
    })
    .expect("encode numeric nested alias-cap request");

    let response = handler
        .handle(&session(), &bytes, &ConnectionServices::without_push(0))
        .await
        .expect("invalid request returns encoded error");
    let response: DbResponse =
        shamir_query_types::wire::codec::wire_decode(&response).expect("decode response");
    let DbResponse::Error { fault } = response else {
        panic!("expected the preflight refusal, got {response:?}");
    };
    let (code, _) = crate::db_handler::db_fault_parts(&fault);
    assert_eq!(code, "invalid_request");
}

fn dict() -> LocalFieldDictionary {
    let mut dict = LocalFieldDictionary::new();
    for (i, field) in ["id", "pad"].iter().enumerate() {
        dict.touch(field, FieldId::new(i as u64 + 1).expect("nonzero field id"))
            .expect("dictionary touch");
    }
    dict
}

/// Dictionary that also registers every `field_{index}` used by the
/// 1001-field preflight fixture.
fn field_dict() -> LocalFieldDictionary {
    let mut dict = dict();
    for index in 0..1001u64 {
        dict.touch(
            &format!("field_{index}"),
            FieldId::new(index + 10).expect("nonzero field id"),
        )
        .expect("dictionary touch");
    }
    dict
}
