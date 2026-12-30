//! RV-DB-C2DCAC96, numeric-wire revision (FK1): the builder-built gateway
//! request must equal the hand-assembled numeric request, field for field,
//! for every key shape. The ORACLE is `numeric_request` below; the ACTOR is
//! the production builder path in `db_gateway.rs`
//! (`request`/`read_query`/`table_ref`/`key_to_filter`).

use super::super::super::guest_ops;
use super::super::FacadeDbGateway;
use crate::access::{Actor, ResourceMeta, ResourcePath};
use crate::engine::function::{DbGateway, DbGatewayError};
use crate::engine::query::batch::{BatchLimits, BatchOp, BatchRequest, BatchResponse, QueryEntry};
use crate::engine::query::read::{Pagination, ReadQuery, Select, Temporal};
use crate::engine::query::write::InsertOp;
use crate::engine::query::{Filter, FilterValue};
use crate::engine::repo::repo_types::BoxRepoFactory;
use crate::engine::repo::RepoConfig;
use crate::engine::table::TableConfig;
use crate::shamir_db::dict_scope;
use crate::types::common::new_map;
use crate::types::value::QueryValue;
use crate::ShamirDb;
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_types::batch::{BatchTreeVisitor, SubBatchOp};
use shamir_query_types::read::{FieldId, FieldTarget, IdPath, OpSlot};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use std::rc::Rc;

#[path = "../../../../../../../../../wasm/shamir-lang/tests/ledger/variants.rs"]
mod ledger_variants;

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
    BatchRequest::default()
        .with_id(0)
        .with_name(None)
        .with_transactional(false)
        .with_isolation(None)
        .with_visibility_wait(None)
        .with_durability(None)
        .with_index_visibility(None)
        .with_queries(queries)
        .with_return_all(false)
        .with_return_only(Some(vec![OpSlot(0)]))
        .with_limits(BatchLimits::default())
        .with_interner_epochs(Default::default())
        .with_scopes(scopes)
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
    // the gateway will later run with; register the read's field in the live
    // repo dictionary first and lower through that same repo resolver.
    let repo_scope = dict_scope::field_scope(&shamir, "testdb", "main", &["id"]).await;
    let dict = Rc::clone(&repo_scope.resolver);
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
    // Numeric read rows are ID-keyed Full maps; lower the row through the
    // fixture dictionary (raw as_value() yields Null on Full rows).
    let record = dict_scope::served_row(&result.records[0], &*dict, &["id"]);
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

// ============================================================================
// Guest `db_execute` op allowlist (task #2384, option A, design
// `guest-gateway-op-allowlist.md` §6.1): `FacadeDbGateway::execute` refuses
// every op kind outside the typed guest allowlist BEFORE `execute_as`, with the
// coded `gateway_op_disallowed` error naming only the kind.
// ============================================================================

/// The exact refusal message the gateway produces for a disallowed kind.
fn disallowed_message(kind: &str) -> String {
    format!("execute: operation kind is not allowed through a function database gateway: {kind}")
}

/// Encode one request, drive the REAL guest entry point, decode the reply.
async fn run_request(
    gateway: &FacadeDbGateway,
    request: &BatchRequest,
) -> Result<BatchResponse, DbGatewayError> {
    let bytes = wire_encode(request).expect("numeric request encodes");
    let response = gateway.execute(&bytes).await?;
    Ok(wire_decode(&response).expect("numeric response decodes"))
}

/// One-op request with no scopes: refusal precedes every scope lookup.
fn one_op_request(op: BatchOp) -> BatchRequest {
    numeric_request("op", Vec::new(), op)
}

/// The ledger-built payload for one `BatchOp` variant kind.
fn ledger_op(all: &[BatchOp], kind: &str) -> BatchOp {
    all.iter()
        .find(|op| ledger_variants::variant_name(op) == kind)
        .unwrap_or_else(|| panic!("ledger lists no {kind} variant"))
        .clone()
}

/// Assert the gateway refused `op` with the coded, kind-naming refusal.
async fn assert_refused(gateway: &FacadeDbGateway, op: BatchOp, kind: &str) {
    let err = run_request(gateway, &one_op_request(op))
        .await
        .expect_err("disallowed op must be refused before execute_as");
    match err {
        DbGatewayError::ExecutionSource { message, code, .. } => {
            assert_eq!(code.as_deref(), Some("gateway_op_disallowed"), "{kind}");
            assert_eq!(message, disallowed_message(kind), "{kind}");
        }
        other => panic!("{kind}: expected coded ExecutionSource, got {other:?}"),
    }
}

