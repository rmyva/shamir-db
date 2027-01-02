//! Reads: filters and their values, references to other results, columns, order,
//! pages and versions.

use std::rc::Rc;

use shamir_query_builder::batch::Handle;
use shamir_query_builder::dict::{field_target, FieldResolver};
use shamir_query_builder::query::PendingSelectItem;
use shamir_query_builder::select::{self, AggFunc, AggregateField};
use shamir_query_builder::shamir_collections::{new_map, TMap};
use shamir_query_builder::val::{self, NavStepInput};
use shamir_query_builder::{filter, Query};
use shamir_query_types::filter::{Filter, FilterExprOp, FilterValue};
use shamir_query_types::read::{
    At, BindingSlot, FieldTarget, NavStep, NullsOrder, OpSlot, OrderByItem, OrderDirection,
    OutputSlot, SelectExpr, SelectExprValue, SelectItem,
};
use shamir_query_types::write::DVal;

use super::app::{exact, App, Rows, Way};
use crate::json::Json;
use crate::{Offline, QueryValue};

pub(super) fn rows<W: Way>(app: &App<W>) -> Rows<W> {
    [
        comparisons(app),
        other_filters(app),
        expressions(app),
        operators(app),
        references(app),
        nested_references(app),
        columns(app),
        aggregates(app),
        computed_columns(app),
        groups(app),
        pages(app),
        versions(app),
        repositories(app),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// A read of `users` under one condition.
fn when<W: Way>(app: &App<W>, condition: Filter) -> W::Request {
    app.read(app.users().where_(condition))
}

/// Rows that differ in one compared value only.
pub(super) fn of_value<W: Way>(app: &App<W>, entry: &Json) -> Option<W::Request> {
    let condition = entry.get("where")?;
    let score = QueryValue::List(vec!["score".into()]);
    if condition.get("op")?.as_str()? != "eq" || condition.get("field").map(exact)? != score {
        return None;
    }
    let value = FilterValue::from(exact(condition.get("value")?));
    let equal = filter::eq(&app.main, "score", value);
    Some(when(app, equal.unwrap()))
}

fn comparisons<W: Way>(app: &App<W>) -> Rows<W> {
    let main = &app.main;
    let when = |condition: Result<Filter, _>| when(app, condition.unwrap());
    let city = ["address", "city"];
    let colours = ["blue", "green"];
    vec![
        ("read eq", when(filter::eq(main, "age", 30))),
        ("read ne", when(filter::ne(main, city, "Z"))),
        ("read gt", when(filter::gt(main, "age", 18))),
        ("read gte", when(filter::gte(main, "age", 18))),
        ("read lt", when(filter::lt(main, "age", 90))),
        ("read lte", when(filter::lte(main, "age", 90))),
        ("read in", when(filter::in_(main, "age", [18, 30, 42]))),
        ("read not_in", when(filter::not_in(main, "age", [0, 1]))),
        ("read like", when(filter::like(main, "name", "A%"))),
        ("read i_like", when(filter::ilike(main, "name", "a%"))),
        ("read regex", when(filter::regex(main, "name", "^[A-Z]"))),
        ("read is_null", when(filter::is_null(main, "name"))),
        ("read is_not_null", when(filter::is_not_null(main, "name"))),
        ("read exists", when(filter::exists(main, "name"))),
        ("read not_exists", when(filter::not_exists(main, "email"))),
        (
            "read contains",
            when(filter::contains(main, "tags", "blue")),
        ),
        (
            "read contains_any",
            when(filter::contains_any(main, "tags", colours)),
        ),
        (
            "read contains_all",
            when(filter::contains_all(main, "tags", colours)),
        ),
        ("read between", when(filter::between(main, "age", 18, 65))),
    ]
}

fn other_filters<W: Way>(app: &App<W>) -> Rows<W> {
    let main = &app.main;
    let of_age = |age: i64| filter::eq(main, "age", age).unwrap();
    let combined = filter::and([
        filter::or([of_age(30), of_age(31)]),
        filter::not(filter::is_null(main, "name").unwrap()),
    ]);
    let near = filter::vector_similarity_opts(
        main,
        "embedding",
        vec![0.1, 1.0, -2.5],
        5,
        Some(64),
        Some(2.0),
    );
    let whole = vec![1.0, 1_152_921_504_606_846_976.0, -0.0];
    let whole = filter::vector_similarity(main, "embedding", whole, 5);
    let email = val::col(main, "email").unwrap();
    let odd = filter::computed_with_args(main, "mod", "age", [2], "eq", 1);
    let words = filter::fts(main, "body", "red fox", "or");
    // No builder names the record id; the filter is a type like any other.
    let identity = Filter::Exists {
        field: FieldTarget::RecordIdentity,
    };
    vec![
        ("read the record id", when(app, identity)),
        ("read fts", when(app, words.unwrap())),
        ("read vector_similarity", when(app, near.unwrap())),
        (
            "read vector_similarity of floats that look like integers",
            when(app, whole.unwrap()),
        ),
        ("read computed", when(app, odd.unwrap())),
        (
            "read field",
            when(app, filter::field_eq(main, "name", email).unwrap()),
        ),
        ("read and, or, not", when(app, combined)),
        ("read value_compare eq", when(app, filter::value_eq(1, 2))),
        ("read value_compare ne", when(app, filter::value_ne(1, 2))),
        ("read value_compare gt", when(app, filter::value_gt(1, 2))),
        ("read value_compare gte", when(app, filter::value_gte(1, 2))),
        ("read value_compare lt", when(app, filter::value_lt(1, 2))),
        ("read value_compare lte", when(app, filter::value_lte(1, 2))),
    ]
}

fn expressions<W: Way>(app: &App<W>) -> Rows<W> {
    let main = &app.main;
    let zip = val::col(main, ["address", "zip"]).unwrap();
    let email = val::col(main, "email").unwrap();
    let now = || val::func_simple("NOW");
    let joined = val::func("strings/concat", [val::lit("A"), email, now()]);
    let at_least = |age: i64| filter::gte(main, "age", age).unwrap();
    let group = val::cond(
        at_least(65),
        "senior",
        val::cond(at_least(18), "adult", val::null()),
    );
    let is = |field: &str, value: FilterValue| filter::eq(main, field, value).unwrap();
    vec![
        ("read $ref", when(app, is("age", zip))),
        (
            "read $fn",
            when(app, filter::lt(main, "created_at", now()).unwrap()),
        ),
        ("read $fn with arguments", when(app, is("name", joined))),
        ("read $cond", when(app, is("score", group))),
    ]
}

fn operators<W: Way>(app: &App<W>) -> Rows<W> {
    let unary = [
        ("read $expr neg", FilterExprOp::Neg),
        ("read $expr lower", FilterExprOp::Lower),
        ("read $expr upper", FilterExprOp::Upper),
        ("read $expr trim", FilterExprOp::Trim),
        ("read $expr length", FilterExprOp::Length),
        ("read $expr not", FilterExprOp::Not),
    ];
    let binary = [
        ("read $expr add", FilterExprOp::Add),
        ("read $expr sub", FilterExprOp::Sub),
        ("read $expr mul", FilterExprOp::Mul),
        ("read $expr div", FilterExprOp::Div),
        ("read $expr mod", FilterExprOp::Mod),
        ("read $expr concat", FilterExprOp::Concat),
        ("read $expr and", FilterExprOp::And),
        ("read $expr or", FilterExprOp::Or),
        ("read $expr eq", FilterExprOp::Eq),
        ("read $expr ne", FilterExprOp::Ne),
        ("read $expr gt", FilterExprOp::Gt),
        ("read $expr gte", FilterExprOp::Gte),
        ("read $expr lt", FilterExprOp::Lt),
        ("read $expr lte", FilterExprOp::Lte),
    ];
    let age = || val::col(&app.main, "age").unwrap();
    let score = |args: Vec<FilterValue>, op| {
        when(
            app,
            filter::eq(&app.main, "score", val::expr(op, args)).unwrap(),
        )
    };
    let unary = unary.map(|(name, op)| (name, score(vec![age()], op)));
    let binary = binary.map(|(name, op)| (name, score(vec![age(), val::lit(2)], op)));
    unary.into_iter().chain(binary).collect()
}

/// `source`, and `reader` with an age that `value` takes from it.
fn read_from<W: Way>(
    app: &App<W>,
    source: Query,
    value: impl FnOnce(&Handle) -> FilterValue,
) -> W::Request {
    app.with(|batch| {
        let source = batch.try_query("source", source).unwrap();
        let of_age = filter::eq(&app.main, "age", value(&source)).unwrap();
        batch
            .try_query("reader", app.users().where_(of_age))
            .unwrap();
    })
}

fn key(name: &str) -> [NavStepInput; 1] {
    [NavStepInput::Key(name.to_owned())]
}

fn references<W: Way>(app: &App<W>) -> Rows<W> {
    let (main, second) = (&app.main, &app.second);
    let renamed = || app.users().select([select::named("years", "age")]);
    let elsewhere = || Query::with_repo("second", "users").with_scope(second.clone());
    vec![
        (
            "read $query of a field of a row",
            read_from(app, app.users(), |source| {
                source.first().field(main, key("age")).unwrap()
            }),
        ),
        (
            "read $query of a column",
            read_from(app, renamed(), |source| {
                source.column(main, [NavStepInput::Output(0)]).unwrap()
            }),
        ),
        (
            "read $query of the record ids",
            read_from(app, app.users(), |source| {
                source.column(main, [NavStepInput::Identity]).unwrap()
            }),
        ),
        (
            "read $query of the number of records",
            read_from(app, app.users(), |source| {
                val::qref(source.slot(), main, [NavStepInput::Count]).unwrap()
            }),
        ),
        (
            "read $query of records by their long name",
            read_from(app, app.users(), |source| {
                source.row(1).field(main, key("score")).unwrap()
            }),
        ),
        (
            "read $query of everything",
            read_from(app, app.users(), |source| source.all()),
        ),
        (
            "read $query of another repository",
            read_from(app, elsewhere(), |source| {
                source.first().field(second, key("age")).unwrap()
            }),
        ),
    ]
}

/// The bindings of a body in the order of their slots.
pub(super) fn bind(
    values: impl IntoIterator<Item = FilterValue>,
) -> TMap<BindingSlot, FilterValue> {
    let mut bind = new_map();
    for (slot, value) in (0..).zip(values) {
        bind.insert(BindingSlot(slot), value);
    }
    bind
}

fn nested_references<W: Way>(app: &App<W>) -> Rows<W> {
    let main = &app.main;
    // The body `{found: users WHERE age >= $param}`.
    let found = || {
        let mut body = app.batch();
        let least = filter::gte(main, "age", val::param(0)).unwrap();
        body.try_query("found", app.users().where_(least)).unwrap();
        W::body(body)
    };
    let reader = |value: FilterValue| app.users().where_(filter::eq(main, "age", value).unwrap());
    let ages = || app.users().select(["age"]);
    let least = || bind([val::lit(18)]);
    let limits = || vec![18_i64, 65];
    let first_age = NavStep::Field(main.field("age").unwrap());
    vec![
        (
            "read $query into a nested batch",
            app.with(|batch| {
                let nested = batch.sub_batch("nested", found(), least());
                let steps = vec![
                    NavStep::NestedResult(OpSlot(0)),
                    NavStep::Index(0),
                    first_age,
                ];
                let age = val::qref_steps(nested.slot(), steps);
                batch.try_query("reader", reader(age)).unwrap();
            }),
        ),
        (
            "read $query into a loop",
            app.with(|batch| {
                let turns = batch.for_each("loop", limits(), 0, found());
                let steps = vec![
                    NavStep::Index(1),
                    NavStep::NestedResult(OpSlot(0)),
                    NavStep::Count,
                ];
                let count = val::qref_steps(turns.slot(), steps);
                batch.try_query("reader", reader(count)).unwrap();
            }),
        ),
        (
            "read in a nested batch",
            app.with(|batch| {
                batch.sub_batch("nested", found(), least());
            }),
        ),
        (
            "read in a loop",
            app.with(|batch| {
                let source = batch.try_query("source", ages()).unwrap();
                let over = source.column(main, [NavStepInput::Output(0)]).unwrap();
                batch.for_each("loop", over, 0, found());
            }),
        ),
    ]
}

/// A read of `users` with these columns.
fn select<W: Way, const N: usize>(app: &App<W>, items: [PendingSelectItem; N]) -> W::Request {
    app.read(app.users().select(items))
}

fn columns<W: Way>(app: &App<W>) -> Rows<W> {
    let city = select::field(&app.main, ["address", "city"]).unwrap();
    let identity = select::field_target_item(FieldTarget::RecordIdentity, 2);
    let years = || select::named("years", "age");
    vec![
        ("read everything", app.read(app.users())),
        (
            "read select all",
            select(app, [select::unnamed(select::all())]),
        ),
        (
            "read select distinct",
            app.read(app.users().select(["name"]).distinct()),
        ),
        (
            "read select fields",
            select(
                app,
                [
                    years(),
                    select::unnamed(city),
                    select::named("key", identity),
                ],
            ),
        ),
        (
            "read renamed columns",
            select(app, [years(), select::named("n", select::count_all(1))]),
        ),
        (
            "read a column named like an expression",
            select(app, [select::named("$fn", "body")]),
        ),
    ]
}

fn aggregates<W: Way>(app: &App<W>) -> Rows<W> {
    let main = &app.main;
    let one = |label: &str, item: Result<SelectItem, _>| {
        select(app, [select::named(label, item.unwrap())])
    };
    let rows = SelectItem::Aggregate {
        func: AggFunc::Count,
        field: AggregateField::All,
        input: None,
        alias: OutputSlot(0),
        distinct: false,
    };
    let next = val::add(val::col(main, "age").unwrap(), 1);
    let nothing = [
        select::unnamed(select::count_of(val::null(), 0)),
        select::unnamed(select::agg_fn_of("median", val::null(), 1)),
    ];
    let ninth = [val::lit(0.9)];
    let percentile = select::agg_fn_with_args(main, "percentile", "age", 0, ninth);
    vec![
        (
            "read select count_all",
            select(app, [select::unnamed(select::count_all(0))]),
        ),
        (
            "read select count",
            one(
                "age_count",
                select::agg_distinct(main, AggFunc::Count, "age", 0),
            ),
        ),
        (
            "read select sum",
            one("age_sum", select::sum(main, "age", 0)),
        ),
        (
            "read select avg",
            one("age_avg", select::avg(main, "age", 0)),
        ),
        (
            "read select min",
            one("age_min", select::min(main, "age", 0)),
        ),
        (
            "read select max",
            one("age_max", select::max(main, "age", 0)),
        ),
        (
            "read select an aggregate of the row",
            select(app, [select::unnamed(rows)]),
        ),
        (
            "read select an aggregate of a value",
            select(app, [select::unnamed(select::max_of(next, 0))]),
        ),
        (
            "read select an aggregate of the value null",
            select(app, nothing),
        ),
        (
            "read select aggregate_fn",
            select(app, [select::unnamed(percentile.unwrap())]),
        ),
    ]
}

fn computed_columns<W: Way>(app: &App<W>) -> Rows<W> {
    let main = &app.main;
    let field = |name: &str| SelectExpr::Field {
        path: field_target(main, name).unwrap(),
    };
    let literal = |value| SelectExpr::Literal { value };
    let age = SelectExpr::Sub {
        left: Box::new(field("age")),
        right: Box::new(literal(SelectExprValue::Int(1))),
    };
    let share = SelectExpr::Div {
        left: Box::new(field("total")),
        right: Box::new(literal(SelectExprValue::Int(3))),
    };
    let share = SelectExpr::Mul {
        left: Box::new(share),
        right: Box::new(literal(SelectExprValue::Float(1.5))),
    };
    let sum = SelectExpr::Add {
        left: Box::new(age),
        right: Box::new(share),
    };
    let constant = |label: &str, value| select::named(label, select::expr(literal(value)));
    let name = val::col(main, "name").unwrap();
    let loud = select::func("strings/upper", [name], 0);
    vec![
        (
            "read select function",
            select(
                app,
                [
                    select::named("loud", loud),
                    select::unnamed(select::func("NOW", [], 1)),
                ],
            ),
        ),
        (
            "read select expr",
            select(app, [select::unnamed(select::expr(sum))]),
        ),
        (
            "read select constants",
            select(
                app,
                [
                    constant("nothing", SelectExprValue::Null),
                    constant("no", SelectExprValue::Bool(false)),
                    constant("word", SelectExprValue::String("text".to_owned())),
                ],
            ),
        ),
    ]
}

fn groups<W: Way>(app: &App<W>) -> Rows<W> {
    let main = &app.main;
    let city = ["address", "city"];
    let items = [
        select::unnamed(select::field(main, city).unwrap()),
        select::unnamed(select::sum(main, "age", 1).unwrap()),
        select::named("people", select::count_all(2)),
    ];
    let grouped = app.users().select(items).group_by(city).group_by("active");
    let grouped = grouped.having(Filter::Gt {
        field: FieldTarget::Output(OutputSlot(1)),
        value: 20.into(),
    });
    let grouped = grouped.order_by(OrderByItem {
        field: FieldTarget::Output(OutputSlot(2)),
        direction: OrderDirection::Desc,
        nulls: None,
    });
    let first = OrderByItem {
        field: field_target(main, "name").unwrap(),
        direction: OrderDirection::Asc,
        nulls: Some(NullsOrder::First),
    };
    let then = OrderByItem {
        field: field_target(main, ["address", "zip"]).unwrap(),
        direction: OrderDirection::Desc,
        nulls: Some(NullsOrder::Last),
    };
    let last = OrderByItem {
        field: FieldTarget::RecordIdentity,
        direction: OrderDirection::Asc,
        nulls: None,
    };
    let ordered = app.users().order_by(first).order_by(then).order_by(last);
    vec![
        ("read grouped", app.read(grouped)),
        ("read ordered", app.read(ordered)),
    ]
}

fn pages<W: Way>(app: &App<W>) -> Rows<W> {
    let key = vec![
        DVal::Int(30),
        DVal::String("Ada".to_owned()),
        DVal::Null,
        DVal::Float(1.5),
        DVal::Int((1 << 53) + 1),
    ];
    let last = "8DfbjXLth7APvt3qQPgtf".parse().unwrap();
    let after = app.users().order_by_asc("age");
    let after = after.after_with_id(key, Some(10), Some(last));
    let of_age = |age: i64| filter::eq(&app.main, "age", age).unwrap();
    let adults = filter::gte(&app.main, "age", 18).unwrap();
    let counted = app.users().where_(adults).count_total(true);
    vec![
        (
            "read limit and offset",
            app.read(app.users().limit(10).offset(20)),
        ),
        ("read page", app.read(app.users().page(2, 25))),
        ("read after a key", app.read(after)),
        ("read total and versions", app.read(counted.with_version())),
        (
            "read explain",
            app.read(app.users().where_(of_age(30)).explain()),
        ),
    ]
}

fn versions<W: Way>(app: &App<W>) -> Rows<W> {
    let time = 1_700_000_000_000;
    let (from, to) = (At::Version(10), At::Timestamp(time));
    let descending = OrderDirection::Desc;
    let window = app.users();
    let window = window.history_range(Some(from), Some(to), Some(50), descending);
    vec![
        (
            "read as of a version",
            app.read(app.users().as_of_version((1 << 53) + 1)),
        ),
        (
            "read as of a time",
            app.read(app.users().as_of_timestamp(time)),
        ),
        ("read history", app.read(window)),
        (
            "read history of a column",
            app.read(app.users().select(["age"]).history()),
        ),
    ]
}

fn repositories<W: Way>(app: &App<W>) -> Rows<W> {
    let of_one = |scope: &Rc<dyn FieldResolver>| filter::eq(scope, "age", 1).unwrap();
    let there = Query::with_repo("second", "users").with_scope(app.second.clone());
    let there = there.where_(of_one(&app.second));
    let here = app.users().where_(of_one(&app.main));
    vec![
        (
            // Its id is a text, which is 0 on the wire.
            "read two repositories",
            app.with(|batch| {
                batch.id(0);
                batch.try_query("here", here).unwrap();
                batch.try_query("there", there).unwrap();
            }),
        ),
        (
            "operation as it is written by hand",
            when(app, of_one(&app.main)),
        ),
    ]
}

/// Reads with names nobody has written. A program with a server cannot build
/// them: its dictionary has no such name.
pub(super) fn unknown_names(app: &App) -> Rows {
    let (main, second) = (&app.main, &app.second);
    let of_never = || app.users().where_(filter::eq(main, "never", 7).unwrap());
    let elsewhere = Query::with_repo("second", "users").with_scope(second.clone());
    let two = app.with(|batch| {
        let source = batch.try_query("source", elsewhere).unwrap();
        let there = source.first().field(second, key("there")).unwrap();
        let deeper = filter::eq(main, ["never", "deeper"], there).unwrap();
        batch
            .try_query("reader", app.users().where_(deeper))
            .unwrap();
    });
    let cities = app.with(|batch| {
        let home = ["home", "city"];
        let work = ["work", "city"];
        let items = [
            select::named("home_city", select::field(main, home).unwrap()),
            select::named("work_city", select::field(main, work).unwrap()),
            select::unnamed(select::count_all(2)),
        ];
        let query = app.users().select(items).group_by(home).group_by(work);
        let grouped = batch.try_query("grouped", query).unwrap();
        for (name, slot) in [("home", 0), ("work", 1)] {
            let column = grouped.column(main, [NavStepInput::Output(slot)]).unwrap();
            let city = filter::eq(main, "city", column).unwrap();
            batch.try_query(name, app.users().where_(city)).unwrap();
        }
    });
    vec![
        ("read grouped city keys under distinct aliases", cities),
        ("read unknown names", app.read(of_never())),
        ("read unknown names in two repositories", two),
        (
            "create_cursor with an unknown name",
            Offline::cursor(&app.names, of_never()),
        ),
    ]
}

/// Reads no row of the corpus has.
pub(super) fn more<W: Way>(app: &App<W>) -> Rows<W> {
    let main = &app.main;
    let numbers = [-0.0, 0.0, 2.0];
    // Whole records have the keys as fields, and no column of their name.
    let by_city = app.users().group_by(["address", "city"]);
    let mut everything = app.batch();
    everything.return_all();
    everything
        .try_query_silent("silent", app.users().select(["name"]))
        .unwrap();
    everything.try_query("all", app.users()).unwrap();
    vec![
        (
            "read whole and negative floats",
            when(app, filter::in_(main, "score", numbers).unwrap()),
        ),
        (
            "read a key of whole records in groups",
            read_from(app, by_city, |source| {
                source.first().field(main, key("city")).unwrap()
            }),
        ),
        ("batch that returns everything", W::execute(everything)),
    ]
}
