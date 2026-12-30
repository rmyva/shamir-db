//! Writes and their data, batches with nested bodies, subscriptions.

use shamir_query_builder::shamir_collections::new_map;
use shamir_query_builder::write::{self, Delete, Doc, Insert, Update, Upsert};
use shamir_query_builder::{filter, val, EventMask, Query, SourceBuilder, Subscribe};
use shamir_query_types::batch::{
    BatchLimits, BatchOp, BatchRequest, ForEachOp, IndexVisibility, IsolationLevel, QueryEntry,
    RequestDurability, SubBatchOp, VisibilityWait,
};
use shamir_query_types::filter::filter_value::ReactiveEventField;
use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::{BindingSlot, FieldTarget, NavStep, OpSlot, OutputSlot};
use shamir_query_types::subscribe::UnsubscribeOp;
use shamir_query_types::write::{DVal, UpdateReturnMode};
use shamir_query_types::{CallOp, TableRef};

use super::case::{Case, Dictionary, MAIN_NAMES, SECOND_NAMES};

const NONE: &[Dictionary] = &[];
const MAIN: &[Dictionary] = &[MAIN_NAMES];
const BOTH: &[Dictionary] = &[MAIN_NAMES, SECOND_NAMES];

fn entry(op: BatchOp) -> QueryEntry {
    QueryEntry {
        op,
        return_result: true,
        after: Vec::new(),
        when: None,
        abort_on_skip: false,
    }
}

fn body(entries: impl IntoIterator<Item = QueryEntry>) -> BatchRequest {
    entries.into_iter().zip(0..).fold(
        BatchRequest::default().with_id(1),
        |batch, (entry, slot)| batch.with_query(OpSlot(slot), entry),
    )
}

fn read(table: &str) -> BatchOp {
    BatchOp::Read(
        Query::from(table)
            .with_scope(MAIN_NAMES.rc())
            .unwrap_build(),
    )
}

/// `users` where `age` equals `value`.
fn of_age(value: FilterValue) -> BatchOp {
    let query = Query::from("users")
        .with_scope(MAIN_NAMES.rc())
        .where_(filter::eq(&MAIN_NAMES, "age", value).unwrap());
    BatchOp::Read(query.unwrap_build())
}

fn insert(row: Doc) -> BatchOp {
    BatchOp::Insert(write::insert("users").row(row).build(&MAIN_NAMES).unwrap())
}

pub(in crate::tests) fn writes() -> Vec<Case> {
    [inserts(), changes(), values()]
        .into_iter()
        .flatten()
        .collect()
}

fn ada() -> Doc {
    let name = write::doc().set("name", "Ada").unwrap();
    name.set("age", 37).unwrap()
}

fn inserts() -> Vec<Case> {
    let mut returning = Insert::with_repo("second", "users")
        .row(ada())
        .returning_fields(&SECOND_NAMES, ["age"])
        .unwrap()
        .build(&SECOND_NAMES)
        .unwrap();
    if let Some(fields) = returning.select.as_mut().and_then(|s| s.fields.as_mut()) {
        fields.push(FieldTarget::RecordIdentity);
    }
    vec![
        Case::operation(
            "insert",
            r#"{
                "insert_into": "users",
                "values": [
                    {"name": "Ada", "age": 37},
                    {"name": "Bob"}
                ]
            }"#,
            MAIN,
            BatchOp::Insert(
                write::insert("users")
                    .row(ada())
                    .row(write::doc().set("name", "Bob").unwrap())
                    .build(&MAIN_NAMES)
                    .unwrap(),
            ),
        ),
        Case::operation(
            "insert into another repository, returning fields",
            r#"{
                "insert_into": ["second", "users"],
                "values": [{"name": "Ada", "age": 37}],
                "select": {"fields": ["age", {"identity": true}]}
            }"#,
            &[SECOND_NAMES],
            BatchOp::Insert(returning),
        ),
        Case::operation(
            "insert or select on conflict",
            r#"{
                "insert_into": "users",
                "values": [{"name": "Ada", "age": 37}],
                "on_conflict": {
                    "target": ["name", "age"],
                    "action": "select"
                }
            }"#,
            MAIN,
            BatchOp::Insert(
                write::insert("users")
                    .row(ada())
                    .on_conflict_select(&MAIN_NAMES, ["name", "age"])
                    .unwrap()
                    .build(&MAIN_NAMES)
                    .unwrap(),
            ),
        ),
    ]
}

