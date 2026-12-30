//! Rows in names: whole records by the dictionary, projections by the labels
//! of the request.

use serde_json::Value;
use shamir_query_types::read::{OutputSlot, QueryRecord, QueryResult};
use shamir_query_types::write::DVal;
use shamir_types::types::record_id::RecordId;

use crate::tests::cases::{
    names_for, request_of, vector_hex, Dictionary, MAIN_NAMES, SECOND_NAMES,
};
use crate::tests::replies::support::{
    batch_with, batch_with_record, named, object, rendered, unhex,
};
use crate::{parse, render, wanted_ids, IdNames, Ids, NamedErrorKind};

const ID: &str = "8C2kCzsB2fJy9MiZos1mS";

fn id() -> Option<RecordId> {
    Some(ID.parse().unwrap())
}

fn string(text: &str) -> DVal {
    DVal::String(text.to_owned())
}

/// A record of `dictionary`, keyed by its field ids.
fn record<const N: usize>(dictionary: Dictionary, fields: [(&str, DVal); N]) -> DVal {
    let fields = fields.map(|(name, value)| (dictionary.field(name), value));
    DVal::Map(fields.into_iter().collect())
}

fn columns<const N: usize>(values: [(u64, DVal); N], id: Option<RecordId>) -> QueryRecord {
    let values = values.map(|(slot, value)| (OutputSlot(slot), value));
    QueryRecord::Projection(values.into_iter().collect(), id)
}

/// The rows of the read `entry`.
fn rows(entry: &str, records: Vec<QueryRecord>) -> Value {
    let reply = batch_with(QueryResult::records_only(records));
    let mut named = named(&request_of(&format!("{{\"a\": {entry}}}")), &reply).unwrap();
    named["response"]["results"]["a"]["records"].take()
}

#[track_caller]
fn refused(entry: &str, record: QueryRecord, expected: &str) {
    let reply = batch_with(QueryResult::records_only(vec![record]));
    let error = named(&request_of(&format!("{{\"a\": {entry}}}")), &reply).unwrap_err();
    assert_eq!(error.kind, NamedErrorKind::Shape, "{error}");
    assert_eq!(error.path, "$.response.results.a.records[0]", "{error}");
    assert!(error.message.contains(expected), "{error}");
}

#[test]
fn whole_records() {
    let address = record(
        MAIN_NAMES,
        [("city", string("Bonn")), ("zip", DVal::Int(53))],
    );
    let first = record(
        MAIN_NAMES,
        [
            ("name", string("ann")),
            ("age", DVal::Null),
            ("address", address),
            ("tags", DVal::Array(vec![string("a"), DVal::Bool(true)])),
        ],
    );
    let rows = rows(
        r#"{"from": "users"}"#,
        vec![
            QueryRecord::Full(first, id()),
            QueryRecord::Full(record(MAIN_NAMES, [("name", string("bo"))]), None),
            QueryRecord::Full(record(MAIN_NAMES, []), None),
        ],
    );
    let expected = r#"[
        {
            "_id": "8C2kCzsB2fJy9MiZos1mS",
            "name": "ann",
            "age": null,
            "address": {"city": "Bonn", "zip": 53},
            "tags": ["a", true]
        },
        {"name": "bo"},
        {}
    ]"#;
    assert_eq!(rows, object(expected), "{rows:#}");
}

