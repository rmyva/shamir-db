//! Generated data, by the generator of the reply tests: numeric -> named ->
//! numeric, and the same builder with the names of a server and without one.

use std::rc::Rc;

use shamir_query_builder::batch::offline::{BodyNames, EntryNames};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::{DictError, FieldResolver};
use shamir_query_builder::filter;
use shamir_query_builder::write::{doc, update, Update};
use shamir_query_builder::Query;
use shamir_query_types::batch::{BatchOp, BatchRequest, QueryEntry};
use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::{FieldId, OpSlot, QueryRecord, QueryResult, ReadQuery, ScopeTable};
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::wire::preflight::decode_db_response;
use shamir_query_types::wire::DbRequest;
use shamir_query_types::write::{DVal, UpdateOp};
use shamir_query_types::TableRef;

use super::support::Fixed;
use crate::request::Raising;
use crate::tables::tables;
use crate::tests::cases::{hex, names_for, request_of, MAIN_NAMES};
use crate::tests::replies::{batch_with, rendered, value, Numbers};
use crate::{
    parse, to_named_request, Confirm, NamedReply, OfflineNames, OfflineRequest, QueryValue,
};

const ROUNDS: usize = 2_000;

/// The one operation of a batch on the fixed dictionary of `main`.
fn numeric(op: BatchOp) -> Vec<u8> {
    let entry = QueryEntry {
        op,
        return_result: true,
        after: Vec::new(),
        when: None,
        abort_on_skip: false,
    };
    let batch = BatchRequest::default()
        .with_id(1)
        .with_query(OpSlot(0), entry)
        .with_scopes(vec![MAIN_NAMES.scope()]);
    wire_encode(&execute(batch)).unwrap()
}

fn execute(batch: BatchRequest) -> DbRequest {
    DbRequest::Execute {
        query_version: 5,
        db: "app".to_owned(),
        batch,
    }
}

fn assert_becomes(text: &str, bytes: &[u8]) {
    let request = parse(text.as_bytes()).unwrap_or_else(|error| panic!("{error}\n{text}"));
    let encoded = request.encode(&names_for(request.wanted()));
    let encoded = encoded.unwrap_or_else(|error| panic!("{error}\n{text}"));
    assert_eq!(hex(&encoded), hex(bytes), "{text}");
}

fn assert_comes_back(op: BatchOp) {
    let bytes = numeric(op);
    let names = EntryNames {
        body: Some(BodyNames {
            name: None,
            entries: vec![EntryNames {
                alias: "a".to_owned(),
                ..EntryNames::default()
            }],
        }),
        ..EntryNames::default()
    };
    let raising = Raising::new(tables().unwrap(), &Fixed, Confirm::No);
    let text = raising.request(&bytes, &names);
    let text = text.unwrap_or_else(|error| panic!("{error}\n{}", hex(&bytes)));
    assert_becomes(&String::from_utf8(text).unwrap(), &bytes);
}

/// Any value a record can hold; a change takes every field name.
#[test]
fn stored_values_come_back() {
    let numbers = &mut Numbers(2811);
    for _ in 0..ROUNDS {
        let set = [(MAIN_NAMES.field("body"), value(numbers, 4))];
        assert_comes_back(BatchOp::Update(UpdateOp {
            update: TableRef::new("users"),
            where_clause: None,
            set: DVal::Map(set.into_iter().collect()),
            select: None,
            expected_version: None,
        }));
    }
}

/// `value` as a filter can hold it.
fn literal(value: DVal) -> FilterValue {
    match value {
        DVal::Bool(value) => value.into(),
        DVal::Int(value) => value.into(),
        DVal::Uint(value) => value.to_string().into(),
        DVal::Float(value) => value.into(),
        DVal::String(value) => value.into(),
        DVal::Binary(value) => FilterValue::Binary(value),
        DVal::Array(items) => FilterValue::Array(items.into_iter().map(literal).collect()),
        _ => FilterValue::Null,
    }
}

#[test]
fn compared_values_come_back() {
    let numbers = &mut Numbers(1128);
    for _ in 0..ROUNDS {
        let value = literal(value(numbers, 4));
        let filter = filter::ne(&MAIN_NAMES, "body", value).unwrap();
        assert_comes_back(BatchOp::Read(ReadQuery::new("users").filter(filter)));
    }
}

