//! Writes and their data, calls, batches with nested bodies, subscriptions.

use std::rc::Rc;

use shamir_query_builder::batch::{Batch, Durability, IndexVisibility, Isolation};
use shamir_query_builder::dict::{Detached, FieldResolver};
use shamir_query_builder::val::{self, NavStepInput};
use shamir_query_builder::write::{
    delete, doc, insert, update, upsert, Delete, Doc, Insert, Update, UpdateReturnMode, Upsert,
};
use shamir_query_builder::{filter, EventMask, Query, SourceBuilder, Subscribe};
use shamir_query_types::batch::{BatchLimits, VisibilityWait};
use shamir_query_types::filter::filter_value::ReactiveEventField;
use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::write::DVal;
use shamir_query_types::{CallOp, TableRef};

use super::app::{exact, App, Rows, Way};
use super::reads::bind;
use crate::json::Json;

pub(super) fn rows<W: Way>(app: &App<W>) -> Rows<W> {
    [
        inserts(app),
        updates(app),
        upserts(app),
        deletes(app),
        calls(app),
        options(app),
        conditions(app),
        nested(app),
        loops(app),
        streams(app),
        computed(app),
    ]
    .into_iter()
    .flatten()
    .collect()
}

fn ada() -> Doc {
    let name = doc().set("name", "Ada").unwrap();
    name.set("age", 37).unwrap()
}

fn of_ada() -> Insert {
    insert("users").row(ada())
}

fn adults(scope: &Rc<dyn FieldResolver>) -> Filter {
    filter::gte(scope, "age", 18).unwrap()
}

fn inserted<W: Way>(app: &App<W>, insert: Insert) -> W::Request {
    app.with(|batch| {
        batch.try_insert("a", insert, &app.main).unwrap();
    })
}

fn updated<W: Way>(app: &App<W>, update: Update) -> W::Request {
    app.with(|batch| {
        batch.try_update("a", update).unwrap();
    })
}

/// Rows that differ in one stored value only.
pub(super) fn of_value<W: Way>(app: &App<W>, entry: &Json) -> Option<W::Request> {
    if let Some(values) = entry.get("values") {
        let body = values.as_array()?.first()?.get("body")?;
        let row = doc().set_literal("body", exact(body));
        return Some(inserted(app, insert("users").row(row)));
    }
    let set = doc().set_literal("body", exact(entry.get("set")?.get("body")?));
    let update = update("users").scoped(app.main.clone()).set(set);
    Some(updated(app, update))
}

fn inserts<W: Way>(app: &App<W>) -> Rows<W> {
    let bob = doc().set("name", "Bob").unwrap();
    let or_select = of_ada().on_conflict_select(&app.main, ["name", "age"]);
    vec![
        ("insert", inserted(app, of_ada())),
        ("insert two records", inserted(app, of_ada().row(bob))),
        (
            "insert or select on conflict",
            inserted(app, or_select.unwrap()),
        ),
        (
            "alias with a marker",
            app.with(|batch| {
                batch.try_insert("@a", of_ada(), &app.main).unwrap();
            }),
        ),
    ]
}

fn updates<W: Way>(app: &App<W>) -> Rows<W> {
    let name = || doc().set("name", "Ada").unwrap();
    let users = || update("users").scoped(app.main.clone()).set(name());
    let all = Update::with_repo("second", "users").scoped(app.second.clone());
    let all = all.set(name()).where_(adults(&app.second));
    let all = all.returning_fields(UpdateReturnMode::All, &app.second, ["name"]);
    let all = all.unwrap().expected_version(u64::MAX);
    vec![
        ("update", updated(app, users().where_(adults(&app.main)))),
        ("update returning all", updated(app, all)),
        (
            "update returning changed",
            updated(app, users().returning(UpdateReturnMode::Changed)),
        ),
        (
            "update returning unchanged",
            updated(app, users().returning(UpdateReturnMode::Unchanged)),
        ),
    ]
}

