//! Filters, their values and expressions, and the clauses of a read.

use shamir_query_builder::select::{AggFunc, AggregateField};
use shamir_query_builder::{filter, select, val, OrderDirection, Query};
use shamir_query_types::batch::{BatchOp, BatchRequest};
use shamir_query_types::filter::{Filter, FilterExprOp, FilterValue};
use shamir_query_types::read::{
    At, FieldTarget, GroupBy, IdPath, NavStep, NullsOrder, OpSlot, OrderBy, OrderByItem,
    OutputSlot, ReadQuery, SelectExpr, SelectExprValue, SelectItem,
};
use shamir_query_types::write::DVal;

use super::case::{Case, Dictionary, MAIN_NAMES, SECOND_NAMES};

const MAIN: &[Dictionary] = &[MAIN_NAMES];

/// `SELECT *` of `users` under one condition.
fn condition(name: &'static str, named: &str, filter: Filter) -> Case {
    Case::operation(
        name,
        &format!(r#"{{"from": "users", "where": {named}}}"#),
        MAIN,
        BatchOp::Read(ReadQuery::new("users").filter(filter)),
    )
}

/// `age == value`, for the forms of a value.
fn compared(name: &'static str, named: &str, value: FilterValue) -> Case {
    condition(
        name,
        &format!(r#"{{"op": "eq", "field": ["age"], "value": {named}}}"#),
        filter::eq(&MAIN_NAMES, "age", value).unwrap(),
    )
}

fn users() -> Query {
    Query::from("users").with_scope(MAIN_NAMES.rc())
}

fn source(name: &str) -> FieldTarget {
    FieldTarget::Source(path(&[name]))
}

fn path(names: &[&str]) -> IdPath {
    IdPath::new(names.iter().map(|name| MAIN_NAMES.field(name)).collect()).unwrap()
}

pub(in crate::tests) fn filters() -> Vec<Case> {
    [comparisons(), special_filters(), literals(), expressions()]
        .into_iter()
        .flatten()
        .collect()
}

fn comparisons() -> Vec<Case> {
    let names = &MAIN_NAMES;
    vec![
        condition(
            "filter and, eq, ne, gt, gte, lt, lte",
            r#"{
                "op": "and",
                "filters": [
                    {"op": "eq", "field": ["name"], "value": "Ada"},
                    {"op": "ne", "field": "name", "value": "Bob"},
                    {"op": "gt", "field": ["age"], "value": 1},
                    {"op": "gte", "field": ["address", "zip"], "value": 2},
                    {"op": "lt", "field": ["age"], "value": 3},
                    {"op": "lte", "field": ["age"], "value": 4}
                ]
            }"#,
            filter::and([
                filter::eq(names, "name", "Ada").unwrap(),
                filter::ne(names, "name", "Bob").unwrap(),
                filter::gt(names, "age", 1).unwrap(),
                filter::gte(names, ["address", "zip"], 2).unwrap(),
                filter::lt(names, "age", 3).unwrap(),
                filter::lte(names, "age", 4).unwrap(),
            ]),
        ),
        condition(
            "filter or, not, like, i_like, regex",
            r#"{
                "op": "or",
                "filters": [
                    {"op": "like", "field": ["name"], "pattern": "A%"},
                    {"op": "i_like", "field": ["name"], "pattern": "a%"},
                    {
                        "op": "not",
                        "filter": {"op": "regex", "field": ["name"], "pattern": "^A"}
                    }
                ]
            }"#,
            filter::or([
                filter::like(names, "name", "A%").unwrap(),
                filter::ilike(names, "name", "a%").unwrap(),
                filter::not(filter::regex(names, "name", "^A").unwrap()),
            ]),
        ),
        condition(
            "filter is_null, is_not_null, exists, not_exists",
            r#"{
                "op": "and",
                "filters": [
                    {"op": "is_null", "field": ["name"]},
                    {"op": "is_not_null", "field": ["name"]},
                    {"op": "exists", "field": ["name"]},
                    {"op": "not_exists", "field": ["name"]}
                ]
            }"#,
            filter::and([
                filter::is_null(names, "name").unwrap(),
                filter::is_not_null(names, "name").unwrap(),
                filter::exists(names, "name").unwrap(),
                filter::not_exists(names, "name").unwrap(),
            ]),
        ),
        condition(
            "filter in, not_in, contains, contains_any, contains_all, between",
            r#"{
                "op": "and",
                "filters": [
                    {"op": "in", "field": ["age"], "values": [1, 2]},
                    {"op": "not_in", "field": ["age"], "values": []},
                    {"op": "contains", "field": ["tags"], "value": "x"},
                    {"op": "contains_any", "field": ["tags"], "values": ["x", "y"]},
                    {"op": "contains_all", "field": ["tags"], "values": ["x"]},
                    {"op": "between", "field": ["age"], "from": 1, "to": 9}
                ]
            }"#,
            filter::and([
                filter::in_(names, "age", [1, 2]).unwrap(),
                filter::not_in(names, "age", Vec::<i32>::new()).unwrap(),
                filter::contains(names, "tags", "x").unwrap(),
                filter::contains_any(names, "tags", ["x", "y"]).unwrap(),
                filter::contains_all(names, "tags", ["x"]).unwrap(),
                filter::between(names, "age", 1, 9).unwrap(),
            ]),
        ),
        condition(
            "filter field, value_compare",
            r#"{
                "op": "and",
                "filters": [
                    {"op": "field", "field": ["name"], "value": "Ada"},
                    {"op": "value_compare", "left": 1, "cmp": "lte", "right": 2}
                ]
            }"#,
            filter::and([
                filter::field_eq(names, "name", "Ada").unwrap(),
                filter::value_lte(1, 2),
            ]),
        ),
    ]
}

