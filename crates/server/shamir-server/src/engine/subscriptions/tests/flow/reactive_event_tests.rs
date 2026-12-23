//! A delivered batch or call reads the event that caused the delivery: every
//! member, at every place a value stands, and only its own event.

use std::rc::Rc;
use std::sync::Arc;

use shamir_db::access::Actor;
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::filter::{eq, value_eq};
use shamir_query_builder::query::Query;
use shamir_query_builder::val::{event, func, lit, param, ReactiveEventField};
use shamir_query_builder::write::{doc, insert};
use shamir_query_types::batch::{BatchLimits, BatchResponse, SubBatchOp};
use shamir_query_types::call::CallOp;
use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::query_result::{QueryResultValue, QueryResultValueKind};
use shamir_query_types::read::{BindingSlot, FieldId, OpSlot, QueryRecord, ScopeTable};
use shamir_query_types::subscription_wire::{decode_subscription_data, SubscriptionData};
use shamir_query_types::write::DVal;
use shamir_tx::changefeed::RecordChange;
use shamir_tx::ChangeOp;
use shamir_types::types::common::new_map;

use crate::subscriptions::flow::reactive::{execute_reactive_batch, execute_reactive_call};

/// Fields of the rows a delivery writes into `log`.
const FIELDS: [&str; 4] = ["t", "o", "k", "v"];

struct Fixture {
    db: Arc<ShamirDb>,
    dict: Rc<dyn FieldResolver>,
    ids: Vec<FieldId>,
    scope: ScopeTable,
}

async fn fixture() -> Fixture {
    let db = Arc::new(ShamirDb::init_memory().await.expect("init shamir"));
    db.create_db("test_db").await.expect("create_db");
    let config = RepoConfig::new("main", BoxRepoFactory::in_memory())
        .add_table(TableConfig::new("users"))
        .add_table(TableConfig::new("log"));
    db.add_repo("test_db", config).await.expect("add repo");

    let database = db.get_db("test_db").expect("db exists");
    let repo = database.get_repo("main").expect("repo exists");
    let permit = repo.write_domain().admit().await.expect("write admission");
    let fence = repo
        .dictionary_incarnation_admitted(&permit)
        .await
        .expect("dictionary fence");
    let manager = repo.repo_interner().await.expect("repo interner");
    let interner = manager.get().await.expect("interner");
    let mut dict = LocalFieldDictionary::new();
    let mut ids = Vec::new();
    for field in FIELDS {
        let key = interner.touch_ind(field).expect("intern").into_key();
        let id = FieldId::new(key.id()).expect("nonzero field id");
        dict.touch(field, id).expect("dictionary touch");
        ids.push(id);
    }
    let scope = ScopeTable {
        repo: "main".to_string(),
        incarnation: fence.incarnation.to_vec(),
    };
    Fixture {
        scope,
        db,
        dict: Rc::new(dict),
        ids,
    }
}

fn change(op: ChangeOp, key: &'static [u8]) -> RecordChange {
    RecordChange {
        table: "users".into(),
        key: bytes::Bytes::from_static(key),
        op,
        value: None,
    }
}

fn delivered(batch: Batch) -> SubBatchOp {
    let mut batch = batch.build();
    batch.scopes.clear();
    SubBatchOp {
        batch,
        bind: Default::default(),
    }
}

async fn deliver(
    fx: &Fixture,
    sub_batch: &SubBatchOp,
    change: &RecordChange,
    version: u64,
) -> BatchResponse {
    let out = execute_reactive_batch(
        &fx.db,
        "test_db",
        "main",
        &Actor::System,
        sub_batch,
        change,
        version,
        &BatchLimits::default(),
    )
    .await
    .expect("delivery encodes");
    match decode_subscription_data(&out).expect("decode") {
        SubscriptionData::ReactiveSuccess(response) => *response,
        other => panic!("delivery failed: {other:?}"),
    }
}