fn changes() -> Vec<Case> {
    let adult = |names: &Dictionary| filter::gte(names, "age", 18).unwrap();
    vec![
        Case::operation(
            "update",
            r#"{
                "update": ["second", "users"],
                "set": {"name": "Ada"},
                "where": {"op": "gte", "field": ["age"], "value": 18},
                "select": {
                    "return_mode": "all",
                    "fields": ["name"]
                },
                "expected_version": 7
            }"#,
            &[SECOND_NAMES],
            BatchOp::Update(
                Update::with_repo("second", "users")
                    .set(write::doc().set("name", "Ada").unwrap())
                    .where_(adult(&SECOND_NAMES))
                    .returning_fields(UpdateReturnMode::All, &SECOND_NAMES, ["name"])
                    .unwrap()
                    .expected_version(7)
                    .scoped(SECOND_NAMES.rc())
                    .build()
                    .unwrap(),
            ),
        ),
        Case::operation(
            "update with the default return mode",
            r#"{
                "update": "users",
                "set": {"name": "Ada"},
                "select": {}
            }"#,
            MAIN,
            BatchOp::Update(
                write::update("users")
                    .set(write::doc().set("name", "Ada").unwrap())
                    .returning(UpdateReturnMode::default())
                    .scoped(MAIN_NAMES.rc())
                    .build()
                    .unwrap(),
            ),
        ),
        Case::operation(
            "set by a document key",
            r#"{
                "set": "users",
                "key": {"id": 1},
                "value": {"id": 1, "name": "Ada"}
            }"#,
            MAIN,
            BatchOp::Set(
                write::upsert("users")
                    .key(write::doc().set("id", 1).unwrap())
                    .value(
                        write::doc()
                            .set("id", 1)
                            .unwrap()
                            .set("name", "Ada")
                            .unwrap(),
                    )
                    .scoped(MAIN_NAMES.rc())
                    .build()
                    .unwrap(),
            ),
        ),
        Case::operation(
            "set by a scalar key in another repository",
            r#"{
                "set": ["second", "users"],
                "key": "ada",
                "value": {"name": "Ada"}
            }"#,
            &[SECOND_NAMES],
            BatchOp::Set(
                Upsert::with_repo("second", "users")
                    .key_scalar("ada")
                    .value(write::doc().set("name", "Ada").unwrap())
                    .scoped(SECOND_NAMES.rc())
                    .build()
                    .unwrap(),
            ),
        ),
        Case::operation(
            "delete",
            r#"{
                "delete_from": "users",
                "where": {"op": "gte", "field": ["age"], "value": 18},
                "select": {"fields": ["name"]},
                "expected_version": {"$u64": "18446744073709551615"}
            }"#,
            MAIN,
            BatchOp::Delete(
                write::delete("users")
                    .where_(adult(&MAIN_NAMES))
                    .returning_fields(&MAIN_NAMES, ["name"])
                    .unwrap()
                    .expected_version(u64::MAX)
                    .build()
                    .unwrap(),
            ),
        ),
        Case::operation(
            "delete returning whole records",
            r#"{
                "delete_from": ["second", "users"],
                "where": {"op": "gte", "field": ["age"], "value": 18},
                "select": {}
            }"#,
            &[SECOND_NAMES],
            BatchOp::Delete(
                Delete::with_repo("second", "users")
                    .where_(adult(&SECOND_NAMES))
                    .returning()
                    .build()
                    .unwrap(),
            ),
        ),
    ]
}