fn special_filters() -> Vec<Case> {
    let names = &MAIN_NAMES;
    vec![
        condition(
            "filter fts with its default mode",
            r#"{
                "op": "fts",
                "field": ["body"],
                "query": "quick fox"
            }"#,
            filter::fts(names, "body", "quick fox", "and").unwrap(),
        ),
        condition(
            "filter vector_similarity",
            r#"{
                "op": "vector_similarity",
                "field": ["body"],
                "query": [0.5, 1, 2.0, -0.25],
                "k": 10,
                "ef_search": 64,
                "oversample": 1.5
            }"#,
            filter::vector_similarity_opts(
                names,
                "body",
                vec![0.5, 1.0, 2.0, -0.25],
                10,
                Some(64),
                Some(1.5),
            )
            .unwrap(),
        ),
        condition(
            "filter computed",
            r#"{
                "op": "computed",
                "expr_op": "mod",
                "field": ["age"],
                "expr_args": [2],
                "cmp": "eq",
                "value": 0
            }"#,
            filter::computed_with_args(names, "mod", "age", [2], "eq", 0).unwrap(),
        ),
        condition(
            "filter on the record id",
            r#"{
                "op": "eq",
                "field": {"identity": true},
                "value": "8DfbjXLth7APvt3qQPgtf"
            }"#,
            Filter::Eq {
                field: FieldTarget::RecordIdentity,
                value: "8DfbjXLth7APvt3qQPgtf".into(),
            },
        ),
    ]
}

fn literals() -> Vec<Case> {
    vec![
        compared("literal null", "null", FilterValue::Null),
        compared("literal bool", "true", FilterValue::Bool(true)),
        compared("literal int", "-7", FilterValue::Int(-7)),
        compared("literal float", "1.25", FilterValue::Float(1.25)),
        compared(
            "literal whole float",
            r#"{"$f64": "5"}"#,
            FilterValue::Float(5.0),
        ),
        compared(
            "literal i64",
            r#"{"$i64": "-9223372036854775808"}"#,
            FilterValue::Int(i64::MIN),
        ),
        // There is no unsigned literal: the text is compared by value.
        compared(
            "literal u64",
            r#"{"$u64": "18446744073709551615"}"#,
            "18446744073709551615".into(),
        ),
        compared(
            "literal beyond 64 bits",
            r#"{"$big": "1208925819614629174706176"}"#,
            "1208925819614629174706176".into(),
        ),
        compared(
            "literal decimal",
            r#"{"$dec": "12345678901234567890.00100"}"#,
            "12345678901234567890.00100".into(),
        ),
        compared(
            "literal bytes",
            r#"{"$bin": "AAF_gP8"}"#,
            FilterValue::Binary(vec![0, 1, 127, 128, 255]),
        ),
        compared(
            "literal array",
            r#"[1, ["x"], null]"#,
            FilterValue::Array(vec![
                FilterValue::Int(1),
                FilterValue::Array(vec!["x".into()]),
                FilterValue::Null,
            ]),
        ),
    ]
}

