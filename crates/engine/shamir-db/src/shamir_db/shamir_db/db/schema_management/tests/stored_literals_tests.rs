//! Stored schemas of earlier versions, as the start-up report sees them.

use shamir_types::core::interner::Interner;
use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;

use super::super::stored_literals::{null_member_paths, refused_rules};

#[test]
fn only_rules_holding_a_null_member_are_reported_by_path() {
    let interner = Interner::new();
    let id = |name: &str| interner.touch_ind(name).unwrap().into_key().id() as i64;
    let (meta, kind, state) = (id("meta"), id("kind"), id("state"));
    let rule = |path: &[i64], one_of: Vec<QueryValue>| {
        let path = path.iter().map(|id| QueryValue::Int(*id)).collect();
        let mut map = new_map();
        map.insert("path".to_string(), QueryValue::List(path));
        map.insert("one_of".to_string(), QueryValue::List(one_of));
        QueryValue::Map(map)
    };
    let schema = QueryValue::List(vec![
        rule(&[meta, kind], vec![QueryValue::Null]),
        rule(&[state], vec![QueryValue::Str("open".into())]),
        rule(&[meta], vec![QueryValue::List(vec![QueryValue::Null])]),
    ]);

    assert_eq!(
        null_member_paths(&schema, &interner),
        ["meta.kind".to_string(), "meta".to_string()]
    );
}

#[test]
fn rules_that_would_be_refused_now_are_reported_by_path() {
    let interner = Interner::new();
    let rule = |field: &str, ty: &str, key: &str, value: QueryValue| {
        let id = interner.touch_ind(field).unwrap().into_key().id() as i64;
        let mut map = new_map();
        map.insert(
            "path".to_string(),
            QueryValue::List(vec![QueryValue::Int(id)]),
        );
        map.insert("type".to_string(), QueryValue::Str(ty.to_string()));
        map.insert(key.to_string(), value);
        QueryValue::Map(map)
    };
    let mut parameter = new_map();
    parameter.insert("$param".to_string(), QueryValue::Int(0));
    let schema = QueryValue::List(vec![
        rule("name", "string", "max", QueryValue::Int(5)),
        rule("state", "string", "one_of", QueryValue::List(Vec::new())),
        rule("by", "string", "default", QueryValue::Map(parameter)),
        rule("count", "int", "min", QueryValue::Int(0)),
        rule("rate", "f64", "unsigned", QueryValue::Bool(false)),
    ]);

    let reported: Vec<String> = refused_rules(&schema, &interner)
        .into_iter()
        .map(|(path, _)| path)
        .collect();

    assert_eq!(reported, ["name", "state", "by"]);
}

#[test]
fn rules_of_a_type_no_record_holds_are_reported_by_path() {
    let interner = Interner::new();
    let rule = |field: &str, ty: &str, elements: Option<&str>| {
        let id = interner.touch_ind(field).unwrap().into_key().id() as i64;
        let mut map = new_map();
        map.insert(
            "path".to_string(),
            QueryValue::List(vec![QueryValue::Int(id)]),
        );
        map.insert("type".to_string(), QueryValue::Str(ty.to_string()));
        if let Some(elements) = elements {
            map.insert(
                "array_of".to_string(),
                QueryValue::Str(elements.to_string()),
            );
        }
        QueryValue::Map(map)
    };
    let schema = QueryValue::List(vec![
        rule("price", "dec", None),
        rule("tags", "set", None),
        rule("prices", "list", Some("dec")),
        rule("names", "list", Some("string")),
    ]);

    let reported: Vec<String> = refused_rules(&schema, &interner)
        .into_iter()
        .map(|(path, _)| path)
        .collect();
    assert_eq!(reported, ["price", "tags", "prices"]);
}