/// One row whose field `body` holds `value`.
fn stored(name: &'static str, named: &str, value: DVal) -> Case {
    Case::operation(
        name,
        &format!(r#"{{"insert_into": "users", "values": [{{"body": {named}}}]}}"#),
        MAIN,
        insert(write::doc().set_dval("body", value)),
    )
}

fn values() -> Vec<Case> {
    let map = |entries: Vec<(&str, DVal)>| {
        let mut out = new_map();
        for (name, value) in entries {
            out.insert(MAIN_NAMES.field(name), value);
        }
        DVal::Map(out)
    };
    vec![
        stored(
            "value of every scalar type",
            r#"[
                null,
                false,
                9007199254740991,
                {"$i64": "9007199254740993"},
                {"$i64": "-9223372036854775808"},
                {"$u64": "18446744073709551615"},
                {"$u64": "5"},
                {"$big": "9223372036854775808"},
                1.25,
                {"$f64": "5"},
                {"$f64": "-0"},
                {"$dec": "0.10"},
                "text",
                {"$bin": "AAF_gP8"}
            ]"#,
            DVal::Array(vec![
                DVal::Null,
                DVal::Bool(false),
                DVal::Int((1 << 53) - 1),
                DVal::Int((1 << 53) + 1),
                DVal::Int(i64::MIN),
                DVal::Uint(u64::MAX),
                DVal::Int(5),
                DVal::Uint(1 << 63),
                DVal::Float(1.25),
                DVal::Float(5.0),
                DVal::Float(-0.0),
                DVal::String("0.10".to_owned()),
                DVal::String("text".to_owned()),
                DVal::Binary(vec![0, 1, 127, 128, 255]),
            ]),
        ),
        // Keys of one, two and four bytes; `$i64` beside another key is data.
        stored(
            "value of nested maps",
            r#"{
                "address": {"city": "Z", "zip": 1},
                "tags": {"$i64": "no tag", "id": []}
            }"#,
            map(vec![
                (
                    "address",
                    map(vec![
                        ("city", DVal::String("Z".to_owned())),
                        ("zip", DVal::Int(1)),
                    ]),
                ),
                (
                    "tags",
                    map(vec![
                        ("$i64", DVal::String("no tag".to_owned())),
                        ("id", DVal::Array(Vec::new())),
                    ]),
                ),
            ]),
        ),
        stored(
            "value of maps that look like tags and expressions",
            r#"[
                {"$map": {"$i64": 5}},
                {"$map": {"$fn": {"$map": {"$fn": "NOW"}}}}
            ]"#,
            DVal::Array(vec![
                map(vec![("$i64", DVal::Int(5))]),
                map(vec![(
                    "$fn",
                    map(vec![("$fn", DVal::String("NOW".to_owned()))]),
                )]),
            ]),
        ),
        stored(
            "value computed by the server",
            r#"[
                {"$fn": "NOW"},
                {
                    "$fn": {
                        "name": "coalesce",
                        "args": [{"$ref": "name"}, {"$ref": ["address", "city"]}, "x"]
                    }
                },
                {
                    "$cond": {
                        "if": {"op": "eq", "field": ["age"], "value": {"$ref": ["total"]}},
                        "then": 1,
                        "else": {"$expr": {"op": "neg", "args": [2]}}
                    }
                }
            ]"#,
            DVal::Array(vec![
                DVal::Executable(val::func_simple("NOW")),
                DVal::Executable(val::func(
                    "coalesce",
                    [
                        val::col(&MAIN_NAMES, "name").unwrap(),
                        val::col(&MAIN_NAMES, ["address", "city"]).unwrap(),
                        "x".into(),
                    ],
                )),
                DVal::Executable(val::cond(
                    filter::eq(&MAIN_NAMES, "age", val::col(&MAIN_NAMES, "total").unwrap())
                        .unwrap(),
                    1,
                    val::neg(2),
                )),
            ]),
        ),
        // With `$map` a map is data, whatever stands beside its `$` key.
        Case::operation(
            "update with maps that look like expressions with more keys",
            r#"{
                "update": "users",
                "set": {
                    "body": {"$map": {"$query": "adults", "path": "[0].name"}},
                    "tags": [{"$map": {"$fn": "x", "note": 1}}]
                }
            }"#,
            MAIN,
            BatchOp::Update(shamir_query_types::write::UpdateOp {
                update: TableRef::new("users"),
                where_clause: None,
                set: map(vec![
                    (
                        "body",
                        map(vec![
                            ("$query", DVal::String("adults".to_owned())),
                            ("path", DVal::String("[0].name".to_owned())),
                        ]),
                    ),
                    (
                        "tags",
                        DVal::Array(vec![map(vec![
                            ("$fn", DVal::String("x".to_owned())),
                            ("note", DVal::Int(1)),
                        ])]),
                    ),
                ]),
                select: None,
                expected_version: None,
            }),
        ),
        Case::operation(
            "set and update with computed values",
            r#"{
                "update": "users",
                "set": {
                    "age": {"$expr": {"op": "add", "args": [1, 2]}},
                    "address": {"city": {"$fn": "NOW"}}
                }
            }"#,
            MAIN,
            BatchOp::Update(shamir_query_types::write::UpdateOp {
                update: TableRef::new("users"),
                where_clause: None,
                set: map(vec![
                    ("age", DVal::Executable(val::add(1, 2))),
                    (
                        "address",
                        map(vec![("city", DVal::Executable(val::func_simple("NOW")))]),
                    ),
                ]),
                select: None,
                expected_version: None,
            }),
        ),
    ]
}

