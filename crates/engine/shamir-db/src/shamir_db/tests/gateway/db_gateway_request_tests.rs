//! RV-DB-C2DCAC96, numeric-wire revision (FK1): the builder-built gateway
//! request must equal the hand-assembled numeric request, field for field,
//! for every key shape. The ORACLE is `numeric_request` below; the ACTOR is
//! the production builder path in `db_gateway.rs`
//! (`request`/`read_query`/`table_ref`/`key_to_filter`).

use super::{classify_batch_error, FacadeDbGateway};
use crate::access::{Actor, ResourceMeta, ResourcePath};
use crate::engine::function::{DbGateway, DbGatewayError};
use crate::engine::query::batch::{
    BatchError, BatchLimits, BatchOp, BatchRequest, BatchResponse, QueryEntry,
};
use crate::engine::query::read::{Pagination, ReadQuery, Select, Temporal};
use crate::engine::query::write::InsertOp;
use crate::engine::query::{Filter, FilterValue};
use crate::engine::repo::repo_types::BoxRepoFactory;
use crate::engine::repo::RepoConfig;
use crate::engine::table::TableConfig;
use crate::types::common::new_map;
use crate::types::value::QueryValue;
use crate::ShamirDb;
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_types::read::{FieldId, FieldTarget, IdPath, OpSlot};
use std::rc::Rc;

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

/// Local dictionary mirroring the fixture repo interner: the spellings the
/// gateway keys lower through must resolve to these ids.
fn fixture_dict() -> Rc<dyn FieldResolver> {
    let mut dict = LocalFieldDictionary::new();
    dict.touch("id", FieldId::new(1).unwrap()).unwrap();
    dict.touch("tenant", FieldId::new(2).unwrap()).unwrap();
    dict.touch("seq", FieldId::new(3).unwrap()).unwrap();
    dict.touch("a", FieldId::new(4).unwrap()).unwrap();
    dict.touch("b", FieldId::new(5).unwrap()).unwrap();
    Rc::new(dict)
}

fn numeric_request(
    _alias: &str,
    scopes: Vec<shamir_query_types::read::ScopeTable>,
    op: BatchOp,
) -> BatchRequest {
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
        scopes,
    }
}

fn legacy_read(repo: &str, name: &str, filter: Option<Filter>) -> ReadQuery {
    ReadQuery {
        from: FacadeDbGateway::table_ref(repo, name),
        select: Select::all(),
        r#where: filter,
        group_by: None,
        order_by: None,
        pagination: Pagination::None,
        count_total: false,
        temporal: Temporal::Latest,
        with_version: false,
        explain: false,
    }
}

fn built_read(repo: &str, name: &str, key: &QueryValue) -> ReadQuery {
    let scope = fixture_dict();
    let filter = FacadeDbGateway::key_to_filter(&scope, key).expect("key converts");
    FacadeDbGateway::read_query(repo, name, filter).expect("read builds")
}

async fn assert_requests_equal(
    gateway: &FacadeDbGateway,
    alias: &str,
    repo: &str,
    table: &str,
    key: &QueryValue,
    expected_filter: Option<Filter>,
) {
    // Production path: key_to_filter + read_query + request.
    let built = gateway
        .request(repo, alias, BatchOp::Read(built_read(repo, table, key)))
        .await
        .expect("gateway request builds");
    // Oracle: the hand-written numeric literal, including a hand-written
    // expected filter and the same dictionary-incarnation scope the gateway
    // stamps after build (FK1 §B.6).
    let scope = gateway.scope_for(repo).await.expect("scope resolves");
    let old = numeric_request(
        alias,
        vec![scope],
        BatchOp::Read(legacy_read(repo, table, expected_filter)),
    );
    assert_eq!(built, old, "repo={repo} table={table} key={key:?}");
}

fn id_path(id: u64) -> FieldTarget {
    FieldTarget::Source(IdPath::new(vec![FieldId::new(id).unwrap()]).expect("one segment"))
}

fn eq_id(id: u64, value: FilterValue) -> Filter {
    Filter::Eq {
        field: id_path(id),
        value,
    }
}

fn eq_field(id: u64, value: FilterValue) -> Filter {
    Filter::Eq {
        field: id_path(id),
        value,
    }
}