/// Every row of `log` as its `(t, o, k, v)` members, sorted.
async fn log_rows(fx: &Fixture) -> Vec<Vec<Option<DVal>>> {
    let mut batch = Batch::new();
    batch.id(9);
    batch.scopes([fx.scope.clone()]);
    batch.query(
        "rows",
        Query::with_repo("main", "log").build().expect("query"),
    );
    let response = fx
        .db
        .execute_as(Actor::System, "test_db", &batch.build())
        .await
        .expect("read log");
    let mut rows: Vec<Vec<Option<DVal>>> = response.results[&OpSlot(0)]
        .records
        .iter()
        .map(|record| match record {
            QueryRecord::Full(DVal::Map(map), _) => {
                fx.ids.iter().map(|id| map.get(id).cloned()).collect()
            }
            other => panic!("expected a map row, got {other:?}"),
        })
        .collect();
    rows.sort_by_key(|row| format!("{row:?}"));
    rows
}

fn text(value: &str) -> Option<DVal> {
    Some(DVal::String(value.to_string()))
}

#[tokio::test]
async fn written_values_get_all_four_members_of_their_own_event() {
    let fx = fixture().await;
    let row = doc()
        .set("t", event(ReactiveEventField::Table))
        .and_then(|d| d.set("o", event(ReactiveEventField::Op)))
        .and_then(|d| d.set("k", event(ReactiveEventField::Key)))
        .and_then(|d| d.set("v", event(ReactiveEventField::CommitVersion)))
        .expect("event operands");
    let mut batch = Batch::new();
    batch.id(1);
    batch
        .try_insert("i", insert("log").row(row), fx.dict.as_ref())
        .expect("insert");
    let sub_batch = delivered(batch);

    deliver(&fx, &sub_batch, &change(ChangeOp::Put, b"k"), 7).await;
    deliver(&fx, &sub_batch, &change(ChangeOp::Delete, b"z"), 8).await;

    assert_eq!(
        log_rows(&fx).await,
        vec![
            vec![
                text("users"),
                text("delete"),
                text("7a"),
                Some(DVal::Int(8))
            ],
            vec![text("users"), text("put"), text("6b"), Some(DVal::Int(7))],
        ]
    );
}

#[tokio::test]
async fn filters_and_when_guards_compare_with_the_event() {
    let fx = fixture().await;
    let mut seed = Batch::new();
    seed.id(1);
    seed.scopes([fx.scope.clone()]);
    seed.try_insert(
        "i",
        insert("users").row(doc().set("k", "6b").expect("doc")),
        fx.dict.as_ref(),
    )
    .expect("insert");
    fx.db
        .execute_as(Actor::System, "test_db", &seed.build())
        .await
        .expect("seed");

    let by = |field| {
        Query::with_repo("main", "users")
            .where_(eq(fx.dict.as_ref(), "k", event(field)).expect("filter"))
            .build()
            .expect("query")
    };
    let mut batch = Batch::new();
    batch.id(2);
    batch.query("hit", by(ReactiveEventField::Key));
    batch.query("miss", by(ReactiveEventField::Table));
    let taken = batch.query(
        "taken",
        Query::with_repo("main", "users").build().expect("query"),
    );
    let skipped = batch.query(
        "skipped",
        Query::with_repo("main", "users").build().expect("query"),
    );
    batch.when(&taken, value_eq(event(ReactiveEventField::Op), lit("put")));
    batch.when(
        &skipped,
        value_eq(event(ReactiveEventField::Op), lit("delete")),
    );
    batch.return_all();

    let response = deliver(&fx, &delivered(batch), &change(ChangeOp::Put, b"k"), 1).await;
    assert_eq!(response.results[&OpSlot(0)].records.len(), 1);
    assert!(response.results[&OpSlot(1)].records.is_empty());
    assert!(!response.results[&OpSlot(2)].skipped);
    assert!(response.results[&OpSlot(3)].skipped);
}