pub(in crate::tests) fn batches() -> Vec<Case> {
    [options(), references(), nested()]
        .into_iter()
        .flatten()
        .collect()
}

fn options() -> Vec<Case> {
    let limits = BatchLimits {
        max_queries: 20,
        max_dependency_depth: 5,
        max_execution_time_secs: 6,
        max_result_size: 7000,
        max_nesting_depth: 2,
        max_iterations: 9,
        max_total_queries: 21,
        max_total_work: 22,
        max_page_size: 23,
        max_offset: 24,
    };
    let second = QueryEntry {
        return_result: false,
        after: vec![OpSlot(0)],
        when: Some(filter::value_eq(1, 1)),
        abort_on_skip: true,
        ..entry(insert(ada()))
    };
    let batch = body([entry(read("users")), second])
        .with_id(41)
        .with_transactional(true)
        .with_isolation(Some(IsolationLevel::Serializable))
        .with_durability(Some(RequestDurability::Synced))
        .with_index_visibility(Some(IndexVisibility::Async))
        .with_visibility_wait(Some(VisibilityWait::Bounded { timeout_ms: 250 }))
        .with_return_only(Some(vec![OpSlot(1)]))
        .with_return_all(false)
        .with_limits(limits);
    let request = |batch: BatchRequest| shamir_query_types::wire::DbRequest::Execute {
        query_version: 5,
        db: "app".to_owned(),
        batch: batch.with_scopes(vec![MAIN_NAMES.scope()]),
    };
    vec![
        Case::request(
            "batch with every option",
            r#"{
                "op": "execute",
                "query_version": 5,
                "db": "app",
                "batch": {
                    "id": 41,
                    "name": "a local label",
                    "transactional": true,
                    "isolation": "serializable",
                    "durability": "synced",
                    "index_visibility": "async",
                    "visibility_wait": {"mode": "bounded", "timeout_ms": 250},
                    "queries": {
                        "all": {"from": "users"},
                        "@add": {
                            "insert_into": "users",
                            "values": [{"name": "Ada", "age": 37}],
                            "return_result": false,
                            "after": ["all"],
                            "when": {"op": "value_compare", "left": 1, "cmp": "eq", "right": 1},
                            "abort_on_skip": true
                        }
                    },
                    "return_only": ["add"],
                    "limits": {
                        "max_queries": 20,
                        "max_dependency_depth": 5,
                        "max_execution_time_secs": 6,
                        "max_result_size": 7000,
                        "max_nesting_depth": 2,
                        "max_iterations": 9,
                        "max_total_queries": 21,
                        "max_total_work": 22,
                        "max_page_size": 23,
                        "max_offset": 24
                    }
                }
            }"#,
            request(batch),
        ),
        // A text id stays with the caller; a left-out `return_all` lets
        // `return_result` of each entry decide; a left-out limit is the default.
        Case::request(
            "batch with the defaults",
            r#"{
                "op": "execute",
                "query_version": 5,
                "db": "app",
                "batch": {
                    "id": "setup",
                    "queries": {
                        "all": {"from": "users"}
                    },
                    "limits": {"max_queries": 20}
                }
            }"#,
            request(
                body([entry(read("users"))])
                    .with_id(0)
                    .with_return_all(false)
                    .with_limits(BatchLimits {
                        max_queries: 20,
                        ..BatchLimits::default()
                    }),
            ),
        ),
    ]
}

