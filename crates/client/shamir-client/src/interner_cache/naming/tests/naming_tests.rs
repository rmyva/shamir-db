//! Naming of replies: projections, aliases, aggregates, group keys, nested
//! bodies and call values.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use shamir_collections::{new_map, TMap};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::{DictError, FieldResolver};
use shamir_query_builder::query::Query;
use shamir_query_builder::select;
use shamir_query_types::batch::BatchResponse;
use shamir_query_types::read::query_result::{QueryResultValue, QueryResultValueKind};
use shamir_query_types::read::{FieldId, OpSlot, OutputSlot, QueryRecord, QueryResult, ReadQuery};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::write::DVal;
use shamir_types::mpack;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;
use tokio::io::duplex;

use crate::client::LifecycleHooks;
use crate::error::ClientError;
use crate::interner_cache::naming::{Absent, Declared, NamePlan};
use crate::Client;

const FIELDS: [(&str, u64); 3] = [("name", 1), ("age", 2), ("city", 3)];

/// Fixed dictionary that records declared labels like the SDK's scope.
#[derive(Default)]
struct Recording(RefCell<Vec<Declared>>);

impl FieldResolver for Recording {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        FIELDS
            .iter()
            .find(|(known, _)| *known == name)
            .and_then(|(_, id)| FieldId::new(*id))
            .ok_or_else(|| DictError::UnknownField(name.to_owned()))
    }

    fn declare_labels(&self, query: &ReadQuery, labels: &[Option<String>]) {
        self.0.borrow_mut().push((query.clone(), labels.to_vec()));
    }
}

fn client() -> Client {
    let (reader, _) = duplex(1024);
    let (writer, _) = duplex(1024);
    let client = Client::for_test(reader, writer, LifecycleHooks::default());
    let map = client.interner_cache().get_or_create("db", "main");
    for (name, id) in FIELDS {
        map.insert_entry(name, id);
    }
    client
}

fn id(field: u64) -> FieldId {
    FieldId::new(field).expect("nonzero")
}

fn name_row(name: &str) -> QueryRecord {
    let mut map = TMap::default();
    map.insert(id(1), DVal::String(name.to_owned()));
    QueryRecord::Full(DVal::Map(map), None)
}

fn columns(values: Vec<DVal>, record_id: Option<RecordId>) -> QueryRecord {
    let mut slots = TMap::default();
    for (slot, value) in values.into_iter().enumerate() {
        slots.insert(OutputSlot(slot as u64), value);
    }
    QueryRecord::Projection(slots, record_id)
}

fn with_value(value: QueryResultValue) -> QueryResult {
    QueryResult::default().set_value(Some(value))
}

fn name(
    client: &Client,
    plan: &NamePlan,
    results: &TMap<OpSlot, QueryResult>,
) -> Result<TMap<OpSlot, QueryResult>, ClientError> {
    let absent = Absent::default();
    let repos = ["main".to_owned()];
    let naming = client.naming("db", &repos, &[], &absent);
    naming.results(plan, results)
}

fn row(result: &QueryResult) -> QueryValue {
    let [QueryRecord::Direct(value)] = result.records.as_slice() else {
        panic!("expected one named row, got {:?}", result.records);
    };
    value.clone()
}

#[tokio::test]
async fn projected_columns_take_declared_and_default_labels() {
    let scope = Rc::new(Recording::default());
    let items = [
        select::named("who", "name"),
        select::unnamed(select::count_all(0)),
        select::unnamed(select::sum(scope.as_ref(), "age", 0).expect("known field")),
    ];
    let query = Query::from("users")
        .with_scope(scope.clone())
        .select(items)
        .group_by("city");
    let mut batch = Batch::new();
    batch.try_query("q", query).expect("query builds");
    let plan = NamePlan::of(&batch.build(), &scope.0.borrow()).expect("plan");

    let mut results = new_map();
    let record_id = RecordId([7; 16]);
    let record = columns(
        vec![
            DVal::String("Ann".into()),
            DVal::Int(2),
            DVal::Int(82),
            DVal::String("Riga".into()),
        ],
        Some(record_id),
    );
    results.insert(OpSlot(0), QueryResult::records_only(vec![record]));

    let named = name(&client(), &plan, &results).expect("named");
    let mut expected = new_map();
    expected.insert("_id".to_owned(), QueryValue::Str(record_id.to_string()));
    expected.insert("who".to_owned(), QueryValue::Str("Ann".into()));
    expected.insert("count".to_owned(), QueryValue::Int(2));
    expected.insert("sum_age".to_owned(), QueryValue::Int(82));
    expected.insert("city".to_owned(), QueryValue::Str("Riga".into()));
    assert_eq!(row(&named[&OpSlot(0)]), QueryValue::Map(expected));
}