#[tokio::test]
async fn bind_loops_and_nested_bodies_see_the_event() {
    let fx = fixture().await;
    let write = |field: &str, value: FilterValue| {
        let mut batch = Batch::new();
        batch.id(2);
        batch
            .try_insert(
                "i",
                insert("log").row(doc().set(field, value).expect("doc")),
                fx.dict.as_ref(),
            )
            .expect("insert");
        batch.build()
    };

    let mut batch = Batch::new();
    batch.id(1);
    // Loop list.
    batch.for_each(
        "loop",
        vec![
            event(ReactiveEventField::Table),
            func("strings/upper", [event(ReactiveEventField::Op)]),
        ],
        0,
        write("t", param(0)),
    );
    // Bind of a nested sub-batch.
    let mut bind = new_map();
    bind.insert(BindingSlot(0), event(ReactiveEventField::CommitVersion));
    batch.sub_batch("bound", write("v", param(0)), bind);
    // A nested body and a loop body read the event directly.
    batch.sub_batch_no_bind("nested", write("k", event(ReactiveEventField::Key)));
    batch.for_each(
        "body",
        vec![lit(1_i64)],
        0,
        write("o", event(ReactiveEventField::Op)),
    );

    deliver(&fx, &delivered(batch), &change(ChangeOp::Put, b"k"), 5).await;

    let rows = log_rows(&fx).await;
    let expected = [
        vec![text("users"), None, None, None],
        vec![text("PUT"), None, None, None],
        vec![None, None, None, Some(DVal::Int(5))],
        vec![None, None, text("6b"), None],
        vec![None, text("put"), None, None],
    ];
    assert_eq!(rows.len(), expected.len(), "{rows:?}");
    for row in expected {
        assert!(rows.contains(&row), "missing {row:?} in {rows:?}");
    }
}

/// The event in `bind` of the delivery itself, the pre-numeric form.
#[tokio::test]
async fn the_bind_of_the_delivery_carries_the_event() {
    let fx = fixture().await;
    let mut batch = Batch::new();
    batch.id(1);
    batch
        .try_insert(
            "i",
            insert("log").row(doc().set("k", param(0)).expect("doc")),
            fx.dict.as_ref(),
        )
        .expect("insert");
    let mut sub_batch = delivered(batch);
    sub_batch
        .bind
        .insert(BindingSlot(0), event(ReactiveEventField::Key));

    deliver(&fx, &sub_batch, &change(ChangeOp::Put, b"k"), 1).await;

    assert_eq!(
        log_rows(&fx).await,
        vec![vec![None, None, text("6b"), None]]
    );
}

#[tokio::test]
async fn call_parameters_get_the_event() {
    let fx = fixture().await;
    let module = wat::parse_str(
        r#"
        (module
            (memory (export "memory") 1)
            (func (export "shamir_alloc") (param i32) (result i32) i32.const 0)
            (func (export "shamir_call") (param i32 i32) (result i64) i64.const 0))
        "#,
    )
    .expect("wat");
    fx.db
        .create_function_from_wasm_as("echo", &module, false, Actor::System)
        .await
        .expect("catalogue function");
    fx.db
        .register_fn("echo", true, |_ctx, _batch, params| {
            let args = params.get("args").cloned();
            async move { args }
        })
        .expect("register echo");
    let call = CallOp::new(
        "echo",
        [
            event(ReactiveEventField::Table),
            event(ReactiveEventField::Op),
            event(ReactiveEventField::Key),
            event(ReactiveEventField::CommitVersion),
            func("strings/upper", [event(ReactiveEventField::Table)]),
        ],
    );

    let out = execute_reactive_call(
        &fx.db,
        "test_db",
        "main",
        &Actor::System,
        &call,
        &change(ChangeOp::Delete, b"k"),
        3,
        &BatchLimits::default(),
    )
    .await
    .expect("delivery encodes");
    let SubscriptionData::ReactiveSuccess(response) =
        decode_subscription_data(&out).expect("decode")
    else {
        panic!("the call delivery failed");
    };
    let value = response.results[&OpSlot(0)]
        .value
        .clone()
        .expect("call value")
        .resolve(QueryResultValueKind::Call)
        .expect("call kind");
    assert_eq!(
        value,
        QueryResultValue::Call(DVal::Array(vec![
            DVal::String("users".to_string()),
            DVal::String("delete".to_string()),
            DVal::String("6b".to_string()),
            DVal::Int(3),
            DVal::String("USERS".to_string()),
        ]))
    );
}
