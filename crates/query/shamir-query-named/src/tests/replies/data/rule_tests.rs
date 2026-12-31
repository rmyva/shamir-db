//! The rules `describe_table` gives are the rules `set_table_schema` takes.

use shamir_query_builder::filter;
use shamir_query_types::filter::filter_value::ReactiveEventField;
use shamir_query_types::filter::{Cond, FilterExpr, FilterExprOp, FilterValue, FnCall};
use shamir_query_types::read::{BindingSlot, FieldTarget, IdPath, OpSlot, RefStep, TypedReplyDto};
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::write::DVal;

use super::round_trip_tests::check;
use crate::tests::cases::{request_of, MAIN_NAMES};
use crate::tests::replies::support::{rendered, typed_record};
use crate::tests::replies::typed::ruled_table;
use crate::{parse, NamedError, NamedErrorKind};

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
        // The rule stores null; a rule without a default has no such member.
        (FilterValue::Null, "null"),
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

/// The rest of the reply is told all the same, and the request half refuses the
/// mark: what cannot be written is not lost in silence.
#[test]
fn a_default_without_a_named_form() {
    let key = || FilterValue::LiteralKey {
        key: MAIN_NAMES.field("city"),
    };
    let call = |name: &str, args| FilterValue::FnCall {
        call: FnCall::Complex {
            name: name.to_owned(),
            args,
        },
    };
    for (default, expected) in [
        (
            call("has_key", vec![key()]),
            r#"{"$fn":{"name":"has_key","args":[{"$unnamed":"key"}]}}"#,
        ),
        (
            call("pick", vec![FilterValue::Array(vec![key(), key()])]),
            r#"{"$fn":{"name":"pick","args":[[{"$unnamed":"key"},{"$unnamed":"key"}]]}}"#,
        ),
        (
            call("exists", vec![FilterValue::Navigation { steps: vec![] }]),
            r#"{"$fn":{"name":"exists","args":[{"$unnamed":"path"}]}}"#,
        ),
        (
            FilterValue::Param {
                slot: BindingSlot(0),
            },
            r#"{"$unnamed":"param"}"#,
        ),
        (
            FilterValue::QueryRef {
                reference: RefStep {
                    op: OpSlot(0),
                    steps: vec![],
                },
            },
            r#"{"$unnamed":"query"}"#,
        ),
        (
            FilterValue::Reactive {
                field: ReactiveEventField::Op,
            },
            r#"{"$unnamed":"event"}"#,
        ),
    ] {
        let (rules, _) = rules(default);
        let rules = rules.unwrap();
        assert!(
            rules.contains(&format!(r#""default":{expected},"#)),
            "{expected}: {rules}"
        );
        let entry = format!(r#"{{"set_table_schema": "users", "schema": {rules}}}"#);
        let error = parse(request_of(&format!("{{\"a\": {entry}}}")).as_bytes()).unwrap_err();
        let place = "$.batch.queries.a.schema[0].default";
        assert!(error.path.starts_with(place), "{expected}: {error}");
        assert_eq!(error.kind, NamedErrorKind::Shape, "{expected}: {error}");
    }
    // As data it is refused too, unless it is said to be data.
    let insert = |value: &str| {
        let entry = format!(r#"{{"insert_into": "users", "values": [{{"body": {value}}}]}}"#);
        parse(request_of(&format!("{{\"a\": {entry}}}")).as_bytes())
    };
    assert!(insert(r#"{"$unnamed": "key"}"#).is_err());
    assert!(insert(r#"{"$map": {"$unnamed": "key"}}"#).is_ok());
}
