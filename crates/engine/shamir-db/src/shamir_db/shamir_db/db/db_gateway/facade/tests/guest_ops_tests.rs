use super::super::{classify_batch_error, FacadeDbGateway};
use crate::access::{Actor, ResourceMeta, ResourcePath};
use crate::engine::function::{DbGateway, DbGatewayError};
use crate::engine::query::batch::{BatchError, BatchLimits, BatchOp, BatchRequest, QueryEntry};
use crate::engine::repo::repo_types::BoxRepoFactory;
use crate::engine::repo::RepoConfig;
use crate::engine::table::TableConfig;
use crate::types::common::new_map;
use crate::ShamirDb;
use shamir_query_types::admin::{CreateTableOp, StartBackupOp};
use shamir_query_types::batch::{ForEachOp, SubBatchOp};
use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::{BindingSlot, OpSlot};
use shamir_query_types::wire::codec::wire_encode;

async fn seeded_shamir() -> ShamirDb {
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.create_db("testdb").await.expect("create_db");
    let config =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items"));
    shamir.add_repo("testdb", config).await.unwrap();
    let open = ResourceMeta::open();
    shamir
        .set_resource_meta(&ResourcePath::database("testdb"), &open)
        .await
        .unwrap();
    shamir
        .set_resource_meta(&ResourcePath::store("testdb", "main"), &open)
        .await
        .unwrap();
    shamir
        .set_resource_meta(&ResourcePath::table("testdb", "main", "items"), &open)
        .await
        .unwrap();
    shamir
}

async fn open_facade() -> (ShamirDb, FacadeDbGateway) {
    let shamir = seeded_shamir().await;
    let gateway = FacadeDbGateway {
        shamir: shamir.clone(),
        db_name: "testdb".to_string(),
        actor: Actor::User(1),
    };
    (shamir, gateway)
}

fn disallowed_message(kind: &str) -> String {
    format!("execute: operation kind is not allowed through a function database gateway: {kind}")
}

fn one_op_request(op: BatchOp) -> BatchRequest {
    let mut queries = new_map();
    queries.insert(
        OpSlot(0),
        QueryEntry {
            op,
            return_result: true,
            abort_on_skip: false,
            after: Vec::new(),
            when: None,
        },
    );
    BatchRequest {
        id: 0,
        name: None,
        transactional: false,
        isolation: None,
        visibility_wait: None,
        durability: None,
        index_visibility: None,
        queries,
        return_all: false,
        return_only: Some(vec![OpSlot(0)]),
        limits: BatchLimits::default(),
        interner_epochs: Default::default(),
        scopes: Vec::new(),
    }
}

async fn assert_disallowed(gateway: &FacadeDbGateway, op: BatchOp, kind: &str) -> DbGatewayError {
    let bytes = wire_encode(&one_op_request(op)).expect("numeric request encodes");
    let err = gateway
        .execute(&bytes)
        .await
        .expect_err("disallowed op must be refused");
    match &err {
        DbGatewayError::ExecutionSource { message, code, .. } => {
            assert_eq!(code.as_deref(), Some("gateway_op_disallowed"), "{kind}");
            assert_eq!(
                message.as_str(),
                disallowed_message(kind).as_str(),
                "{kind}"
            );
        }
        other => panic!("{kind}: expected coded ExecutionSource, got {other:?}"),
    }
    err
}

