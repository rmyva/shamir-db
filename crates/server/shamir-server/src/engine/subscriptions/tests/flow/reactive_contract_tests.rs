//! Reactive delivery contracts (acceptance item 3): a reactive `Batch`
//! delivers its inner child slots above 0 with the inner batch's metadata;
//! a reactive `Call` delivers its sole result at slot 0; wrapper shapes that
//! are not a single non-skipped sub-batch at slot 0 are refused as tagged
//! `ReactiveError` payloads.

use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;

use shamir_collections::new_map;
use shamir_db::access::Actor;
use shamir_db::engine::function::FunctionError;
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::types::value::QueryValue;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::doc;
use shamir_query_builder::query::Query;
use shamir_query_builder::write::insert;
use shamir_query_types::batch::{BatchLimits, BatchResponse, SubBatchOp, TransactionInfo};
use shamir_query_types::call::CallOp;
use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::query_result::{QueryResultValue, QueryResultValueKind};
use shamir_query_types::read::{FieldId, OpSlot, QueryRecord, QueryResult, ScopeTable};
use shamir_query_types::subscription_wire::{decode_subscription_data, SubscriptionData};
use shamir_query_types::wire::WireFaultCode;
use shamir_query_types::write::DVal;
use shamir_tx::changefeed::RecordChange;
use shamir_tx::ChangeOp;

use crate::subscriptions::flow::reactive::{
    execute_reactive_batch, execute_reactive_call, unwrap_reactive_wrapper,
};
use crate::subscriptions::payload::make_reactive_error_data;

// ---------------------------------------------------------------------------
// Local fixtures (bridge test helpers are not visible from the flow module).
// ---------------------------------------------------------------------------

/// In-memory `ShamirDb` with db "test_db" and repo "main" ("users" + "other").
async fn fixture_db() -> Arc<ShamirDb> {
    let db = Arc::new(ShamirDb::init_memory().await.expect("init shamir"));
    db.create_db("test_db").await.expect("create_db");
    let config = RepoConfig::new("main", BoxRepoFactory::in_memory())
        .add_table(TableConfig::new("users"))
        .add_table(TableConfig::new("other"));
    db.add_repo("test_db", config).await.expect("add repo");
    db
}

/// Live dictionary resolver and scope fence for repo "main", built the
/// public write-admission way (mirrors `sub_scope` in the bridge tests).
async fn scope_and_dict(db: &ShamirDb, fields: &[&str]) -> (Rc<dyn FieldResolver>, ScopeTable) {
    let database = db.get_db("test_db").expect("db exists");
    let repo = database.get_repo("main").expect("repo exists");
    let permit = repo.write_domain().admit().await.expect("write admission");
    let fence = repo
        .dictionary_incarnation_admitted(&permit)
        .await
        .expect("dictionary fence");
    let mgr = repo.repo_interner().await.expect("repo interner");
    let interner = mgr.get().await.expect("interner");
    let mut dict = LocalFieldDictionary::new();
    for field in fields {
        let key = interner
            .touch_ind(field)
            .unwrap_or_else(|e| panic!("interner touch {field:?}: {e}"))
            .into_key();
        let id = FieldId::new(key.id()).expect("nonzero field id");
        dict.touch(field, id).expect("dictionary touch failed");
    }
    (
        Rc::new(dict),
        ScopeTable {
            repo: "main".to_string(),
            incarnation: fence.incarnation.to_vec(),
        },
    )
}

/// The `FieldId` the repo's live dictionary assigns to `_id`.
async fn id_field(db: &ShamirDb) -> FieldId {
    let database = db.get_db("test_db").expect("db exists");
    let repo = database.get_repo("main").expect("repo exists");
    let _permit = repo.write_domain().admit().await.expect("write admission");
    let mgr = repo.repo_interner().await.expect("repo interner");
    let interner = mgr.get().await.expect("interner");
    let key = interner.touch_ind("_id").expect("intern _id").into_key();
    FieldId::new(key.id()).expect("nonzero id")
}

fn dummy_change() -> RecordChange {
    RecordChange {
        table: "users".into(),
        key: bytes::Bytes::from_static(b"k"),
        op: ChangeOp::Put,
        value: None,
    }
}