fn expressions() -> Vec<Case> {
    let names = &MAIN_NAMES;
    let total = || val::col(names, "total").unwrap();
    vec![
        compared(
            "expression $ref",
            r#"{"$ref": ["address", "zip"]}"#,
            val::col(names, ["address", "zip"]).unwrap(),
        ),
        compared(
            "expression $fn without arguments",
            r#"{"$fn": "NOW"}"#,
            val::func_simple("NOW"),
        ),
        compared(
            "expression $fn",
            r#"{
                "$fn": {
                    "name": "math/abs",
                    "args": [{"$ref": "total"}, -1]
                }
            }"#,
            val::func("math/abs", [total(), val::lit(-1)]),
        ),
        compared(
            "expression $expr",
            r#"{
                "$expr": {
                    "op": "add",
                    "args": [{"$ref": ["total"]}, 1]
                }
            }"#,
            val::expr(FilterExprOp::Add, [total(), val::lit(1)]),
        ),
        compared(
            "expression $cond",
            r#"{
                "$cond": {
                    "if": {"op": "gte", "field": ["age"], "value": {"$u64": "9223372036854775808"}},
                    "then": "old",
                    "else": {"$fn": "NOW"}
                }
            }"#,
            val::cond(
                filter::gte(names, "age", "9223372036854775808").unwrap(),
                "old",
                val::func_simple("NOW"),
            ),
        ),
    ]
}

pub(in crate::tests) fn reads() -> Vec<Case> {
    [selections(), groups(), pages(), times(), result_paths()]
        .into_iter()
        .flatten()
        .collect()
}

fn read(name: &'static str, named: &str, query: ReadQuery) -> Case {
    Case::operation(name, named, MAIN, BatchOp::Read(query))
}

