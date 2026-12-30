//! Results that are no list of rows: nested bodies, loops and function calls.

use std::collections::BTreeMap;

use serde_json::Value;
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::{FieldId, OpSlot, OutputSlot, QueryRecord, QueryResult};
use shamir_query_types::write::DVal;

use crate::tests::cases::{request_of, vector_hex, MAIN_NAMES, SECOND_NAMES};
use crate::tests::replies::support::{batch_with, named, object, unhex};
use crate::NamedErrorKind;

/// The result of the operation `a`.
fn result(request: &str, result: QueryResult) -> Value {
    let mut named = named(request, &batch_with(result)).unwrap();
    named["response"]["results"]["a"].take()
}

/// A result without records is what a function call or a nested body gives.
fn value(value: QueryResultValue) -> QueryResult {
    QueryResult::with_value(value)
}

fn slots<const N: usize>(results: [(u64, QueryResult); N]) -> BTreeMap<OpSlot, QueryResult> {
    let results = results.map(|(slot, result)| (OpSlot(slot), result));
    results.into_iter().collect()
}

fn full(field: FieldId, value: DVal) -> QueryResult {
    let row = DVal::Map([(field, value)].into_iter().collect());
    QueryResult::records_only(vec![QueryRecord::Full(row, None)])
}

/// Each nested body has its own aliases, labels and repositories.
#[test]
fn a_batch_in_a_batch() {
    let request = request_of(
        r#"{
            "a": {
                "batch": {
                    "id": 2,
                    "queries": {
                        "people": {"from": "users"},
                        "sums": {
                            "from": "users",
                            "select": {"items": [{"type": "count_all", "alias": "n"}]}
                        },
                        "deeper": {
                            "batch": {
                                "id": 3,
                                "queries": {
                                    "far": {"from": ["second", "users"]}
                                }
                            }
                        }
                    }
                }
            }
        }"#,
    );
    let sums = QueryRecord::Projection([(OutputSlot(0), DVal::Int(4))].into_iter().collect(), None);
    let far = value(QueryResultValue::SubBatch(slots([(
        0,
        full(SECOND_NAMES.field("age"), DVal::Int(5)),
    )])));
    let nested = QueryResultValue::SubBatch(slots([
        (0, full(MAIN_NAMES.field("name"), DVal::Null)),
        (1, QueryResult::records_only(vec![sums])),
        (2, far),
    ]));
    let named = result(&request, value(nested));
    let expected = r#"{
        "records": [],
        "value": {
            "people": {"records": [{"name": null}]},
            "sums": {"records": [{"n": 4}]},
            "deeper": {
                "records": [],
                "value": {
                    "far": {"records": [{"age": 5}]}
                }
            }
        }
    }"#;
    assert_eq!(named, object(expected), "{named:#}");
}

#[test]
fn a_loop() {
    let request = request_of(
        r#"{
            "a": {
                "over": [1, 2],
                "bind_row": "row",
                "for_each": {
                    "id": 1,
                    "queries": {
                        "add": {
                            "insert_into": "users",
                            "values": [{"age": {"$param": "row"}}]
                        }
                    }
                }
            }
        }"#,
    );
    let turns = QueryResultValue::Loop(vec![
        slots([(0, full(MAIN_NAMES.field("age"), DVal::Int(1)))]),
        slots([]),
    ]);
    let named = result(&request, value(turns));
    let expected = r#"{
        "records": [],
        "value": [
            {"add": {"records": [{"age": 1}]}},
            {}
        ]
    }"#;
    assert_eq!(named, object(expected), "{named:#}");
}

/// What a function returned belongs to the repository it was called in; a field
/// as a value names its own.
#[test]
fn the_value_of_a_call() {
    let request = request_of(
        r#"{
            "a": {"call": "report", "params": [], "repo": "second"},
            "b": {"from": "users"}
        }"#,
    );
    let key = [(SECOND_NAMES.field("total"), DVal::Array(vec![DVal::Null]))];
    let returned = DVal::Array(vec![
        DVal::Map(key.into_iter().collect()),
        DVal::ReflectiveKey {
            scope: 0,
            field: SECOND_NAMES.field("city"),
        },
        DVal::ReflectiveKey {
            scope: 1,
            field: MAIN_NAMES.field("zip"),
        },
    ]);
    let named = result(&request, value(QueryResultValue::Call(returned)));
    let expected = r#"{
        "records": [],
        "value": [{"total": [null]}, "city", "zip"]
    }"#;
    assert_eq!(named, object(expected), "{named:#}");
}

#[test]
fn a_field_of_an_unknown_scope() {
    let request = request_of(r#"{"a": {"call": "report", "params": []}}"#);
    let returned = DVal::ReflectiveKey {
        scope: 5,
        field: MAIN_NAMES.field("zip"),
    };
    let reply = batch_with(value(QueryResultValue::Call(returned)));
    let error = named(&request, &reply).unwrap_err();
    assert_eq!(error.kind, NamedErrorKind::Shape, "{error}");
    assert_eq!(error.path, "$.response.results.a.value", "{error}");
    assert!(error.message.contains("the scope 5"), "{error}");
}

/// The shared vector of a result: a reflective key of scope 300.
#[test]
fn the_shared_vector_of_a_result() {
    // {3: {0: {0: 1, 1: {0: result}, 2: [[0]], 4: 5}}}
    let result = vector_hex("queryresult-reflective-key");
    let reply = unhex(&format!("81038100840001018100{result}029191000405"));
    let request = request_of(r#"{"a": {"call": "report", "params": []}}"#);
    let error = named(&request, &reply).unwrap_err();
    assert_eq!(error.path, "$.response.results.a.value", "{error}");
    assert!(error.message.contains("the scope 300"), "{error}");
}