/// The numbers of a vector have 32 bits, and JSON writes them with fewer digits
/// than as 64-bit ones.
#[test]
fn vectors_come_back() {
    let numbers = &mut Numbers(1218);
    for _ in 0..ROUNDS {
        let mut vector = vec![0.0, -0.0, 0.1, 1.0, 1_152_921_504_606_846_976.0, f32::MAX];
        let random = (0..8).map(|_| f32::from_bits(numbers.below(1 << 32) as u32));
        vector.extend(random.filter(|number| number.is_finite()));
        let near = filter::vector_similarity(&MAIN_NAMES, "body", vector, 5).unwrap();
        assert_comes_back(BatchOp::Read(ReadQuery::new("users").filter(near)));
    }
}

/// `value` with names in the place of ids.
fn by_name(value: &DVal) -> QueryValue {
    match value {
        DVal::Bool(value) => (*value).into(),
        DVal::Int(value) => (*value).into(),
        DVal::Uint(value) => (*value).into(),
        DVal::Float(value) => (*value).into(),
        DVal::String(value) => value.as_str().into(),
        DVal::Binary(value) => QueryValue::Bin(value.clone()),
        DVal::Array(items) => QueryValue::List(items.iter().map(by_name).collect()),
        DVal::Map(fields) => {
            let name = |id: u64| MAIN_NAMES.name(id).unwrap().to_owned();
            let fields = fields.iter();
            let fields = fields.map(|(id, value)| (name(id.get()), by_name(value)));
            QueryValue::Map(fields.collect())
        }
        _ => QueryValue::Null,
    }
}

/// The fixed names with the declaration of a server's dictionary.
struct Declared;

impl FieldResolver for Declared {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        FieldResolver::field(&MAIN_NAMES, name)
    }

    fn scope_tables(&self) -> Vec<ScopeTable> {
        vec![MAIN_NAMES.scope()]
    }
}

/// One function builds for both: what it makes with a server's dictionary is what
/// the server makes of the named form.
#[test]
fn one_builder_makes_one_request_on_both_ways() {
    let change = |scope: Rc<dyn FieldResolver>, value: QueryValue| -> Update {
        let of_age = filter::eq(&scope, "age", 37).unwrap();
        let change = update("users").where_(of_age).scoped(scope);
        change.set(doc().set_literal("body", value))
    };
    let names = OfflineNames::new();
    let numbers = &mut Numbers(1182);
    for _ in 0..200 {
        let value = by_name(&value(numbers, 4));
        let mut batch = Batch::new();
        let change_by_id = change(Rc::new(Declared), value.clone());
        batch.id(1).try_update("a", change_by_id).unwrap();
        let bytes = wire_encode(&execute(batch.try_build().unwrap())).unwrap();

        let mut batch = names.batch();
        let change_by_name = change(names.repo("main"), value);
        batch.id(1).try_update("a", change_by_name).unwrap();
        let request = OfflineRequest::execute("app", batch).unwrap();
        let text = to_named_request(request, Confirm::No).unwrap();
        assert_becomes(&text, &bytes);
    }
}