/// Assert every named kind's ledger payload is refused with the exact code.
async fn assert_family_refused(kinds: &[&str]) {
    let (_shamir, gateway) = seeded_facade().await;
    let all = ledger_variants::all_variants();
    for kind in kinds {
        assert_refused(&gateway, ledger_op(&all, kind), kind).await;
    }
}

/// The guest gateway's verdict on one `BatchOp` variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GuestSurface {
    Allowed,
    Refused,
}

/// Exhaustive `BatchOp` classification, NO wildcard arm: a new variant fails
/// to compile here until it is classified (the arm list follows the ledger's
/// variant order). The allowlist itself is the typed guest allowlist
/// (`guest_ops::check_guest_ops`).
fn guest_surface(op: &BatchOp) -> GuestSurface {
    match op {
        BatchOp::Read(_)
        | BatchOp::Insert(_)
        | BatchOp::Update(_)
        | BatchOp::Set(_)
        | BatchOp::Delete(_) => GuestSurface::Allowed,
        BatchOp::CreateDb(_)
        | BatchOp::DropDb(_)
        | BatchOp::CreateRepo(_)
        | BatchOp::DropRepo(_)
        | BatchOp::RenameRepo(_)
        | BatchOp::AlterRepo(_)
        | BatchOp::RenameDb(_)
        | BatchOp::CreateTable(_)
        | BatchOp::DropTable(_)
        | BatchOp::RenameTable(_)
        | BatchOp::CreateIndex(_)
        | BatchOp::DropIndex(_)
        | BatchOp::RenameIndex(_)
        | BatchOp::SetBufferConfig(_)
        | BatchOp::GetBufferConfig(_)
        | BatchOp::AlterBufferConfig(_)
        | BatchOp::List(_)
        | BatchOp::CreateUser(_)
        | BatchOp::DropUser(_)
        | BatchOp::GrantRole(_)
        | BatchOp::RevokeRole(_)
        | BatchOp::Chmod(_)
        | BatchOp::Chown(_)
        | BatchOp::Chgrp(_)
        | BatchOp::CreateGroup(_)
        | BatchOp::DropGroup(_)
        | BatchOp::RenameGroup(_)
        | BatchOp::AddGroupMember(_)
        | BatchOp::RemoveGroupMember(_)
        | BatchOp::AccessTree(_)
        | BatchOp::CreateFunction(_)
        | BatchOp::DropFunction(_)
        | BatchOp::RenameFunction(_)
        | BatchOp::DescribeFunction(_)
        | BatchOp::ExportFunction(_)
        | BatchOp::CheckFunction(_)
        | BatchOp::AlterFunction(_)
        | BatchOp::CreateValidator(_)
        | BatchOp::DropValidator(_)
        | BatchOp::RenameValidator(_)
        | BatchOp::BindValidator(_)
        | BatchOp::UnbindValidator(_)
        | BatchOp::ListValidators(_)
        | BatchOp::SetTableSchema(_)
        | BatchOp::AddSchemaRule(_)
        | BatchOp::RemoveSchemaRule(_)
        | BatchOp::GetTableSchema(_)
        | BatchOp::DescribeTable(_)
        | BatchOp::DescribeRepo(_)
        | BatchOp::CreateFunctionFolder(_)
        | BatchOp::RenameFunctionFolder(_)
        | BatchOp::InternerDump(_)
        | BatchOp::InternerTouch(_)
        | BatchOp::PurgeHistory(_)
        | BatchOp::SetRetention(_)
        | BatchOp::ChangesSince(_)
        | BatchOp::Call(_)
        | BatchOp::Batch(_)
        | BatchOp::ForEach(_)
        | BatchOp::Subscribe(_)
        | BatchOp::Unsubscribe(_)
        | BatchOp::CreateReplicationProfile(_)
        | BatchOp::DropReplicationProfile(_)
        | BatchOp::CreatePublication(_)
        | BatchOp::DropPublication(_)
        | BatchOp::CreateSubscription(_)
        | BatchOp::DropSubscription(_)
        | BatchOp::AlterSubscription(_)
        | BatchOp::ListPublications(_)
        | BatchOp::ListSubscriptions(_)
        | BatchOp::ReplicationStatus(_)
        | BatchOp::ApplicationSchema(_)
        | BatchOp::StartBackup(_)
        | BatchOp::BackupStatus(_)
        | BatchOp::CancelBackup(_)
        | BatchOp::ListActivity(_)
        | BatchOp::StartExport(_)
        | BatchOp::ExportStatus(_)
        | BatchOp::CancelExport(_)
        | BatchOp::CancelRequest(_)
        | BatchOp::CancelTx(_)
        | BatchOp::CancelCursorAdmin(_)
        | BatchOp::ListShapeStats(_)
        | BatchOp::ResetShapeStats(_)
        | BatchOp::ListJournalHolds(_)
        | BatchOp::CancelJournalHold(_)
        | BatchOp::ReadLog(_)
        | BatchOp::ReadAudit(_)
        | BatchOp::ServerMetrics(_) => GuestSurface::Refused,
        // `BatchOp` is `#[non_exhaustive]`: unknown variants are refused
        // instead of silently treated as allowed guest surface.
        _ => GuestSurface::Refused,
    }
}