/// The same number is another field in another repository.
#[test]
fn records_of_the_second_repository() {
    let row = record(SECOND_NAMES, [("total", DVal::Float(1.5))]);
    let rows = rows(
        r#"{"from": ["second", "orders"]}"#,
        vec![QueryRecord::Full(row, None)],
    );
    assert_eq!(rows, object(r#"[{"total": 1.5}]"#), "{rows:#}");
}

#[test]
fn columns_by_their_labels() {
    let entry = r#"{
        "from": "users",
        "select": {
            "items": [
                {"type": "field", "path": ["address", "city"]},
                {"type": "field", "path": ["name"], "alias": "who"},
                {"type": "count_all"},
                {"type": "aggregate", "func": "sum", "field": ["total"]}
            ]
        },
        "group_by": {
            "fields": [["name"], ["address", "zip"]]
        }
    }"#;
    let row = columns(
        [
            (0, string("Bonn")),
            (1, record(MAIN_NAMES, [("name", string("ann"))])),
            (2, DVal::Int(3)),
            (3, DVal::Float(2.5)),
            (4, DVal::Int(53)),
        ],
        id(),
    );
    let rows = rows(entry, vec![row, columns([(2, DVal::Int(0))], None)]);
    let expected = r#"[
        {
            "_id": "8C2kCzsB2fJy9MiZos1mS",
            "city": "Bonn",
            "who": {"name": "ann"},
            "count": 3,
            "sum_total": 2.5,
            "zip": 53
        },
        {"count": 0}
    ]"#;
    assert_eq!(rows, object(expected), "{rows:#}");
}

/// A grouping key hides the column of its name, and a column of that label the
/// record id, as in the objects the TypeScript client gives.
#[test]
fn of_two_columns_with_one_label_the_last_is_given() {
    let entry = r#"{
        "from": "users",
        "select": {
            "items": [
                {"type": "count_all", "alias": "city"},
                {"type": "field", "path": ["name"], "alias": "_id"}
            ]
        },
        "group_by": {
            "fields": [["address", "city"]]
        }
    }"#;
    let row = columns(
        [(0, DVal::Int(3)), (1, string("ann")), (2, string("Bonn"))],
        id(),
    );
    let rows = rows(entry, vec![row]);
    let expected = r#"[{"_id": "ann", "city": "Bonn"}]"#;
    assert_eq!(rows, object(expected), "{rows:#}");
}

#[test]
fn columns_the_request_does_not_have() {
    let entry = r#"{
        "from": "users",
        "select": {"items": [{"type": "count_all"}]}
    }"#;
    let row = || columns([(1, DVal::Int(3))], None);
    refused(entry, row(), "unknown output slot 1");
    refused(r#"{"from": "users"}"#, row(), "output columns");
}

/// Data whose keys look like a tag or an expression is put into `$map`: the
/// request half would take it for something else.
#[test]
fn keys_that_look_like_a_tag() {
    let rows = rows(
        r#"{
            "from": "users",
            "select": {
                "items": [
                    {"type": "field", "path": ["body"]},
                    {"type": "field", "path": ["tags"], "alias": "$bin"}
                ]
            }
        }"#,
        vec![
            columns(
                [
                    (0, record(MAIN_NAMES, [("$i64", string("5"))])),
                    (1, DVal::Null),
                ],
                None,
            ),
            columns([(1, DVal::Null)], None),
            columns([(1, DVal::Null)], id()),
            columns(
                [(
                    0,
                    record(MAIN_NAMES, [("$fn", string("NOW")), ("name", DVal::Null)]),
                )],
                None,
            ),
            columns(
                [(
                    0,
                    record(MAIN_NAMES, [("$i64", string("5")), ("name", DVal::Null)]),
                )],
                None,
            ),
        ],
    );
    let expected = r#"[
        {
            "body": {"$map": {"$i64": "5"}},
            "$bin": null
        },
        {"$map": {"$bin": null}},
        {"_id": "8C2kCzsB2fJy9MiZos1mS", "$bin": null},
        {"body": {"$map": {"$fn": "NOW", "name": null}}},
        {"body": {"$i64": "5", "name": null}}
    ]"#;
    assert_eq!(rows, object(expected), "{rows:#}");
}