fn upserts<W: Way>(app: &App<W>) -> Rows<W> {
    let one = || doc().set("id", 1).unwrap();
    let record = one().set("name", "Ada").unwrap().set("age", 37).unwrap();
    let by_id = upsert("users").scoped(app.main.clone());
    let by_id = by_id.key(one()).value(record);
    let by_name = Upsert::with_repo("second", "users").scoped(app.second.clone());
    let by_name = by_name.key_scalar("ada").value(ada());
    let upserted = |upsert: Upsert| {
        app.with(|batch| {
            batch.try_upsert("a", upsert).unwrap();
        })
    };
    vec![
        ("upsert", upserted(by_id)),
        ("upsert by a scalar key", upserted(by_name)),
    ]
}

fn deletes<W: Way>(app: &App<W>) -> Rows<W> {
    let of_main = || delete("users").scoped(app.main.clone());
    let of_main = || of_main().where_(adults(&app.main));
    let names = of_main().returning_fields(&app.main, ["name"]).unwrap();
    let records = Delete::with_repo("second", "users").scoped(app.second.clone());
    let records = records.where_(adults(&app.second)).returning();
    let deleted = |delete: Delete| {
        app.with(|batch| {
            batch.try_delete("a", delete).unwrap();
        })
    };
    vec![
        ("delete", deleted(of_main())),
        (
            "delete returning fields",
            deleted(names.expected_version(9)),
        ),
        ("delete returning records", deleted(records)),
    ]
}

fn calls<W: Way>(app: &App<W>) -> Rows<W> {
    let params = [
        val::lit(37),
        val::lit("Ada"),
        val::null(),
        val::func_simple("NOW"),
    ];
    let nothing: [FilterValue; 0] = [];
    vec![
        (
            "call",
            app.with(|batch| {
                batch.call("a", "people.reindex", params);
            }),
        ),
        (
            "call without arguments",
            app.with(|batch| {
                batch.call_in_repo("a", "people.audit", "second", nothing);
            }),
        ),
        (
            "call with a result",
            app.with(|batch| {
                let source = app.users().select(["name"]);
                let source = batch.try_query("source", source).unwrap();
                let names = source.column(&app.main, [NavStepInput::Output(0)]);
                batch.call("audit", "people.audit", [names.unwrap()]);
            }),
        ),
    ]
}

fn options<W: Way>(app: &App<W>) -> Rows<W> {
    // The operation of each of these rows is the same insert.
    let with = |option: fn(&mut Batch<W>)| {
        app.with(|batch| {
            batch.try_insert("a", of_ada(), &app.main).unwrap();
            option(batch);
        })
    };
    let isolated = |isolation| {
        app.with(|batch| {
            batch.try_insert("a", of_ada(), &app.main).unwrap();
            batch.transactional().isolation(isolation);
        })
    };
    vec![
        (
            // A text id is 0 on the wire.
            "batch with a name and an id of text",
            with(|batch| {
                batch.name("nightly").id(0);
            }),
        ),
        (
            "batch with the greatest id",
            with(|batch| {
                batch.id(u64::MAX);
            }),
        ),
        (
            "batch transactional",
            with(|batch| {
                batch.transactional();
            }),
        ),
        ("batch snapshot", isolated(Isolation::Snapshot)),
        ("batch serializable", isolated(Isolation::Serializable)),
        ("batch pessimistic", isolated(Isolation::Pessimistic)),
        (
            "batch buffered",
            with(|batch| {
                batch.durability(Durability::Buffered);
            }),
        ),
        (
            "batch synced",
            with(|batch| {
                batch.durability(Durability::Synced);
            }),
        ),
        (
            "batch with sync indexes",
            with(|batch| {
                batch.index_visibility(IndexVisibility::Sync);
            }),
        ),
        (
            "batch with async indexes",
            with(|batch| {
                batch.index_visibility(IndexVisibility::Async);
            }),
        ),
        (
            "batch that waits",
            with(|batch| {
                batch.visibility_wait(VisibilityWait::Bounded { timeout_ms: 250 });
            }),
        ),
        ("batch that returns nothing by itself", with(|_| ())),
        (
            "batch that returns one result",
            app.with(|batch| {
                batch.try_insert("a", of_ada(), &app.main).unwrap();
                batch.try_insert("b", of_ada(), &app.main).unwrap();
                batch.return_only(["b"]);
            }),
        ),
        (
            "batch with limits",
            with(|batch| {
                batch.limits(BatchLimits {
                    max_queries: 20,
                    max_offset: 7,
                    ..BatchLimits::default()
                });
            }),
        ),
    ]
}

