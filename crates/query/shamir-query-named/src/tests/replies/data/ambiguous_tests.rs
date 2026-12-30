//! Stored maps that look like an expression or a tag: sent back as they were
//! read, they must stay data.

use shamir_query_types::read::{FieldId, QueryRecord, QueryResult};
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::write::DVal;

use crate::tests::cases::{names_for, request_of, MAIN_NAMES};
use crate::tests::replies::support::batch_with;
use crate::{parse, render, IdNames, Ids, Names, RepoNames};

/// Fields of a repository, by their ids: 1, 2 and so on.
type Fields<'f> = &'f [&'f str];

fn row<const N: usize>(fields: [(u64, DVal); N]) -> DVal {
    let fields = fields.map(|(id, value)| (FieldId::new(id).unwrap(), value));
    DVal::Map(fields.into_iter().collect())
}

fn string(text: &str) -> DVal {
    DVal::String(text.to_owned())
}

/// The record as the caller gets it.
fn read(fields: Fields<'_>, row: DVal) -> String {
    let request = parse(request_of(r#"{"a": {"from": "users"}}"#).as_bytes()).unwrap();
    let plan = request.reply_plan(&names_for(request.wanted()));
    let names = (1..).zip(fields.iter().map(|name| (*name).to_owned()));
    let mut ids = Ids::new();
    ids.insert("main", IdNames::new(MAIN_NAMES.incarnation(), names));
    let reply = batch_with(QueryResult::records_only(vec![QueryRecord::Full(
        row, None,
    )]));
    let text = String::from_utf8(render(&plan, &reply, &ids, 1 << 12).text.unwrap()).unwrap();
    let (_, text) = text.split_once(r#""records":["#).unwrap();
    let (text, _) = text.split_once(r#"]}},"execution_plan":"#).unwrap();
    text.to_owned()
}

fn insert(record: &str) -> String {
    request_of(&format!(
        r#"{{
            "a": {{"insert_into": "users", "values": [{record}]}}
        }}"#
    ))
}

/// The record sent back is stored as the same bytes.
#[track_caller]
fn stays_data(fields: Fields<'_>, row: DVal, expected: &str) {
    let bytes = wire_encode(&row).unwrap();
    let text = read(fields, row);
    assert_eq!(text, expected);
    let ids = fields.iter().map(|name| (*name).to_owned()).zip(1..);
    let mut names = Names::new();
    names.insert("main", RepoNames::new(MAIN_NAMES.incarnation(), ids));
    let request = parse(insert(&text).as_bytes()).unwrap_or_else(|error| panic!("{error}\n{text}"));
    let encoded = request.encode(&names).unwrap();
    assert!(
        encoded.windows(bytes.len()).any(|part| part == bytes),
        "{text} became other data"
    );
}

#[test]
fn a_stored_query_reference() {
    let fields = &["$query", "path", "body"];
    let look = || row([(1, string("adults")), (2, string("[0].name"))]);
    let escaped = r#"{"$map":{"$query":"adults","path":"[0].name"}}"#;
    stays_data(fields, look(), escaped);
    stays_data(
        fields,
        row([(3, look())]),
        &format!("{{\"body\":{escaped}}}"),
    );
    let array = DVal::Array(vec![look(), DVal::Null]);
    stays_data(
        fields,
        row([(3, array)]),
        &format!("{{\"body\":[{escaped},null]}}"),
    );

    // Without `$map` it is a reference, here to an operation nobody sent.
    let bare = r#"{"body": {"$query": "adults", "path": "[0].name"}}"#;
    assert!(parse(insert(bare).as_bytes()).is_err());
}

/// Each key that makes an expression, alone and beside other data.
#[test]
fn every_key_of_an_expression() {
    for key in ["$fn", "$query", "$expr", "$cond", "$param", "$event"] {
        let fields = &[key, "name"];
        let alone = format!("{{\"$map\":{{\"{key}\":1}}}}");
        stays_data(fields, row([(1, DVal::Int(1))]), &alone);
        let first = format!("{{\"$map\":{{\"{key}\":1,\"name\":null}}}}");
        stays_data(fields, row([(1, DVal::Int(1)), (2, DVal::Null)]), &first);
        let last = format!("{{\"$map\":{{\"name\":null,\"{key}\":1}}}}");
        stays_data(fields, row([(2, DVal::Null), (1, DVal::Int(1))]), &last);
    }
}

/// `$ref` does not run on its own, and a tag has no other key beside it.
#[test]
fn keys_that_mean_something_only_alone() {
    for key in ["$ref", "$i64", "$bin", "$map", "$set", "$other"] {
        let fields = &[key, "name"];
        let alone = format!("{{\"$map\":{{\"{key}\":1}}}}");
        stays_data(fields, row([(1, DVal::Int(1))]), &alone);
        let beside = format!("{{\"{key}\":1,\"name\":null}}");
        stays_data(fields, row([(1, DVal::Int(1)), (2, DVal::Null)]), &beside);
    }
}

/// Maps inside of each other: every one that needs it has its own `$map`.
#[test]
fn ambiguous_maps_in_ambiguous_maps() {
    let fields = &["$fn", "$i64"];
    let inner = row([(2, string("5"))]);
    let outer = row([(1, inner), (2, DVal::Null)]);
    stays_data(
        fields,
        outer,
        r#"{"$map":{"$fn":{"$map":{"$i64":"5"}},"$i64":null}}"#,
    );
}
