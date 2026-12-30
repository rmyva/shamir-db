//! The rules `describe_table` gives are the rules `set_table_schema` takes.

use shamir_query_builder::filter;
use shamir_query_types::filter::{Cond, FilterExpr, FilterExprOp, FilterValue, FnCall};
use shamir_query_types::read::{BindingSlot, FieldTarget, IdPath, TypedReplyDto};
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::write::DVal;

use super::round_trip_tests::check;
use crate::tests::cases::{request_of, MAIN_NAMES};
use crate::tests::replies::support::{rendered, typed_record};
use crate::tests::replies::typed::ruled_table;
use crate::NamedError;

/// The rules in the reply to `describe_table` when a rule has this default,
/// with their bytes.
fn rules(default: FilterValue) -> (Result<String, NamedError>, Vec<u8>) {
    let mut table = ruled_table();
    table.schema[0].constraints.default = Some(default);
    let bytes = wire_encode(&table.schema).unwrap();
    let reply = typed_record(TypedReplyDto::DescribeTable(table));
    let request = request_of(r#"{"a": {"describe_table": "users"}}"#);
    let rules = rendered(&request, &reply).map(|text| {
        let (_, text) = text.split_once(r#""schema":"#).unwrap();
        let (rules, _) = text.split_once(r#","schema_version":"#).unwrap();
        rules.to_owned()
    });
    (rules, bytes)
}

fn string(text: &str) -> FilterValue {
    FilterValue::String(text.to_owned())
}

#[test]
fn a_rule_that_is_read_and_set_again() {
    let age = || FilterValue::FieldRef {
        path: FieldTarget::Source(IdPath::new(vec![MAIN_NAMES.field("age")]).unwrap()),
    };
    let sum = FilterExpr::new(
        FilterExprOp::Add,
        vec![FilterValue::Int(1), FilterValue::Int(2)],
    );
    let adult = filter::eq(&MAIN_NAMES, "age", 18).unwrap();
    let choice = Cond::new(adult, string("a"), FilterValue::Null);
    for (default, expected) in [
        (FilterValue::Bool(true), "true"),
        (
            FilterValue::Int(i64::MIN),
            r#"{"$i64":"-9223372036854775808"}"#,
        ),
        (FilterValue::Float(5.0), r#"{"$f64":"5"}"#),
        (FilterValue::Float(0.25), "0.25"),
        (FilterValue::Binary(vec![1, 2]), r#"{"$bin":"AQI"}"#),
        (string("$fn"), r#""$fn""#),
        (
            FilterValue::Array(vec![FilterValue::Int(1), string("a")]),
            r#"[1,"a"]"#,
        ),
        (
            FilterValue::FnCall {
                call: FnCall::Complex {
                    name: "math/abs".to_owned(),
                    args: vec![age()],
                },
            },
            r#"{"$fn":{"name":"math/abs","args":[{"$ref":["age"]}]}}"#,
        ),
        (
            FilterValue::Expr { expr: sum },
            r#"{"$expr":{"op":"add","args":[1,2]}}"#,
        ),
        (
            FilterValue::Cond {
                cond: Box::new(choice),
            },
            r#"{"$cond":{"if":{"op":"eq","field":["age"],"value":18},"then":"a","else":null}}"#,
        ),
    ] {
        let (rules, bytes) = rules(default);
        let rules = rules.unwrap();
        assert!(
            rules.contains(&format!(r#""default":{expected},"#)),
            "{expected}: {rules}"
        );
        let entry = format!(r#"{{"set_table_schema": "users", "schema": {rules}}}"#);
        check(&entry, &bytes);
    }
}

/// A document as a default is no expression, so a map of it always has its tag.
#[test]
fn a_document_as_a_default() {
    let map = |fields: &[&str]| {
        let fields = fields
            .iter()
            .map(|name| (MAIN_NAMES.field(name), DVal::Int(1)));
        DVal::Map(fields.collect())
    };
    for (value, expected) in [
        (DVal::Int(7), "7"),
        (map(&["name"]), r#"{"$map":{"name":1}}"#),
        (map(&["$fn"]), r#"{"$map":{"$fn":1}}"#),
        (map(&["$fn", "name"]), r#"{"$map":{"$fn":1,"name":1}}"#),
        (
            DVal::Array(vec![map(&["name"]), map(&["$i64"])]),
            r#"[{"name":1},{"$map":{"$i64":1}}]"#,
        ),
    ] {
        let (rules, _) = rules(FilterValue::LiteralDocument {
            value: Box::new(value),
        });
        let rules = rules.unwrap();
        assert!(
            rules.contains(&format!(r#""default":{expected},"#)),
            "{expected}: {rules}"
        );
    }
}

/// A binding means nothing outside of the request that made it.
#[test]
fn a_default_without_a_named_form() {
    let (rules, _) = rules(FilterValue::Param {
        slot: BindingSlot(0),
    });
    let error = rules.unwrap_err();
    assert_eq!(
        error.path, "$.response.results.a.records[0].schema[0].default",
        "{error}"
    );
    assert!(error.message.contains("without a named form"), "{error}");
}