/// Insert one `{"id":"seed-1"}` row through the real guest entry point.
async fn seed_item(gateway: &FacadeDbGateway) -> BatchResponse {
    let dict = gateway
        .field_resolver("main", &["id".to_owned()])
        .await
        .expect("field resolver");
    let insert = shamir_query_builder::write::insert("items")
        .row(
            shamir_query_builder::write::doc()
                .set("id", "seed-1")
                .expect("literal doc field interns"),
        )
        .build(&dict)
        .expect("seed insert builds");
    let request = numeric_request(
        "seed",
        vec![gateway.scope_for("main").await.expect("scope resolves")],
        BatchOp::Insert(insert),
    );
    run_request(gateway, &request)
        .await
        .expect("Insert is on the guest allowlist")
}

#[tokio::test]
async fn guest_gateway_accepts_read() {
    let (_shamir, gateway) = seeded_facade().await;
    let read = shamir_query_builder::Query::from("items")
        .build()
        .expect("read builds");
    let request = numeric_request(
        "r",
        vec![gateway.scope_for("main").await.expect("scope resolves")],
        BatchOp::Read(read),
    );
    let response = run_request(&gateway, &request)
        .await
        .expect("Read is on the guest allowlist");
    assert!(response.results.get(&OpSlot(0)).is_some());
}

#[tokio::test]
async fn guest_gateway_accepts_insert() {
    let (_shamir, gateway) = seeded_facade().await;
    let response = seed_item(&gateway).await;
    assert!(response.results.get(&OpSlot(0)).is_some());
}

#[tokio::test]
async fn guest_gateway_accepts_update() {
    let (_shamir, gateway) = seeded_facade().await;
    seed_item(&gateway).await;
    let dict = gateway
        .field_resolver("main", &["id".to_owned()])
        .await
        .expect("field resolver");
    let update = shamir_query_builder::write::update("items")
        .where_(shamir_query_builder::filter::eq(&dict, "id", "seed-1").expect("eq builds"))
        .set(
            shamir_query_builder::write::doc()
                .set("id", "seed-2")
                .expect("literal doc field interns"),
        )
        .scoped(Rc::clone(&dict))
        .build()
        .expect("update builds");
    let request = numeric_request(
        "u",
        vec![gateway.scope_for("main").await.expect("scope resolves")],
        BatchOp::Update(update),
    );
    let response = run_request(&gateway, &request)
        .await
        .expect("Update is on the guest allowlist");
    assert!(response.results.get(&OpSlot(0)).is_some());
}

#[tokio::test]
async fn guest_gateway_accepts_set() {
    let (_shamir, gateway) = seeded_facade().await;
    seed_item(&gateway).await;
    let dict = gateway
        .field_resolver("main", &["id".to_owned()])
        .await
        .expect("field resolver");
    let upsert = shamir_query_builder::write::upsert("items")
        .key(
            shamir_query_builder::write::doc()
                .set("id", "seed-1")
                .expect("literal doc field interns"),
        )
        .value(
            shamir_query_builder::write::doc()
                .set("id", "upserted")
                .expect("literal doc field interns"),
        )
        .scoped(Rc::clone(&dict))
        .build()
        .expect("upsert builds");
    let request = numeric_request(
        "s",
        vec![gateway.scope_for("main").await.expect("scope resolves")],
        BatchOp::Set(upsert),
    );
    let response = run_request(&gateway, &request)
        .await
        .expect("Set is on the guest allowlist");
    assert!(response.results.get(&OpSlot(0)).is_some());
}