/// Insert one `_id`-keyed row into `table` and return the row's RecordId
/// bytes (the storage key snapshot and journal payloads carry for it).
async fn insert_row(
    db: &Arc<ShamirDb>,
    table: &str,
    id: u64,
    key: &str,
    scope: &ScopeTable,
    resolver: &Rc<dyn FieldResolver>,
) -> Vec<u8> {
    let mut b = Batch::new();
    b.id(id);
    b.scopes([scope.clone()]);
    b.try_insert(
        "row",
        insert(table).row(doc! {
            "_id" => key
        }),
        resolver.as_ref(),
    )
    .expect("insert builder");
    let response = db
        .execute_as(Actor::System, "test_db", &b.build())
        .await
        .unwrap();
    match response.results[&OpSlot(0)].records.first() {
        // Numeric DML rows arrive as tag-22 map rows carrying the id; the
        // in-memory producer may still carry `Inserted`.
        Some(QueryRecord::Full(_, Some(id))) => id.as_bytes().to_vec(),
        Some(QueryRecord::Inserted(inserted)) => inserted
            .id
            .as_ref()
            .expect("inserted row carries its id")
            .as_bytes()
            .to_vec(),
        other => panic!("insert must report its record id: {other:?}"),
    }
}

/// The row's string `_id` field, read from a numeric reply row.
fn row_key(record: &QueryRecord, field: FieldId) -> Option<String> {
    match record {
        QueryRecord::Full(DVal::Map(map), _) => match map.get(&field) {
            Some(DVal::String(value)) => Some(value.clone()),
            _ => None,
        },
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Reactive Batch contract
// ---------------------------------------------------------------------------

#[tokio::test]
async fn reactive_batch_delivers_child_slots_above_zero_with_inner_metadata() {
    let db = fixture_db().await;
    let (resolver, scope) = scope_and_dict(&db, &["_id"]).await;
    let field = id_field(&db).await;
    let seed_u = insert_row(&db, "users", 1, "u-seed", &scope, &resolver).await;
    let seed_o = insert_row(&db, "other", 2, "o-seed", &scope, &resolver).await;

    // Inner batch: one query per table; slot assignment follows alias
    // registration order ("a" -> slot 0, "b" -> slot 1).
    let mut sub = Batch::new();
    sub.id(7);
    sub.query(
        "a",
        Query::with_repo("main", "users")
            .build()
            .expect("query builder"),
    );
    sub.query(
        "b",
        Query::with_repo("main", "other")
            .build()
            .expect("query builder"),
    );
    sub.return_all();
    let sb = SubBatchOp {
        batch: sub.build(),
        bind: Default::default(),
    };

    let out = execute_reactive_batch(
        &db,
        "test_db",
        "main",
        &Actor::System,
        &sb,
        &dummy_change(),
        1,
        &BatchLimits::default(),
    )
    .await
    .expect("reactive batch encode");

    let SubscriptionData::ReactiveSuccess(response) =
        decode_subscription_data(&out).expect("decode reactive success")
    else {
        panic!("empty-bind reactive batch must deliver ReactiveSuccess");
    };
    assert!(response.results.len() >= 2, "child slots must be preserved");
    assert!(
        response.results.contains_key(&OpSlot(0)),
        "slot 0 (users query) must be present"
    );

    // Each table's row must stay in its own slot — child slots are never
    // flattened into slot 0.
    let mut slot_u = None;
    let mut slot_o = None;
    for (slot, result) in &response.results {
        let Some(record) = result.records.first() else {
            continue;
        };
        match row_key(record, field).as_deref() {
            Some("u-seed") => {
                slot_u = Some(*slot);
                if let QueryRecord::Full(_, Some(id)) = record {
                    assert_eq!(
                        id.as_bytes().as_slice(),
                        seed_u.as_slice(),
                        "row id is the storage key"
                    );
                }
            }
            Some("o-seed") => {
                slot_o = Some(*slot);
                if let QueryRecord::Full(_, Some(id)) = record {
                    assert_eq!(
                        id.as_bytes().as_slice(),
                        seed_o.as_slice(),
                        "row id is the storage key"
                    );
                }
            }
            _ => {}
        }
    }
    let (slot_u, slot_o) = (
        slot_u.expect("u-seed row must be delivered"),
        slot_o.expect("o-seed row must be delivered"),
    );
    assert_ne!(slot_u, slot_o, "the two rows must live in different slots");
    assert!(
        slot_o != OpSlot(0),
        "slot >0 content must not be flattened into slot 0"
    );

    // The inner batch's metadata rides along verbatim.
    assert_eq!(response.id, 7);
    assert!(
        !response.execution_plan.is_empty(),
        "inner execution plan must be present"
    );
    assert!(
        response
            .execution_plan
            .iter()
            .flatten()
            .any(|s| *s == slot_u),
        "execution plan must mention the users slot"
    );
    assert!(
        response
            .execution_plan
            .iter()
            .flatten()
            .any(|s| *s == slot_o),
        "execution plan must mention the other slot"
    );
    assert!(response.transaction.is_none());
}

// ---------------------------------------------------------------------------
// Reactive Call contract
// ---------------------------------------------------------------------------

/// Register a native `echo` function with a persisted catalogue row (facade
/// invocation requires the catalogue binding) and an in-process native body.
async fn register_echo(db: &ShamirDb) {
    let empty_wasm = wat::parse_str(
        r#"
        (module
            (memory (export "memory") 1)
            (func (export "shamir_alloc") (param i32) (result i32) i32.const 0)
            (func (export "shamir_call") (param i32 i32) (result i64) i64.const 0))
        "#,
    )
    .unwrap();
    db.create_function_from_wasm_as("echo", &empty_wasm, false, Actor::System)
        .await
        .expect("catalogue function");
    db.register_fn("echo", true, |_ctx, _batch, _params| async {
        Ok::<QueryValue, FunctionError>(QueryValue::Int(7))
    })
    .expect("register native echo");
}

#[tokio::test]
async fn reactive_call_delivers_sole_result_at_slot_zero_with_inner_metadata() {
    let db = fixture_db().await;
    register_echo(&db).await;

    let call = CallOp::new("echo", Vec::<FilterValue>::new());
    let out = execute_reactive_call(
        &db,
        "test_db",
        "main",
        &Actor::System,
        &call,
        &dummy_change(),
        1,
        &BatchLimits::default(),
    )
    .await
    .expect("reactive call encode");
    let SubscriptionData::ReactiveSuccess(response) =
        decode_subscription_data(&out).expect("decode reactive success")
    else {
        panic!("successful reactive call must deliver ReactiveSuccess");
    };
    assert_eq!(response.results.len(), 1);
    let result = response
        .results
        .get(&OpSlot(0))
        .expect("sole result must sit at slot 0");
    assert!(!result.skipped);
    // The wire value has no discriminator: the request (a Call) directs it.
    let value = result
        .value
        .clone()
        .expect("the call result carries a value")
        .resolve(QueryResultValueKind::Call)
        .expect("resolve as a Call value");
    assert_eq!(
        value,
        QueryResultValue::Call(DVal::Int(7)),
        "the native echo body's value must ride the Call variant"
    );
    assert_eq!(response.id, 0, "the direct batch uses id 0");
    assert!(response.transaction.is_none());
    assert!(
        !response.execution_plan.is_empty(),
        "inner execution plan must be present"
    );
    assert!(
        response
            .execution_plan
            .iter()
            .flatten()
            .any(|s| *s == OpSlot(0)),
        "execution plan must mention slot 0"
    );

    // Failure twin: an unknown function is a typed refusal, never a silent
    // success.
    let missing = CallOp::new("missing_fn", Vec::<FilterValue>::new());
    let err = execute_reactive_call(
        &db,
        "test_db",
        "main",
        &Actor::System,
        &missing,
        &dummy_change(),
        1,
        &BatchLimits::default(),
    )
    .await
    .expect("error payload encodes");
    let SubscriptionData::ReactiveError(error) =
        decode_subscription_data(&err).expect("decode reactive error")
    else {
        panic!("unknown function must refuse as ReactiveError");
    };
    assert_eq!(
        error.error.code,
        WireFaultCode::Internal,
        "reactive refusals carry the internal fault code"
    );
}

// ---------------------------------------------------------------------------
// Wrapper-unwrap contract
// ---------------------------------------------------------------------------

/// A wrapper whose slot-0 result is a valid sub-batch with children at
/// slots 1 and 2 (a slot above 0; no flattening).
fn valid_wrapper() -> (BatchResponse, BTreeMap<OpSlot, QueryResult>) {
    let mut children: BTreeMap<OpSlot, QueryResult> = BTreeMap::new();
    children.insert(
        OpSlot(1),
        QueryResult {
            value: Some(QueryResultValue::Call(DVal::Int(11))),
            ..QueryResult::default()
        },
    );
    children.insert(
        OpSlot(2),
        QueryResult {
            value: Some(QueryResultValue::Call(DVal::Int(22))),
            ..QueryResult::default()
        },
    );
    let wrapper = BatchResponse {
        id: 9,
        results: {
            let mut results = new_map();
            results.insert(
                OpSlot(0),
                QueryResult {
                    value: Some(QueryResultValue::SubBatch(children.clone())),
                    ..QueryResult::default()
                },
            );
            results
        },
        execution_plan: vec![vec![OpSlot(7)]],
        edge_provenance: {
            let mut provenance = new_map();
            provenance.insert(OpSlot(1), new_map());
            provenance
        },
        execution_time_us: 1234,
        transaction: Some(TransactionInfo::committed(1, 41, 42, true)),
        interner_delta: Default::default(),
    };
    (wrapper, children)
}

#[test]
fn unwrap_reactive_wrapper_keeps_child_slots_and_metadata() {
    let (wrapper, children) = valid_wrapper();
    let inner = unwrap_reactive_wrapper(wrapper).expect("valid wrapper unwraps");
    assert_eq!(inner.results.len(), 2);
    assert!(
        !inner.results.contains_key(&OpSlot(0)),
        "the wrapper slot must not leak into the inner results"
    );
    assert_eq!(
        inner.results.get(&OpSlot(1)).and_then(|r| r.value.clone()),
        children.get(&OpSlot(1)).and_then(|r| r.value.clone())
    );
    assert_eq!(
        inner.results.get(&OpSlot(2)).and_then(|r| r.value.clone()),
        children.get(&OpSlot(2)).and_then(|r| r.value.clone())
    );
    assert_eq!(inner.id, 9);
    assert_eq!(inner.execution_plan, vec![vec![OpSlot(7)]]);
    assert_eq!(inner.edge_provenance.len(), 1);
    assert_eq!(inner.execution_time_us, 1234);
    assert_eq!(
        inner.transaction,
        Some(TransactionInfo::committed(1, 41, 42, true))
    );
}

/// Each malformed wrapper shape must be refused.
fn assert_refused(wrapper: BatchResponse) {
    unwrap_reactive_wrapper(wrapper).expect_err("malformed wrapper must be refused");
}

#[test]
fn unexpected_reactive_wrapper_shapes_are_refused() {
    let (valid, _) = valid_wrapper();

    // (a) empty results.
    assert_refused(BatchResponse {
        results: new_map(),
        ..valid.clone()
    });
    // (b) two results.
    assert_refused(BatchResponse {
        results: {
            let mut results = valid.results.clone();
            results.insert(OpSlot(1), QueryResult::default());
            results
        },
        ..valid.clone()
    });
    // (c) result only at slot 1.
    assert_refused(BatchResponse {
        results: {
            let mut results = new_map();
            results.insert(OpSlot(1), QueryResult::default());
            results
        },
        ..valid.clone()
    });
    // (d) slot 0 skipped.
    assert_refused(BatchResponse {
        results: {
            let mut results = new_map();
            results.insert(
                OpSlot(0),
                QueryResult {
                    skipped: true,
                    value: valid.results.get(&OpSlot(0)).and_then(|r| r.value.clone()),
                    ..QueryResult::default()
                },
            );
            results
        },
        ..valid.clone()
    });
    // (e) slot 0 value None.
    assert_refused(BatchResponse {
        results: {
            let mut results = new_map();
            results.insert(OpSlot(0), QueryResult::default());
            results
        },
        ..valid.clone()
    });
    // (f) slot 0 value is a Call, not a SubBatch.
    assert_refused(BatchResponse {
        results: {
            let mut results = new_map();
            results.insert(
                OpSlot(0),
                QueryResult {
                    value: Some(QueryResultValue::Call(DVal::Int(1))),
                    ..QueryResult::default()
                },
            );
            results
        },
        ..valid
    });

    // The refusal bytes `execute_reactive_batch` returns on an unwrap Err
    // decode to the tagged ReactiveError — never to the wrapper itself.
    let bytes = make_reactive_error_data().expect("reactive failure encode");
    let SubscriptionData::ReactiveError(error) =
        decode_subscription_data(&bytes).expect("decode reactive failure")
    else {
        panic!("failure payload must be the tagged ReactiveError variant");
    };
    assert_eq!(error.error.code, WireFaultCode::Internal);
}