/// A record the server gives has the values it was written with.
#[test]
fn read_values_are_exact() {
    let read = request_of(r#"{"a": {"from": "users"}}"#);
    let numbers = &mut Numbers(2182);
    for _ in 0..ROUNDS {
        let value = value(numbers, 4);
        let expected = by_name(&value);
        let row = [(MAIN_NAMES.field("body"), value)];
        let row = QueryRecord::Full(DVal::Map(row.into_iter().collect()), None);
        let reply = batch_with(QueryResult::records_only(vec![row]));
        let text = rendered(&read, &reply).unwrap();
        let reply = NamedReply::parse(&text).unwrap_or_else(|error| panic!("{error}\n{text}"));
        let given = &reply.result("a").unwrap().records()[0];
        // The words of `Debug` tell `-0` from 0 and a float from an integer.
        let given = format!("{:?}", given.get("body").unwrap());
        assert_eq!(given, format!("{expected:?}"), "{text}");
    }
}

/// The named request from the Rust builder parses and encodes as the same
/// request made by the connected Rust builder, across reads and updates.
#[test]
fn randomized_builder_requests_return_as_the_same_request() {
    let offline = OfflineNames::new();
    let numbers = &mut Numbers(2802);

    for round in 0..200 {
        let text_and_bytes = if round % 2 == 0 {
            let body = by_name(&value(numbers, 4));
            let mut named_batch = offline.batch();
            named_batch.id(1);
            let change = update("users")
                .scoped(offline.repo("main"))
                .set(doc().set_literal("body", body.clone()));
            named_batch.try_update("a", change).unwrap();
            let request = OfflineRequest::execute("app", named_batch).unwrap();
            let text = to_named_request(request, Confirm::No).unwrap();

            let mut numeric_batch = Batch::new();
            numeric_batch.id(1);
            let change = update("users")
                .scoped(Rc::new(Declared))
                .set(doc().set_literal("body", body));
            numeric_batch.try_update("a", change).unwrap();
            let bytes = wire_encode(&execute(numeric_batch.try_build().unwrap())).unwrap();
            (text, bytes)
        } else {
            let age = numbers.below(120) as i64;
            let mut named_batch = offline.batch();
            named_batch.id(1);
            let condition = filter::eq(&offline.repo("main"), "age", age).unwrap();
            let query = Query::from("users")
                .with_scope(offline.repo("main"))
                .where_(condition);
            named_batch.try_query("a", query).unwrap();
            let request = OfflineRequest::execute("app", named_batch).unwrap();
            let text = to_named_request(request, Confirm::No).unwrap();

            let mut numeric_batch = Batch::new();
            numeric_batch.id(1);
            let condition = filter::eq(&Declared, "age", age).unwrap();
            let query = Query::from("users")
                .with_scope(Rc::new(Declared))
                .where_(condition);
            numeric_batch.try_query("a", query).unwrap();
            let bytes = wire_encode(&execute(numeric_batch.try_build().unwrap())).unwrap();
            (text, bytes)
        };
        assert_becomes(&text_and_bytes.0, &text_and_bytes.1);
    }
}

/// Valid server replies render to the named form without losing supported data.
#[test]
fn valid_server_replies_return_as_equal_named_values() {
    let read = request_of(r#"{"a": {"from": "users"}}"#);
    let numbers = &mut Numbers(2803);
    for _ in 0..ROUNDS {
        let count = 1 + numbers.below(3);
        let mut expected = Vec::with_capacity(count);
        let mut rows = Vec::with_capacity(count);
        for _ in 0..count {
            let stored = value(numbers, 4);
            expected.push(by_name(&stored));
            rows.push(QueryRecord::Full(
                DVal::Map([(MAIN_NAMES.field("body"), stored)].into_iter().collect()),
                None,
            ));
        }
        let reply_bytes = batch_with(QueryResult::records_only(rows));
        decode_db_response(&reply_bytes).expect("the server reply decoder accepts this reply");
        let text = rendered(&read, &reply_bytes).unwrap();
        let reply = NamedReply::parse(&text).unwrap_or_else(|error| panic!("{error}\n{text}"));
        let expected_records = expected
            .iter()
            .cloned()
            .map(|body| QueryValue::Map([("body".to_owned(), body)].into_iter().collect()))
            .collect();
        let expected_response = QueryValue::Map(
            [
                ("id".to_owned(), QueryValue::Int(1)),
                (
                    "results".to_owned(),
                    QueryValue::Map(
                        [(
                            "a".to_owned(),
                            QueryValue::Map(
                                [("records".to_owned(), QueryValue::List(expected_records))]
                                    .into_iter()
                                    .collect(),
                            ),
                        )]
                        .into_iter()
                        .collect(),
                    ),
                ),
                (
                    "execution_plan".to_owned(),
                    QueryValue::List(vec![QueryValue::List(vec![QueryValue::from("a")])]),
                ),
                ("execution_time_us".to_owned(), QueryValue::Int(5)),
            ]
            .into_iter()
            .collect(),
        );
        let expected_reply = QueryValue::Map(
            [
                ("kind".to_owned(), QueryValue::from("batch")),
                ("response".to_owned(), expected_response),
            ]
            .into_iter()
            .collect(),
        );
        assert_eq!(reply.test_value(), &expected_reply, "{text}");
        assert_eq!(reply.kind(), "batch", "{text}");
        let response = reply.get("response").unwrap();
        assert_eq!(
            response.get("id").and_then(QueryValue::as_u64),
            Some(1),
            "{text}"
        );
        assert_eq!(
            response
                .get("execution_time_us")
                .and_then(QueryValue::as_u64),
            Some(5),
            "{text}"
        );
        assert_eq!(
            response.get("execution_plan"),
            Some(&QueryValue::List(vec![QueryValue::List(vec![
                QueryValue::from("a")
            ])])),
            "{text}"
        );
        let records = reply.result("a").unwrap().records();
        assert_eq!(records.len(), expected.len(), "{text}");
        for (record, expected) in records.iter().zip(&expected) {
            let given = format!("{:?}", record.get("body").unwrap());
            assert_eq!(given, format!("{expected:?}"), "{text}");
        }
    }
}