fn conditions<W: Way>(app: &App<W>) -> Rows<W> {
    let main = &app.main;
    let is = |age: i64| filter::gte(main, "age", age).unwrap();
    let body = |text: &str| insert("users").row(doc().set("body", text).unwrap());
    // `try_update` has no silent form, so the scope is declared by the inserts.
    let silent = update("users").scoped(Rc::new(Detached(main.clone())));
    let silent = silent.set(doc().set("age", 38).unwrap()).build().unwrap();
    vec![
        (
            "batch with conditions",
            app.with(|batch| {
                let first = batch.try_insert("a", of_ada(), main).unwrap();
                let silent = batch.op_silent("silent", silent);
                batch.after(&silent, &first);
                let guarded = batch.try_insert("guarded", of_ada(), main).unwrap();
                batch.after(&guarded, &first).after(&guarded, &silent);
                batch.when(&guarded, is(18)).abort_on_skip(&guarded);
                let referring = batch.try_insert("referring", of_ada(), main).unwrap();
                let age = first.first().field(main, [NavStepInput::Key("age".into())]);
                batch.when(&referring, filter::value_gte(age.unwrap(), 18));
            }),
        ),
        (
            "batch with branches",
            app.with(|batch| {
                let old = batch.try_insert("old", body("old"), main).unwrap();
                batch.when(&old, is(65));
                let adult = batch.try_insert("adult", body("adult"), main).unwrap();
                batch.when(&adult, filter::and([filter::not(is(65)), is(18)]));
                let young = batch.try_insert("young", body("young"), main).unwrap();
                batch.when(&young, filter::not(filter::or([is(65), is(18)])));
            }),
        ),
    ]
}

/// `users` with their ages only.
fn ages<W: Way>(app: &App<W>) -> Query {
    app.users().select(["age"])
}

fn age_and_name(slots: [u64; 2]) -> Insert {
    let row = doc().set("age", val::param(slots[0])).unwrap();
    insert("users").row(row.set("name", val::param(slots[1])).unwrap())
}

fn nested<W: Way>(app: &App<W>) -> Rows<W> {
    let mut add = app.batch();
    add.try_insert("add", age_and_name([0, 1]), &app.main)
        .unwrap();
    let mut tagged = app.batch();
    let row = doc().set("age", val::param(0)).unwrap();
    tagged
        .try_insert("$i64", insert("users").row(row), &app.main)
        .unwrap();
    vec![
        (
            "batch in a batch",
            app.with(|batch| {
                let source = batch.try_query("source", ages(app)).unwrap();
                let years = source.first().field(&app.main, [NavStepInput::Output(0)]);
                let bound = bind([years.unwrap(), val::lit("Ada")]);
                let nested = batch.sub_batch("nested", W::body(add), bound);
                batch.after(&nested, &source);
            }),
        ),
        (
            "batch with a binding named like a tag",
            app.with(|batch| {
                batch.sub_batch("$fn", W::body(tagged), bind([val::lit(5)]));
            }),
        ),
    ]
}

