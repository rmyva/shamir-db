//! Replies of administrative operations: the values alone, named by the table
//! all clients share.

use serde_json::{Map, Value};
use shamir_query_types::read::{
    QueryRecord, QueryResult, ADMIN_REPLY_MEMBERS, JOURNAL_HOLD_MEMBERS,
};
use shamir_query_types::write::DVal;

use crate::tests::cases::{admin, ddl, request_of};
use crate::tests::replies::support::{batch_with, named, object};
use crate::NamedErrorKind;

/// Lists, which have a reply key of their own.
const LISTS: [(&str, &str); 3] = [
    ("list_databases", r#"{"list": "databases"}"#),
    ("list_repos", r#"{"list": "repos"}"#),
    ("list_tables", r#"{"list": "tables", "repo": "main"}"#),
];

/// A request with the operation `key` alone, as the alias `a`.
fn request_for(key: &str) -> String {
    if let Some((_, entry)) = LISTS.iter().find(|(known, _)| *known == key) {
        return request_of(&format!("{{\"a\": {entry}}}"));
    }
    let cases = [ddl(), admin()].into_iter().flatten();
    let mut requests = cases.map(|case| case.named);
    requests
        .find(|text| !object(text)["batch"]["queries"]["a"][key].is_null())
        .unwrap_or_else(|| panic!("{key} has no case"))
}

fn numbers(count: usize) -> DVal {
    let numbers = (0i64..).take(count).map(DVal::Int);
    DVal::Array(numbers.collect())
}

/// The object with the members `names` that counts them.
fn counted(names: &[&str]) -> Value {
    let members = names.iter().zip(0..);
    let members = members.map(|(name, value)| ((*name).to_owned(), Value::from(value)));
    Value::Object(members.collect::<Map<String, Value>>())
}

fn record_of(request: &str, value: DVal) -> Result<Value, crate::NamedError> {
    let record = QueryRecord::Result(value, None);
    let reply = batch_with(QueryResult::records_only(vec![record]));
    let mut named = named(request, &reply)?;
    Ok(named["response"]["results"]["a"]["records"][0].take())
}

/// Each reply of the table, in each number of members it has.
#[test]
fn every_positional_reply_in_names() {
    for (key, lists) in ADMIN_REPLY_MEMBERS {
        let request = request_for(key);
        for members in *lists {
            let (value, expected) = if *key == "list_journal_holds" {
                let holds = DVal::Array(vec![numbers(JOURNAL_HOLD_MEMBERS.len()); 2]);
                let mut expected = counted(members);
                expected["journal_holds"] = vec![counted(JOURNAL_HOLD_MEMBERS); 2].into();
                (DVal::Array(vec![DVal::Int(0), holds]), expected)
            } else {
                (numbers(members.len()), counted(members))
            };
            let record =
                record_of(&request, value).unwrap_or_else(|error| panic!("{key}: {error}"));
            assert_eq!(record, expected, "{key}: {record:#}");
        }
        let error = record_of(&request, numbers(9)).unwrap_err();
        assert_eq!(error.kind, NamedErrorKind::Shape, "{key}: {error}");
    }
}

/// An operation whose reply is not in the table gives the value as it is.
#[test]
fn a_value_of_another_operation() {
    let request = request_of(r#"{"a": {"call": "report", "params": []}}"#);
    let value = record_of(&request, numbers(2)).unwrap();
    assert_eq!(value, object("[0, 1]"));
}

#[test]
fn a_hold_with_another_number_of_members() {
    let holds = DVal::Array(vec![numbers(5)]);
    let value = DVal::Array(vec![DVal::Int(0), holds]);
    let error = record_of(&request_for("list_journal_holds"), value).unwrap_err();
    assert_eq!(
        error.path, "$.response.results.a.records[0].journal_holds[0]",
        "{error}"
    );
}