fn references() -> Vec<Case> {
    let field = |name: &str| NavStep::Field(MAIN_NAMES.field(name));
    let named = Query::from("users")
        .with_scope(MAIN_NAMES.rc())
        .select(["name"])
        .unwrap_build();
    let second = |step: NavStep| {
        let query = Query::with_repo("second", "users")
            .with_scope(SECOND_NAMES.rc())
            .where_(
                filter::eq(
                    &SECOND_NAMES,
                    "id",
                    val::qref_steps(0, vec![NavStep::Index(0), step]),
                )
                .unwrap(),
            );
        BatchOp::Read(query.unwrap_build())
    };
    vec![
        Case::batch(
            "$query into records",
            r#"{
                "source": {"from": "users"},
                "whole": {
                    "from": "users",
                    "where": {"op": "in", "field": ["age"], "values": [{"$query": "source"}]}
                },
                "column": {
                    "from": "users",
                    "where": {"op": "eq", "field": ["age"], "value": {"$query": "@source", "path": "[].age"}}
                },
                "nested": {
                    "from": "users",
                    "where": {
                        "op": "eq",
                        "field": ["age"],
                        "value": {"$query": "source", "path": ".records[12].address.zip"}
                    }
                },
                "count": {
                    "from": "users",
                    "where": {"op": "eq", "field": ["age"], "value": {"$query": "source", "path": "count"}}
                }
            }"#,
            MAIN,
            body([
                entry(read("users")),
                entry(BatchOp::Read(
                    Query::from("users")
                        .with_scope(MAIN_NAMES.rc())
                        .where_(filter::in_(&MAIN_NAMES, "age", [val::qref_all(0)]).unwrap())
                        .unwrap_build(),
                )),
                entry(of_age(val::qref_steps(0, vec![NavStep::All, field("age")]))),
                entry(of_age(val::qref_steps(
                    0,
                    vec![NavStep::Index(12), field("address"), field("zip")],
                ))),
                entry(of_age(val::qref_steps(0, vec![NavStep::Count]))),
            ]),
        ),
        // The names of a path belong to the repository of the operation it
        // reads, not of the one it stands in.
        Case::batch(
            "$query into columns and ids of another repository",
            r#"{
                "source": {
                    "from": "users",
                    "select": {"items": [{"type": "field", "path": ["name"]}]}
                },
                "by_column": {
                    "from": ["second", "users"],
                    "where": {"op": "eq", "field": ["id"], "value": {"$query": "source", "path": "[0].name"}}
                },
                "by_id": {
                    "from": ["second", "users"],
                    "where": {"op": "eq", "field": ["id"], "value": {"$query": "source", "path": "[0]._id"}}
                },
                "by_field": {
                    "from": ["second", "users"],
                    "where": {"op": "eq", "field": ["id"], "value": {"$query": "source", "path": "[0].age"}}
                }
            }"#,
            BOTH,
            body([
                entry(BatchOp::Read(named)),
                entry(second(NavStep::ProjectedColumn(OutputSlot(0)))),
                entry(second(NavStep::Identity)),
                entry(second(field("age"))),
            ]),
        ),
        Case::batch(
            "$query in a written value and in a call",
            r#"{
                "source": {"from": "users"},
                "copy": {
                    "insert_into": "users",
                    "values": [{"age": {"$query": "source", "path": "[0].age"}}]
                },
                "done": {
                    "call": "report",
                    "params": [{"$query": "copy", "path": "count"}, 1],
                    "repo": "second"
                },
                "after": {
                    "call": "report",
                    "params": [{"$query": "done", "path": "total"}]
                }
            }"#,
            BOTH,
            body([
                entry(read("users")),
                entry(insert(write::doc().set_dval(
                    "age",
                    DVal::Executable(val::qref_steps(0, vec![NavStep::Index(0), field("age")])),
                ))),
                entry(BatchOp::Call(CallOp::in_repo(
                    "report",
                    "second",
                    [val::qref_steps(1, vec![NavStep::Count]), val::lit(1)],
                ))),
                entry(BatchOp::Call(CallOp::new(
                    "report",
                    [val::qref_steps(
                        2,
                        vec![NavStep::Field(SECOND_NAMES.field("total"))],
                    )],
                ))),
            ]),
        ),
    ]
}