fn loops<W: Way>(app: &App<W>) -> Rows<W> {
    let years = || doc().set("age", val::param(0)).unwrap();
    // `try_upsert` has no silent form either.
    let save = upsert("users").scoped(Rc::new(Detached(app.main.clone())));
    let save = save.key(years()).value(years()).build().unwrap();
    let mut saving = app.batch();
    saving.op_silent("save", save);
    let mut adding = app.batch();
    let add = Insert::with_repo("second", "users").row(years());
    adding.try_insert("add", add, &app.second).unwrap();
    vec![
        (
            "loop over a result",
            app.with(|batch| {
                let source = batch.try_query("source", ages(app)).unwrap();
                let over = source.column(&app.main, [NavStepInput::Output(0)]);
                let turns = batch.for_each("loop", over.unwrap(), 0, W::body(saving));
                batch.after(&turns, &source);
            }),
        ),
        (
            "loop in another repository",
            app.with(|batch| {
                batch.for_each("loop", vec![18_i64, 65], 0, W::body(adding));
            }),
        ),
    ]
}

fn streams<W: Way>(app: &App<W>) -> Rows<W> {
    let of_users = || SourceBuilder::table("users");
    let of_second = || SourceBuilder::table(TableRef::with_repo("second", "users"));
    let users = || Subscribe::source(of_users().build());
    let put = of_users().filter(adults(&app.main)).events(EventMask::Put);
    let city = filter::exists(&app.second, "city").unwrap();
    let deleted = of_second().filter(city).events(EventMask::Delete);
    let two = Subscribe::source(put.build()).add_source(deleted.build());
    let two = two.with_initial().from_version((1 << 53) + 1);
    let changed = [val::event(ReactiveEventField::Key)];
    let changed = CallOp::in_repo("people.changed", "second", changed);
    let called = Subscribe::source(of_second().build()).deliver_call(changed);
    let future = Subscribe::source(of_users().filter(adults(&app.main)).build());
    let email = filter::eq(&app.main, "email", "ada@example.com").unwrap();
    let subscribed = |subscribe: Subscribe| {
        app.with(|batch| {
            batch.subscribe("a", subscribe.build());
        })
    };
    vec![
        ("subscribe", subscribed(users())),
        ("subscribe to two tables", subscribed(two.incarnations())),
        ("subscribe to keys", subscribed(users().deliver_keys())),
        ("subscribe with a call", subscribed(called)),
        (
            "subscribe beside a read",
            app.with(|batch| {
                let present = app.users().where_(email);
                batch.try_query("present", present).unwrap();
                batch.subscribe("future", future.build());
            }),
        ),
        (
            "unsubscribe",
            app.with(|batch| {
                batch.unsubscribe("a", u64::MAX);
            }),
        ),
    ]
}

/// The same expressions at every depth of a new record and of a change.
fn computed<W: Way>(app: &App<W>) -> Rows<W> {
    let id = |name: &str| app.main.field(name).unwrap();
    let column = |path: &[&str]| val::col(&app.main, path).unwrap();
    let joined = [
        column(&["email"]),
        column(&["address", "city"]),
        val::lit("x"),
        val::lit(1.5),
        val::null(),
    ];
    let choice = val::cond(filter::value_gt(2, 1), "yes", "no");
    let body = DVal::Map(
        [
            (id("created_at"), DVal::Executable(val::func_simple("NOW"))),
            (
                id("name"),
                DVal::Executable(val::func("strings/concat", joined)),
            ),
            (id("score"), DVal::Executable(val::add(1, val::neg(2)))),
            (id("tags"), DVal::Array(vec![DVal::Executable(choice)])),
        ]
        .into_iter()
        .collect(),
    );
    let row = doc().set_dval("body", body.clone());
    let change = update("users").scoped(app.main.clone());
    vec![
        (
            "insert computed values",
            inserted(app, insert("users").row(row)),
        ),
        (
            "update to computed values",
            updated(app, change.set(doc().set_dval("body", body))),
        ),
    ]
}

/// Writes no row of the corpus has.
pub(super) fn more<W: Way>(app: &App<W>) -> Rows<W> {
    let floats = |value: f64| doc().set("score", value).unwrap().set("total", -value);
    let row = floats(0.0).unwrap();
    let change = update("users").scoped(app.main.clone());
    vec![
        (
            "insert whole and negative floats",
            inserted(app, insert("users").row(row)),
        ),
        (
            "update to whole and negative floats",
            updated(app, change.set(floats(2.0).unwrap())),
        ),
    ]
}