fn selections() -> Vec<Case> {
    let names = &MAIN_NAMES;
    let zip = AggregateField::Field(path(&["address", "zip"]));
    let expression = SelectExpr::Add {
        left: Box::new(SelectExpr::Field {
            path: source("total"),
        }),
        right: Box::new(SelectExpr::Mul {
            left: Box::new(SelectExpr::Literal {
                value: SelectExprValue::Int(2),
            }),
            right: Box::new(SelectExpr::Literal {
                value: SelectExprValue::Float(1.5),
            }),
        }),
    };
    let difference = SelectExpr::Sub {
        left: Box::new(SelectExpr::Literal {
            value: SelectExprValue::Null,
        }),
        right: Box::new(SelectExpr::Div {
            left: Box::new(SelectExpr::Literal {
                value: SelectExprValue::Bool(true),
            }),
            right: Box::new(SelectExpr::Literal {
                value: SelectExprValue::String("x".to_owned()),
            }),
        }),
    };
    vec![
        read(
            "select everything",
            r#"{
                "from": "users"
            }"#,
            users().unwrap_build(),
        ),
        Case::operation(
            "select everything of another repository, written out",
            r#"{
                "from": ["second", "users"],
                "select": {
                    "items": [{"type": "all"}],
                    "distinct": true
                },
                "with_version": true,
                "explain": true
            }"#,
            &[SECOND_NAMES],
            BatchOp::Read(
                Query::with_repo("second", "users")
                    .distinct()
                    .with_version()
                    .explain()
                    .unwrap_build(),
            ),
        ),
        read(
            "select fields, functions and expressions",
            r#"{
                "from": "users",
                "select": {
                    "items": [
                        {"type": "field", "path": ["name"]},
                        {"type": "field", "path": ["address", "city"], "alias": "town"},
                        {"type": "function", "name": "strings/upper", "args": [{"$ref": ["name"]}], "alias": "up"},
                        {
                            "type": "expr",
                            "expr": {
                                "op": "add",
                                "left": {"op": "field", "path": ["total"]},
                                "right": {
                                    "op": "mul",
                                    "left": {"op": "literal", "value": 2},
                                    "right": {"op": "literal", "value": 1.5}
                                }
                            },
                            "alias": "sum"
                        },
                        {
                            "type": "expr",
                            "expr": {
                                "op": "sub",
                                "left": {"op": "literal", "value": null},
                                "right": {
                                    "op": "div",
                                    "left": {"op": "literal", "value": true},
                                    "right": {"op": "literal", "value": "x"}
                                }
                            }
                        }
                    ],
                    "distinct": false
                }
            }"#,
            users()
                .select([
                    select::field_as(names, "name", 0).unwrap(),
                    select::field_as(names, ["address", "city"], 1).unwrap(),
                    select::func("strings/upper", [val::col(names, "name").unwrap()], 2),
                    select::expr_as(expression, 3),
                    select::expr_as(difference, 4),
                ])
                .unwrap_build(),
        ),
        read(
            "select aggregates",
            r#"{
                "from": "users",
                "select": {
                    "items": [
                        {"type": "count_all"},
                        {"type": "aggregate", "func": "sum", "field": ["total"]},
                        {"type": "aggregate", "func": "count", "field": ["address", "zip"], "distinct": true},
                        {"type": "aggregate", "func": "max", "field": null, "input": {"$fn": "NOW"}, "alias": "latest"},
                        {"type": "aggregate_fn", "name": "percentile", "field": ["total"], "args": [0.5]}
                    ]
                }
            }"#,
            users()
                .select([
                    select::count_all(0),
                    select::sum(names, "total", 1).unwrap(),
                    select::agg_distinct(names, AggFunc::Count, ["address", "zip"], 2).unwrap(),
                    select::agg_of(AggFunc::Max, val::func_simple("NOW"), 3),
                    SelectItem::AggregateFn {
                        name: "percentile".to_owned(),
                        field: AggregateField::Field(path(&["total"])),
                        input: None,
                        args: vec![FilterValue::Float(0.5)],
                        alias: OutputSlot(4),
                        distinct: false,
                    },
                ])
                .unwrap_build(),
        ),
        // An aggregate of null is another one than that of every record.
        read(
            "select aggregates of the value null",
            r#"{
                "from": "users",
                "select": {
                    "items": [
                        {"type": "aggregate", "func": "count", "field": null, "input": null},
                        {"type": "aggregate_fn", "name": "median", "field": null, "input": null}
                    ]
                }
            }"#,
            users()
                .select([
                    select::count_of(val::null(), 0),
                    select::agg_fn_of("median", val::null(), 1),
                ])
                .unwrap_build(),
        ),
        read(
            "select other aggregates",
            r#"{
                "from": "users",
                "select": {
                    "items": [
                        {"type": "aggregate", "func": "avg", "field": ["address", "zip"]},
                        {"type": "aggregate", "func": "min", "field": "total"}
                    ]
                }
            }"#,
            users()
                .select([
                    SelectItem::Aggregate {
                        func: AggFunc::Avg,
                        field: zip,
                        input: None,
                        alias: OutputSlot(0),
                        distinct: false,
                    },
                    select::min(names, "total", 1).unwrap(),
                ])
                .unwrap_build(),
        ),
    ]
}