fn nested() -> Vec<Case> {
    let mut bind = new_map();
    bind.insert(BindingSlot(0), val::qref_steps(0, vec![NavStep::Count]));
    bind.insert(BindingSlot(1), FilterValue::Int(9));
    let sub_batch = BatchOp::Batch(SubBatchOp {
        batch: body([entry(of_age(val::param(1))), entry(of_age(val::param(0)))])
            .with_return_all(false),
        bind,
    });
    let turn = write::doc()
        .set_dval("age", DVal::Executable(val::param(0)))
        .set("name", "seen")
        .unwrap();
    let for_each = BatchOp::ForEach(ForEachOp {
        over: val::qref_steps(
            0,
            vec![NavStep::All, NavStep::Field(MAIN_NAMES.field("age"))],
        ),
        bind_row: BindingSlot(0),
        batch: body([entry(insert(turn))]).with_return_all(false),
    });
    let into_nested = |steps: Vec<NavStep>| entry(of_age(val::qref_steps(1, steps)));
    vec![
        Case::batch(
            "nested batch and references into it",
            r#"{
                "source": {"from": "users"},
                "inner": {
                    "batch": {
                        "id": 1,
                        "queries": {
                            "first": {
                                "from": "users",
                                "where": {"op": "eq", "field": ["age"], "value": {"$param": "low"}}
                            },
                            "second": {
                                "from": "users",
                                "where": {"op": "eq", "field": ["age"], "value": {"$param": "@many"}}
                            }
                        }
                    },
                    "bind": {
                        "many": {"$query": "source", "path": "count"},
                        "low": 9
                    }
                },
                "of_inner": {
                    "from": "users",
                    "where": {"op": "eq", "field": ["age"], "value": {"$query": "inner", "path": "second[0].age"}}
                }
            }"#,
            MAIN,
            body([
                entry(read("users")),
                entry(sub_batch),
                into_nested(vec![
                    NavStep::NestedResult(OpSlot(1)),
                    NavStep::Index(0),
                    NavStep::Field(MAIN_NAMES.field("age")),
                ]),
            ]),
        ),
        Case::batch(
            "loop and references into it",
            r#"{
                "source": {"from": "users"},
                "loop": {
                    "over": {"$query": "source", "path": "[].age"},
                    "bind_row": "row",
                    "for_each": {
                        "id": 1,
                        "queries": {
                            "add": {
                                "insert_into": "users",
                                "values": [{"age": {"$param": "row"}, "name": "seen"}]
                            }
                        }
                    }
                },
                "of_loop": {
                    "from": "users",
                    "where": {"op": "eq", "field": ["age"], "value": {"$query": "loop", "path": "[3].add.count"}}
                }
            }"#,
            MAIN,
            body([
                entry(read("users")),
                entry(for_each),
                into_nested(vec![
                    NavStep::Index(3),
                    NavStep::NestedResult(OpSlot(0)),
                    NavStep::Count,
                ]),
            ]),
        ),
    ]
}