#[tokio::test]
async fn guest_gateway_refuses_mixed_request_before_any_side_effect() {
    let (_shamir, gateway) = open_facade().await;
    let dict = gateway
        .field_resolver("main", &["id".to_owned()])
        .await
        .expect("field resolver");
    let insert = shamir_query_builder::write::insert("items")
        .row(
            shamir_query_builder::write::doc()
                .set("id", "mixed-row")
                .expect("literal doc field interns"),
        )
        .build(&dict)
        .expect("insert builds");
    let mut queries = new_map();
    queries.insert(
        OpSlot(0),
        QueryEntry {
            op: BatchOp::Insert(insert),
            return_result: true,
            abort_on_skip: false,
            after: Vec::new(),
            when: None,
        },
    );
    queries.insert(
        OpSlot(1),
        QueryEntry {
            op: BatchOp::CreateTable(CreateTableOp {
                create_table: "mixed_denied".into(),
                repo: "main".into(),
                if_not_exists: false,
                retention: None,
                schema: None,
            }),
            return_result: true,
            abort_on_skip: false,
            after: Vec::new(),
            when: None,
        },
    );
    let request = BatchRequest {
        id: 0,
        name: None,
        transactional: false,
        isolation: None,
        visibility_wait: None,
        durability: None,
        index_visibility: None,
        queries,
        return_all: false,
        return_only: None,
        limits: BatchLimits::default(),
        interner_epochs: Default::default(),
        scopes: Vec::new(),
    };
    let bytes = wire_encode(&request).expect("numeric request encodes");
    let err = gateway
        .execute(&bytes)
        .await
        .expect_err("mixed request with a disallowed op is refused");
    match err {
        DbGatewayError::ExecutionSource { message, code, .. } => {
            assert_eq!(code.as_deref(), Some("gateway_op_disallowed"));
            assert_eq!(message, disallowed_message("CreateTable"));
        }
        other => panic!("expected coded ExecutionSource, got {other:?}"),
    }
    let rows = gateway
        .query("main", "items", None)
        .await
        .expect("query on items succeeds");
    assert!(rows.is_empty(), "the allowed Insert half must not run");
}

#[tokio::test]
async fn guest_gateway_refuses_containers_even_with_only_allowed_children() {
    let (_shamir, gateway) = open_facade().await;
    let read = shamir_query_builder::Query::from("items")
        .build()
        .expect("read builds");
    let inner = one_op_request(BatchOp::Read(read));
    let containers = [
        (
            BatchOp::Batch(SubBatchOp {
                batch: inner.clone(),
                bind: Default::default(),
            }),
            "Batch",
        ),
        (
            BatchOp::ForEach(ForEachOp {
                over: FilterValue::Int(1),
                bind_row: BindingSlot(0),
                batch: inner,
            }),
            "ForEach",
        ),
    ];
    for (op, kind) in containers {
        assert_disallowed(&gateway, op, kind).await;
    }
}

#[tokio::test]
async fn guest_gateway_refusal_contains_no_operation_payload() {
    let (_shamir, gateway) = open_facade().await;
    let marker = "guest-op-payload-marker-5f0c9a";
    let op = BatchOp::CreateTable(CreateTableOp {
        create_table: marker.to_string(),
        repo: format!("{marker}-repo"),
        if_not_exists: false,
        retention: None,
        schema: None,
    });
    let err = assert_disallowed(&gateway, op, "CreateTable").await;
    let rendered = format!("{err:?} {err}");
    assert!(
        !rendered.contains(marker),
        "refusal must not leak operation payload: {rendered}"
    );
}

#[tokio::test]
async fn guest_gateway_refuses_admin_for_privileged_actor() {
    let shamir = seeded_shamir().await;
    let gateway = FacadeDbGateway {
        shamir,
        db_name: "testdb".to_string(),
        actor: Actor::Admin(1),
    };
    let op = BatchOp::StartBackup(StartBackupOp {
        start_backup: true,
        to: "dst".into(),
    });
    assert_disallowed(&gateway, op, "StartBackup").await;
}

#[test]
fn rv_b5_preserves_generic_server_batch_codes() {
    for code in ["unknown_table", "server_busy"] {
        let error = classify_batch_error(BatchError::query_coded("r", code, "server message"));
        assert!(matches!(
            error,
            DbGatewayError::ExecutionSource {
                code: Some(actual),
                ..
            } if actual == code
        ));
    }
}