#[tokio::test]
async fn rv_db_c2dcac96_get_int_key_builder_equals_old_request() {
    let (_shamir, gateway) = seeded_facade().await;
    assert_requests_equal(
        &gateway,
        "r",
        "main",
        "items",
        &QueryValue::Int(17),
        Some(eq_id(1, FilterValue::Int(17))),
    )
    .await;
}

#[tokio::test]
async fn rv_db_c2dcac96_get_str_key_builder_equals_old_request() {
    let (_shamir, gateway) = seeded_facade().await;
    assert_requests_equal(
        &gateway,
        "r",
        "main",
        "items",
        &QueryValue::Str("abc".into()),
        Some(eq_id(1, FilterValue::String("abc".into()))),
    )
    .await;
}

#[tokio::test]
async fn rv_db_c2dcac96_get_composite_key_builder_equals_old_request() {
    let (_shamir, gateway) = seeded_facade().await;
    let mut entries = new_map();
    entries.insert("tenant".to_string(), QueryValue::Str("acme".into()));
    entries.insert("seq".to_string(), QueryValue::Int(7));
    assert_requests_equal(
        &gateway,
        "r",
        "main",
        "items",
        &QueryValue::Map(entries),
        Some(Filter::And {
            filters: vec![
                eq_field(2, FilterValue::String("acme".into())),
                eq_field(3, FilterValue::Int(7)),
            ],
        }),
    )
    .await;
}

#[tokio::test]
async fn rv_db_c2dcac96_insert_builder_equals_old_request() {
    let (_shamir, gateway) = seeded_facade().await;
    let dict = fixture_dict();
    let built = gateway
        .request(
            "main",
            "i",
            BatchOp::Insert(
                shamir_query_builder::write::insert("items")
                    .row(
                        shamir_query_builder::write::doc()
                            .set("id", "value")
                            .expect("literal doc field interns"),
                    )
                    .build(&dict)
                    .expect("insert builds"),
            ),
        )
        .await
        .expect("gateway request builds");
    // Oracle: the hand-written wire defaults (the builder encodes the row
    // itself, so the oracle pins every field EXCEPT the record bytes it
    // cannot reproduce by hand).
    let scope = gateway.scope_for("main").await.expect("scope resolves");
    let old = numeric_request(
        "i",
        vec![scope],
        BatchOp::Insert(InsertOp {
            insert_into: FacadeDbGateway::table_ref("main", "items"),
            records_idmsgpack: built_records_clone(&built),
            select: None,
            on_conflict: None,
        }),
    );
    assert_eq!(built, old);
}

/// The record bytes the builder produced (cloned out of the built request so
/// the oracle above can pin them).
fn built_records_clone(request: &BatchRequest) -> Vec<shamir_query_types::write::ByteBuf> {
    let crate::engine::query::batch::BatchOp::Insert(op) =
        &request.queries.get(&OpSlot(0)).expect("slot 0").op
    else {
        panic!("expected an insert op");
    };
    op.records_idmsgpack.clone()
}

#[tokio::test]
async fn rv_db_c2dcac96_query_no_filter_builder_equals_old_request() {
    let (_shamir, gateway) = seeded_facade().await;
    // An empty Map key means "no filter" in the production key_to_filter path.
    assert_requests_equal(
        &gateway,
        "q",
        "archive",
        "items",
        &QueryValue::Map(new_map()),
        None,
    )
    .await;
}

#[tokio::test]
async fn rv_db_c2dcac96_query_str_filter_builder_equals_old_request() {
    let (_shamir, gateway) = seeded_facade().await;
    assert_requests_equal(
        &gateway,
        "q",
        "archive",
        "items",
        &QueryValue::Str("abc".into()),
        Some(eq_id(1, FilterValue::String("abc".into()))),
    )
    .await;
}

#[tokio::test]
async fn rv_db_c2dcac96_query_composite_filter_builder_equals_old_request() {
    let (_shamir, gateway) = seeded_facade().await;
    let mut entries = new_map();
    entries.insert("a".to_string(), QueryValue::Int(1));
    entries.insert("b".to_string(), QueryValue::Bool(true));
    assert_requests_equal(
        &gateway,
        "q",
        "archive",
        "items",
        &QueryValue::Map(entries),
        Some(Filter::And {
            filters: vec![
                eq_field(4, FilterValue::Int(1)),
                eq_field(5, FilterValue::Bool(true)),
            ],
        }),
    )
    .await;
}