pub(in crate::tests) fn streams() -> Vec<Case> {
    let source = || {
        SourceBuilder::table("users")
            .filter(filter::gte(&MAIN_NAMES, "age", 18).unwrap())
            .events(EventMask::Put)
            .build()
    };
    let mut bind = new_map();
    bind.insert(
        BindingSlot(0),
        val::event(ReactiveEventField::CommitVersion),
    );
    let audit = write::doc()
        .set_dval(
            "name",
            DVal::Executable(val::event(ReactiveEventField::Table)),
        )
        .set_dval("age", DVal::Executable(val::param(0)));
    let reaction = SubBatchOp {
        batch: body([entry(insert(audit))]).with_return_all(false),
        bind,
    };
    let on_change = CallOp::in_repo(
        "on_change",
        "second",
        [
            val::event(ReactiveEventField::Op),
            val::event(ReactiveEventField::Key),
        ],
    );
    vec![
        Case::operation(
            "subscribe",
            r#"{
                "subscribe": [
                    {
                        "table": "users",
                        "filter": {"op": "gte", "field": ["age"], "value": 18},
                        "events": "put"
                    },
                    {"table": ["second", "orders"], "events": "all"}
                ],
                "deliver": "keys",
                "initial": true,
                "from_version": 7,
                "incarnations": true
            }"#,
            BOTH,
            BatchOp::Subscribe(
                Subscribe::source(source())
                    .add_source(
                        SourceBuilder::table(TableRef::with_repo("second", "orders")).build(),
                    )
                    .deliver_keys()
                    .with_initial()
                    .from_version(7)
                    .incarnations()
                    .build(),
            ),
        ),
        Case::operation(
            "subscribe with the defaults",
            r#"{
                "subscribe": [{"table": "users", "events": "delete"}]
            }"#,
            MAIN,
            BatchOp::Subscribe(
                Subscribe::source(
                    SourceBuilder::table("users")
                        .events(EventMask::Delete)
                        .build(),
                )
                .build(),
            ),
        ),
        Case::operation(
            "subscribe with a reaction",
            r#"{
                "subscribe": [
                    {
                        "table": "users",
                        "filter": {"op": "gte", "field": ["age"], "value": 18},
                        "events": "put"
                    }
                ],
                "deliver": {
                    "batch": {
                        "batch": {
                            "id": 1,
                            "queries": {
                                "audit": {
                                    "insert_into": "users",
                                    "values": [{"name": {"$event": "table"}, "age": {"$param": "at"}}]
                                }
                            }
                        },
                        "bind": {"at": {"$event": "commit_version"}}
                    }
                }
            }"#,
            MAIN,
            BatchOp::Subscribe(Subscribe::source(source()).deliver_batch(reaction).build()),
        ),
        Case::operation(
            "subscribe with a call",
            r#"{
                "subscribe": [
                    {
                        "table": "users",
                        "filter": {"op": "gte", "field": ["age"], "value": 18},
                        "events": "put"
                    }
                ],
                "deliver": {
                    "call": {
                        "call": "on_change",
                        "params": [{"$event": "op"}, {"$event": "key"}],
                        "repo": "second"
                    }
                }
            }"#,
            BOTH,
            BatchOp::Subscribe(Subscribe::source(source()).deliver_call(on_change).build()),
        ),
        Case::operation(
            "unsubscribe",
            r#"{
                "unsubscribe": 9
            }"#,
            NONE,
            BatchOp::Unsubscribe(UnsubscribeOp { unsubscribe: 9 }),
        ),
    ]
}