#[tokio::test]
async fn nested_batch_and_loop_rows_are_named() {
    let mut body = Batch::new();
    body.query("inner", Query::from("users").unwrap_build());
    let mut batch = Batch::new();
    batch.sub_batch_no_bind("sub", body.build());
    batch.for_each("each", vec![1_i64, 2], 0, body.build());
    let plan = NamePlan::of(&batch.build(), &[]).expect("plan");

    let child =
        |name: &str| BTreeMap::from([(OpSlot(0), QueryResult::records_only(vec![name_row(name)]))]);
    let mut results = new_map();
    results.insert(
        OpSlot(0),
        with_value(QueryResultValue::SubBatch(child("Ann"))),
    );
    let iterations = vec![child("Bob"), child("Cid")];
    results.insert(OpSlot(1), with_value(QueryResultValue::Loop(iterations)));
    // The client sees these values as they come off the wire: unresolved.
    let response = BatchResponse::default()
        .with_id(0)
        .with_results(results)
        .with_execution_plan(Vec::new())
        .with_edge_provenance(new_map())
        .with_execution_time_us(0)
        .with_transaction(None)
        .with_interner_delta(new_map());
    let bytes = wire_encode(&response).expect("encode");
    let response: BatchResponse = wire_decode(&bytes).expect("decode");

    let mut named = name(&client(), &plan, &response.results).expect("named");

    let sub = named.swap_remove(&OpSlot(0)).and_then(|r| r.value);
    let Ok(QueryResultValue::SubBatch(children)) = sub
        .expect("sub value")
        .resolve(QueryResultValueKind::SubBatch)
    else {
        panic!("expected a sub-batch value");
    };
    assert_eq!(row(&children[&OpSlot(0)]), mpack!({ "name": "Ann" }));

    let each = named.swap_remove(&OpSlot(1)).and_then(|r| r.value);
    let Ok(QueryResultValue::Loop(iterations)) = each
        .expect("loop value")
        .resolve(QueryResultValueKind::Loop)
    else {
        panic!("expected a loop value");
    };
    assert_eq!(row(&iterations[0][&OpSlot(0)]), mpack!({ "name": "Bob" }));
    assert_eq!(row(&iterations[1][&OpSlot(0)]), mpack!({ "name": "Cid" }));
}

#[tokio::test]
async fn a_call_value_arrives_as_a_named_row() {
    let mut batch = Batch::new();
    batch.call("c", "who", Vec::<i64>::new());
    let plan = NamePlan::of(&batch.build(), &[]).expect("plan");
    let mut map = TMap::default();
    map.insert(id(1), DVal::String("Ann".into()));
    let mut results = new_map();
    results.insert(
        OpSlot(0),
        with_value(QueryResultValue::Call(DVal::Map(map))),
    );

    let named = name(&client(), &plan, &results).expect("named");

    assert_eq!(row(&named[&OpSlot(0)]), mpack!({ "name": "Ann" }));
    assert!(named[&OpSlot(0)].value.is_none());
}

#[test]
fn one_query_with_two_label_sets_is_refused() {
    let scope = Rc::new(Recording::default());
    let mut batch = Batch::new();
    for (alias, label) in [("a", "who"), ("b", "person")] {
        let query = Query::from("users")
            .with_scope(scope.clone())
            .select([select::named(label, "name")]);
        batch.try_query(alias, query).expect("query builds");
    }
    let refused = NamePlan::of(&batch.build(), &scope.0.borrow());
    assert!(
        matches!(&refused, Err(ClientError::Protocol(m)) if m.contains("different output labels")),
        "{refused:?}"
    );
}

#[tokio::test]
async fn two_columns_of_one_name_are_refused() {
    let scope = Rc::new(Recording::default());
    let query = Query::from("users")
        .with_scope(scope.clone())
        .select([select::unnamed("name"), select::named("name", "city")]);
    let mut batch = Batch::new();
    batch.try_query("q", query).expect("query builds");
    let plan = NamePlan::of(&batch.build(), &scope.0.borrow()).expect("plan");
    let absent = Absent::default();
    let repos = ["main".to_owned()];

    let refused = client()
        .naming("db", &repos, &[], &absent)
        .check_labels(&plan);

    assert!(
        matches!(&refused, Err(ClientError::Protocol(m)) if m.contains("duplicate output label")),
        "{refused:?}"
    );
}