/// A stored field with the name of the record id: it is given, not the id.
#[test]
fn a_field_that_is_called_like_the_record_id() {
    let request = parse(request_of(r#"{"a": {"from": "users"}}"#).as_bytes()).unwrap();
    let plan = request.reply_plan(&names_for(request.wanted()));
    let fields = [
        (MAIN_NAMES.field("name"), string("ann")),
        (MAIN_NAMES.field("id"), DVal::Int(7)),
    ];
    let row = DVal::Map(fields.into_iter().collect());
    let reply = batch_with(QueryResult::records_only(vec![QueryRecord::Full(
        row,
        id(),
    )]));
    assert_eq!(
        wanted_ids(&plan, &reply).unwrap().repos["main"].ids.len(),
        2
    );
    let mut ids = Ids::new();
    let names = [(1, "_id".to_owned()), (2, "name".to_owned())];
    ids.insert("main", IdNames::new(MAIN_NAMES.incarnation(), names));
    let text = render(&plan, &reply, &ids, 1 << 10).unwrap();
    let text = String::from_utf8(text).unwrap();
    assert!(
        text.contains(r#""records":[{"name":"ann","_id":7}]"#),
        "{text}"
    );
}

/// The rows of the shared vectors, some with members of a newer server. Their
/// scope 1 is `main` here, because the request reads the other one first.
#[test]
fn the_shared_vectors_of_rows() {
    let expected = [
        ("queryrecord-full-map-absent-id", r#"{"id": 1}"#),
        (
            "queryrecord-full-map-present-id",
            r#"{"_id": "ID", "id": 1}"#,
        ),
        ("queryrecord-projection-absent-slot", "{}"),
        ("queryrecord-projection-present-nil", r#"{"name": null}"#),
        (
            "queryrecord-projection-present-id",
            r#"{"_id": "ID", "name": 7}"#,
        ),
        (
            "queryrecord-projection-nested-reflective-key",
            r#"{"name": ["id"]}"#,
        ),
        ("queryrecord-result-scalar-absent-id", "7"),
        ("queryrecord-result-scalar-present-id", "7"),
        ("queryrecord-result-nested-reflective-key", r#"["id"]"#),
        ("queryrecord-result-binary-scalar", r#"{"$bin": "AQI"}"#),
        ("queryrecord-reject-full-unknown-member", r#"{"id": 1}"#),
        ("queryrecord-reject-projection-unknown-member", "{}"),
        ("queryrecord-reject-result-unknown-member", "7"),
    ];
    for (name, expected) in expected {
        let select = match name.contains("projection") {
            true => r#", "select": {"items": [{"type": "field", "path": ["name"]}]}"#,
            false => "",
        };
        // The first operation has slot 0, so the row belongs to `a`.
        let queries = format!(
            r#"{{
                "a": {{"from": ["REPO", "users"]{select}}},
                "b": {{"from": "users"}}
            }}"#
        );
        let repo = match name.contains("reflective") {
            true => "second",
            false => "main",
        };
        let request = request_of(&queries.replace("REPO", repo));
        let reply = batch_with_record(&unhex(&vector_hex(name)));
        let mut named = named(&request, &reply).unwrap_or_else(|error| panic!("{name}: {error}"));
        let row = named["response"]["results"]["a"]["records"][0].take();
        let expected = object(&expected.replace("ID", "1111111111111111"));
        assert_eq!(row, expected, "{name}: {row:#}");
    }
}

/// The members keep the order of the server, and an integer that JSON readers
/// round keeps its tag.
#[test]
fn the_text_of_a_row() {
    let row = record(
        MAIN_NAMES,
        [
            ("zip", DVal::Int(1 << 53)),
            ("age", DVal::Int((1 << 53) - 1)),
            ("name", string("a\"\u{1}\u{fc}")),
        ],
    );
    let reply = batch_with(QueryResult::records_only(vec![QueryRecord::Full(
        row, None,
    )]));
    let text = rendered(&request_of(r#"{"a": {"from": "users"}}"#), &reply).unwrap();
    let expected = concat!(
        r#"{"kind":"batch","response":{"id":1,"results":{"a":{"records":[{"#,
        r#""zip":{"$i64":"9007199254740992"},"age":9007199254740991,"#,
        "\"name\":\"a\\\"\\u0001\u{fc}\"",
        r#"}]}},"execution_plan":[["a"]],"execution_time_us":5}}"#
    );
    assert_eq!(text, expected);
}