#[tokio::test]
async fn guest_gateway_accepts_delete() {
    let (_shamir, gateway) = seeded_facade().await;
    seed_item(&gateway).await;
    let dict = gateway
        .field_resolver("main", &["id".to_owned()])
        .await
        .expect("field resolver");
    let delete = shamir_query_builder::write::delete("items")
        .where_(shamir_query_builder::filter::eq(&dict, "id", "seed-1").expect("eq builds"))
        .build()
        .expect("delete builds");
    let request = numeric_request(
        "d",
        vec![gateway.scope_for("main").await.expect("scope resolves")],
        BatchOp::Delete(delete),
    );
    let response = run_request(&gateway, &request)
        .await
        .expect("Delete is on the guest allowlist");
    assert!(response.results.get(&OpSlot(0)).is_some());
}

#[tokio::test]
async fn guest_gateway_refuses_call_op() {
    assert_family_refused(&["Call"]).await;
}

#[tokio::test]
async fn guest_gateway_refuses_containers() {
    assert_family_refused(&["Batch", "ForEach"]).await;
}

#[tokio::test]
async fn guest_gateway_refuses_subscriptions() {
    assert_family_refused(&["Subscribe", "Unsubscribe"]).await;
}

#[tokio::test]
async fn guest_gateway_refuses_backup_trio_without_leaking_destination() {
    let (_shamir, gateway) = seeded_facade().await;
    let all = ledger_variants::all_variants();
    for kind in ["StartBackup", "BackupStatus", "CancelBackup"] {
        let op = ledger_op(&all, kind);
        assert_refused(&gateway, op.clone(), kind).await;
        let err = run_request(&gateway, &one_op_request(op))
            .await
            .expect_err("backup op must be refused");
        let rendered = format!("{err:?} {err}");
        assert!(
            !rendered.contains("dst"),
            "{kind}: refusal must not leak the StartBackup destination: {rendered}"
        );
    }
}

#[tokio::test]
async fn guest_gateway_refuses_wire_only_ops() {
    assert_family_refused(&[
        "StartExport",
        "ExportStatus",
        "CancelExport",
        "ListActivity",
        "ListShapeStats",
        "ResetShapeStats",
        "CancelRequest",
        "CancelTx",
        "CancelCursorAdmin",
        "ListJournalHolds",
        "CancelJournalHold",
        "ReadLog",
        "ReadAudit",
        "ServerMetrics",
    ])
    .await;
}

#[tokio::test]
async fn guest_gateway_refuses_db_lifecycle_admin() {
    assert_family_refused(&["CreateDb", "DropDb", "RenameDb"]).await;
}

#[tokio::test]
async fn guest_gateway_refuses_repo_lifecycle_admin() {
    assert_family_refused(&["CreateRepo", "DropRepo", "RenameRepo", "AlterRepo"]).await;
}

#[tokio::test]
async fn guest_gateway_refuses_table_and_index_ddl() {
    assert_family_refused(&[
        "CreateTable",
        "DropTable",
        "RenameTable",
        "CreateIndex",
        "DropIndex",
        "RenameIndex",
    ])
    .await;
}

#[tokio::test]
async fn guest_gateway_refuses_buffer_config_admin() {
    assert_family_refused(&["SetBufferConfig", "GetBufferConfig", "AlterBufferConfig"]).await;
}

#[tokio::test]
async fn guest_gateway_refuses_list_admin() {
    assert_family_refused(&["List"]).await;
}

#[tokio::test]
async fn guest_gateway_refuses_auth_admin() {
    assert_family_refused(&["CreateUser", "DropUser", "GrantRole", "RevokeRole"]).await;
}

#[tokio::test]
async fn guest_gateway_refuses_access_control_admin() {
    assert_family_refused(&[
        "Chmod",
        "Chown",
        "Chgrp",
        "CreateGroup",
        "DropGroup",
        "RenameGroup",
        "AddGroupMember",
        "RemoveGroupMember",
        "AccessTree",
    ])
    .await;
}

#[tokio::test]
async fn guest_gateway_refuses_function_ddl() {
    assert_family_refused(&[
        "CreateFunction",
        "DropFunction",
        "RenameFunction",
        "DescribeFunction",
        "ExportFunction",
        "CheckFunction",
        "AlterFunction",
        "CreateFunctionFolder",
        "RenameFunctionFolder",
    ])
    .await;
}

#[tokio::test]
async fn guest_gateway_refuses_validator_ddl() {
    assert_family_refused(&[
        "CreateValidator",
        "DropValidator",
        "RenameValidator",
        "BindValidator",
        "UnbindValidator",
        "ListValidators",
    ])
    .await;
}