fn groups() -> Vec<Case> {
    let names = &MAIN_NAMES;
    // `total` is the renamed sum, `name` a selected field, `city` neither.
    let mut grouped = users()
        .select([
            select::field_as(names, "name", 0).unwrap(),
            select::sum(names, "total", 1).unwrap(),
        ])
        .unwrap_build();
    grouped.group_by = Some(GroupBy {
        fields: vec![path(&["name"]), path(&["address", "city"])],
        having: Some(filter::and([
            Filter::Gt {
                field: FieldTarget::Output(OutputSlot(1)),
                value: 30.into(),
            },
            filter::ne(names, "name", "Bob").unwrap(),
        ])),
        output_slots: vec![OutputSlot(0), OutputSlot(2)],
    });
    grouped.order_by = Some(OrderBy {
        items: vec![
            OrderByItem {
                field: FieldTarget::Output(OutputSlot(1)),
                direction: OrderDirection::Desc,
                nulls: Some(NullsOrder::Last),
            },
            OrderByItem {
                field: source("name"),
                direction: OrderDirection::Asc,
                nulls: None,
            },
            OrderByItem {
                field: source("city"),
                direction: OrderDirection::Asc,
                nulls: Some(NullsOrder::First),
            },
        ],
    });
    // Everything selected: the first grouping slot follows the one item.
    let mut keys_only = users().unwrap_build();
    keys_only.group_by = Some(GroupBy {
        fields: vec![path(&["name"])],
        having: None,
        output_slots: vec![OutputSlot(1)],
    });
    vec![
        read(
            "group, having and order by output columns",
            r#"{
                "from": "users",
                "select": {
                    "items": [
                        {"type": "field", "path": ["name"]},
                        {"type": "aggregate", "func": "sum", "field": ["total"], "alias": "total"}
                    ]
                },
                "group_by": {
                    "fields": [["name"], ["address", "city"]],
                    "having": {
                        "op": "and",
                        "filters": [
                            {"op": "gt", "field": ["total"], "value": 30},
                            {"op": "ne", "field": ["name"], "value": "Bob"}
                        ]
                    }
                },
                "order_by": {
                    "items": [
                        {"field": ["total"], "direction": "desc", "nulls": "last"},
                        {"field": "name", "direction": "asc"},
                        {"field": ["city"], "nulls": "first"}
                    ]
                }
            }"#,
            grouped,
        ),
        read(
            "group without a select",
            r#"{
                "from": "users",
                "group_by": {
                    "fields": [["name"]]
                }
            }"#,
            keys_only,
        ),
    ]
}

fn pages() -> Vec<Case> {
    let ordered = || users().order_by_asc("age");
    let mut key = shamir_query_builder::shamir_collections::new_map();
    key.insert(MAIN_NAMES.field("city"), DVal::String("Z".to_owned()));
    vec![
        read(
            "page by limit and offset",
            r#"{
                "from": "users",
                "pagination": {
                    "mode": "LimitOffset",
                    "limit": 10,
                    "offset": 2
                },
                "count_total": true
            }"#,
            users().limit(10).offset(2).count_total(true).unwrap_build(),
        ),
        read(
            "page by limit alone",
            r#"{
                "from": "users",
                "pagination": {
                    "mode": "LimitOffset",
                    "limit": 10
                }
            }"#,
            users().limit(10).unwrap_build(),
        ),
        read(
            "page by number",
            r#"{
                "from": "users",
                "pagination": {
                    "mode": "Page",
                    "page": 2,
                    "page_size": 25
                }
            }"#,
            users().page(2, 25).unwrap_build(),
        ),
        read(
            "page after a key",
            r#"{
                "from": "users",
                "order_by": {
                    "items": [{"field": ["age"], "direction": "asc"}]
                },
                "pagination": {
                    "mode": "After",
                    "key": [7, {"$u64": "18446744073709551615"}, {"city": "Z"}],
                    "limit": 5,
                    "after_id": "8DfbjXLth7APvt3qQPgtf"
                }
            }"#,
            ordered()
                .after_with_id(
                    vec![DVal::Int(7), DVal::Uint(u64::MAX), DVal::Map(key)],
                    Some(5),
                    Some("8DfbjXLth7APvt3qQPgtf".parse().unwrap()),
                )
                .unwrap_build(),
        ),
        read(
            "no page, written out",
            r#"{
                "from": "users",
                "pagination": {"mode": "None"},
                "temporal": {"kind": "latest"}
            }"#,
            users().unwrap_build(),
        ),
    ]
}