// ============================================================================
// Facade execution oracle (task #2073, numeric revision): the REAL
// FacadeDbGateway accepts a numeric-wire `BatchRequest`, runs it against
// seeded data under a fixed actor, and answers with a numeric `BatchResponse`
// keyed by op slots. The named request DTO the old guest produced is refused
// statically (FK1 §14), which the refusal test pins.
// ============================================================================

/// A truncated named `BatchResponse` (one-entry map whose value is cut off)
/// — the wrong-shaped reply the guest must REJECT rather than mis-read.
const WRONG_SHAPED_RESPONSE: &[u8] = &[0x81, 0xa1];

/// In-memory `ShamirDb` with `testdb` / `main` / `items`, all resources open,
/// plus the real `FacadeDbGateway` pinned to the fixed actor `User(1)`.
async fn seeded_facade() -> (ShamirDb, FacadeDbGateway) {
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.create_db("testdb").await.expect("create_db");
    let config =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items"));
    shamir.add_repo("testdb", config).await.unwrap();
    let archive = RepoConfig::new("archive", BoxRepoFactory::in_memory())
        .add_table(TableConfig::new("items"));
    shamir.add_repo("testdb", archive).await.unwrap();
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
    let gateway = FacadeDbGateway {
        shamir: shamir.clone(),
        db_name: "testdb".to_string(),
        actor: Actor::User(1),
    };
    (shamir, gateway)
}

fn seed_doc() -> QueryValue {
    let mut fields = new_map();
    fields.insert("id".to_string(), QueryValue::Str("seed-1".into()));
    QueryValue::Map(fields)
}

#[tokio::test]
async fn facade_executes_numeric_guest_batch_and_decodes_response() {
    let (shamir, gateway) = seeded_facade().await;

    // Seed one record THROUGH the query builder, under the same fixed actor
    // the gateway will later run with.
    let dict = fixture_dict();
    let mut seed_batch = shamir_query_builder::batch::Batch::new();
    seed_batch.id(0);
    seed_batch.scopes([gateway.scope_for("main").await.expect("scope resolves")]);
    seed_batch.insert(
        "i",
        shamir_query_builder::write::insert("items")
            .row(
                shamir_query_builder::write::doc()
                    .set("id", "seed-1")
                    .expect("literal doc field interns"),
            )
            .build(&dict)
            .expect("seed insert builds"),
    );
    shamir
        .execute_as(Actor::User(1), "testdb", &seed_batch.build())
        .await
        .expect("seed insert under the fixed actor");

    // Numeric guest request: a single read on `id` lowered through the same
    // fixture dictionary, encoded with the numeric wire codec.
    let mut batch = shamir_query_builder::batch::Batch::new();
    batch.id(7);
    batch.scopes([gateway.scope_for("main").await.expect("scope resolves")]);
    let read = shamir_query_builder::Query::from("items")
        .with_scope(Rc::clone(&dict))
        .where_(shamir_query_builder::filter::eq(&dict, "id", "seed-1").expect("eq builds"))
        .build()
        .expect("read builds");
    batch.query("rows", read);
    batch.return_only(["rows"]);
    let request = batch.build();
    let request_bytes =
        shamir_query_types::wire::codec::wire_encode(&request).expect("numeric request encodes");

    let response_bytes = gateway
        .execute(&request_bytes)
        .await
        .expect("facade executes the numeric guest batch");

    // Decode the numeric response exactly as the numeric guest does.
    let decoded: BatchResponse = shamir_query_types::wire::codec::wire_decode(&response_bytes)
        .expect("guest decodes the numeric BatchResponse");
    assert_eq!(decoded.id, 7);
    assert_eq!(decoded.results.len(), 1, "only the requested slot returns");
    let result = decoded
        .results
        .get(&OpSlot(0))
        .expect("requested slot present");
    assert_eq!(result.records.len(), 1);
    let record = result.records[0].as_value().into_owned();
    assert_eq!(record, seed_doc(), "seeded record comes back unchanged");
    assert_eq!(
        decoded.execution_plan,
        vec![vec![OpSlot(0)]],
        "plan names the requested slot"
    );

    // The guest decode REJECTS a wrong-shaped response.
    assert!(
        shamir_query_types::wire::codec::wire_decode::<BatchResponse>(WRONG_SHAPED_RESPONSE)
            .is_err(),
        "a truncated response must not decode as a BatchResponse"
    );
}