#[tokio::test]
async fn guest_gateway_refuses_schema_and_describe_admin() {
    assert_family_refused(&[
        "SetTableSchema",
        "AddSchemaRule",
        "RemoveSchemaRule",
        "GetTableSchema",
        "DescribeTable",
        "DescribeRepo",
    ])
    .await;
}

#[tokio::test]
async fn guest_gateway_refuses_interner_admin() {
    assert_family_refused(&["InternerDump", "InternerTouch"]).await;
}

#[tokio::test]
async fn guest_gateway_refuses_temporal_admin() {
    assert_family_refused(&["PurgeHistory", "SetRetention", "ChangesSince"]).await;
}

#[tokio::test]
async fn guest_gateway_refuses_replication_admin() {
    assert_family_refused(&[
        "CreateReplicationProfile",
        "DropReplicationProfile",
        "CreatePublication",
        "DropPublication",
        "CreateSubscription",
        "DropSubscription",
        "AlterSubscription",
        "ListPublications",
        "ListSubscriptions",
        "ReplicationStatus",
    ])
    .await;
}

#[tokio::test]
async fn guest_gateway_refuses_application_schema_admin() {
    assert_family_refused(&["ApplicationSchema"]).await;
}

#[tokio::test]
async fn guest_gateway_refuses_nested_disallowed_op_inside_container() {
    let (_shamir, gateway) = seeded_facade().await;
    let all = ledger_variants::all_variants();
    let inner = numeric_request("sb", Vec::new(), ledger_op(&all, "StartBackup"));
    let container = BatchOp::Batch(SubBatchOp {
        batch: inner,
        bind: Default::default(),
    });
    let request = one_op_request(container);
    let visited: Vec<String> = BatchTreeVisitor::new(&request.queries)
        .map(|visit| ledger_variants::variant_name(&visit.entry.op))
        .collect();
    assert_eq!(visited, vec!["Batch", "StartBackup"]);
    assert_eq!(
        guest_surface(&ledger_op(&all, "StartBackup")),
        GuestSurface::Refused
    );
    let first_disallowed = BatchTreeVisitor::new(&request.queries)
        .find(|visit| guest_surface(&visit.entry.op) == GuestSurface::Refused)
        .map(|visit| ledger_variants::variant_name(&visit.entry.op))
        .expect("a disallowed kind is visited");
    let err = run_request(&gateway, &request)
        .await
        .expect_err("a container carrying a refused op is refused");
    match err {
        DbGatewayError::ExecutionSource { message, code, .. } => {
            assert_eq!(code.as_deref(), Some("gateway_op_disallowed"));
            assert_eq!(message, disallowed_message(first_disallowed.as_str()));
        }
        other => panic!("expected coded ExecutionSource, got {other:?}"),
    }
}

#[tokio::test]
async fn guest_gateway_allowlist_exhaustively_covers_all_batch_ops() {
    let (_shamir, gateway) = seeded_facade().await;
    let all = ledger_variants::all_variants();
    assert_eq!(all.len(), 94, "ledger must list all 94 BatchOp variants");
    let allowed = all
        .iter()
        .filter(|op| guest_surface(op) == GuestSurface::Allowed)
        .count();
    assert_eq!(allowed, 5, "exactly the five data ops are on the allowlist");
    for op in &all {
        let kind = ledger_variants::variant_name(op);
        let surface = guest_surface(op);
        assert_eq!(
            surface == GuestSurface::Allowed,
            guest_ops::check_guest_ops(&one_op_request(op.clone())).is_ok(),
            "{kind}: exhaustive classifier disagrees with the typed guest allowlist"
        );
        let outcome = run_request(&gateway, &one_op_request(op.clone())).await;
        match surface {
            GuestSurface::Allowed => {
                if let Err(err) = &outcome {
                    assert!(
                        !matches!(
                            err,
                            DbGatewayError::ExecutionSource { code: Some(code), .. }
                                if code == "gateway_op_disallowed"
                        ),
                        "{kind}: allowed kind refused as op-disallowed: {err:?}"
                    );
                }
            }
            GuestSurface::Refused => {
                let err = outcome.expect_err("refused kind must be refused");
                match err {
                    DbGatewayError::ExecutionSource { message, code, .. } => {
                        assert_eq!(code.as_deref(), Some("gateway_op_disallowed"), "{kind}");
                        assert_eq!(message, disallowed_message(&kind), "{kind}");
                    }
                    other => panic!("{kind}: expected coded ExecutionSource, got {other:?}"),
                }
            }
        }
    }
}