fn times() -> Vec<Case> {
    vec![
        read(
            "as of a version",
            r#"{
                "from": "users",
                "temporal": {
                    "kind": "as_of",
                    "at": {"version": {"$u64": "18446744073709551615"}}
                }
            }"#,
            users().as_of_version(u64::MAX).unwrap_build(),
        ),
        read(
            "history",
            r#"{
                "from": "users",
                "temporal": {
                    "kind": "history",
                    "from": {"timestamp": 1000},
                    "to": {"version": 9},
                    "limit": 3,
                    "order": "desc"
                }
            }"#,
            users()
                .history_range(
                    Some(At::Timestamp(1000)),
                    Some(At::Version(9)),
                    Some(3),
                    OrderDirection::Desc,
                )
                .unwrap_build(),
        ),
    ]
}

/// Paths into results whose fields and columns are named like parts of one.
fn result_paths() -> Vec<Case> {
    let field = |name: &str| NavStep::Field(MAIN_NAMES.field(name));
    let column = |slot: u64| NavStep::ProjectedColumn(OutputSlot(slot));
    let mut grouped = users().select([select::count_all(0)]).unwrap_build();
    grouped.group_by = Some(GroupBy {
        fields: vec![path(&["address", "city"])],
        having: None,
        output_slots: vec![OutputSlot(1)],
    });
    let renamed = users()
        .select([select::field_as(&MAIN_NAMES, "name", 0).unwrap()])
        .unwrap_build();
    let values = [
        // `records` and `count` are parts of a result only before a row.
        val::qref_steps(0, vec![NavStep::Index(0), field("records")]),
        val::qref_steps(0, vec![NavStep::All, field("count")]),
        val::qref_steps(0, vec![NavStep::Index(1), field("records")]),
        // `_id` is the record id only in the row itself.
        val::qref_steps(0, vec![NavStep::Index(0), field("address"), field("_id")]),
        // A grouping key is a column by its last part.
        val::qref_steps(1, vec![NavStep::Index(0), column(1)]),
        val::qref_steps(1, vec![NavStep::Index(0), column(0)]),
        val::qref_steps(1, vec![NavStep::Index(0), NavStep::Identity]),
        // A column of that name hides the record id.
        val::qref_steps(2, vec![NavStep::Index(0), column(0)]),
    ];
    let reading = ReadQuery::new("users").filter(filter::in_(&MAIN_NAMES, "age", values).unwrap());
    let queries = [users().unwrap_build(), grouped, renamed, reading];
    let batch = queries.into_iter().zip(0..).fold(
        BatchRequest::default().with_id(1),
        |batch, (query, slot)| batch.with_query(OpSlot(slot), query.into()),
    );
    vec![Case::batch(
        "$query into fields and columns named like parts of a result",
        r#"{
            "source": {"from": "users"},
            "groups": {
                "from": "users",
                "select": {"items": [{"type": "count_all"}]},
                "group_by": {"fields": [["address", "city"]]}
            },
            "renamed": {
                "from": "users",
                "select": {"items": [{"type": "field", "path": ["name"], "alias": "_id"}]}
            },
            "reading": {
                "from": "users",
                "where": {
                    "op": "in",
                    "field": ["age"],
                    "values": [
                        {"$query": "source", "path": "[0].records"},
                        {"$query": "source", "path": "[].count"},
                        {"$query": "source", "path": "records.records[1].records"},
                        {"$query": "source", "path": "[0].address._id"},
                        {"$query": "groups", "path": "[0].city"},
                        {"$query": "groups", "path": "[0].count"},
                        {"$query": "groups", "path": "[0]._id"},
                        {"$query": "renamed", "path": "[0]._id"}
                    ]
                }
            }
        }"#,
        MAIN,
        batch,
    )]
}
