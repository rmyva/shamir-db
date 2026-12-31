//! What the builders can say and the named form cannot, or would read as
//! something else: it is refused with its place, and never written.

use shamir_query_builder::batch::Batch;
use shamir_query_builder::val::{self, NavStepInput};
use shamir_query_builder::write::{doc, insert, update, Doc, Insert};
use shamir_query_builder::{
    apply_application_schema_migration, ddl, filter, select, Query, SchemaMigration, SourceBuilder,
    Subscribe,
};
use shamir_query_types::admin::types::{
    SchemaMigrationApplyRequest, SchemaMigrationPredecessor, SchemaMigrationSubmission,
    SchemaMigrationTarget,
};
use shamir_query_types::batch::{BatchRequest, SubBatchOp};
use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::read::{
    FieldTarget, NavStep, OpSlot, OrderByItem, OrderDirection, OutputSlot, ReadQuery, Select,
};
use shamir_query_types::wire::DbRequest;
use shamir_query_types::write::DVal;

use super::rows::App;
use crate::{
    to_named_request, Confirm, NamedErrorKind, Offline, OfflineNames, OfflineRequest, QueryValue,
};

fn assert_refused(request: impl Into<OfflineRequest>, path: &str, words: &str) -> NamedErrorKind {
    let error = to_named_request(request, Confirm::Yes).unwrap_err();
    assert_eq!(error.path, path, "{error}");
    assert!(error.message.contains(words), "{error}");
    error.kind
}

/// `query` as the operation `a`.
fn assert_read_refused(app: &App, query: Query, path: &str, words: &str) -> NamedErrorKind {
    let request = app.with(|batch| {
        batch.try_query("a", query).unwrap();
    });
    assert_refused(request, &format!("$.batch.queries.a{path}"), words)
}

/// The record `row` as the only one of an insert.
fn assert_row_refused(app: &App, row: Doc, path: &str, words: &str) -> NamedErrorKind {
    let request = inserted(app, insert("users").row(row));
    let path = format!("$.batch.queries.a.values[0]{path}");
    assert_refused(request, &path, words)
}

fn inserted(app: &App, insert: Insert) -> OfflineRequest {
    app.with(|batch| {
        batch.try_insert("a", insert, &app.main).unwrap();
    })
}

/// The wire has only the positions of aliases, so a batch that was numbers once
/// cannot be told by name. It is refused and gets no invented ones.
#[test]
fn a_body_that_has_lost_its_aliases() {
    const LOST: &str = "the aliases of this batch are not known";
    let app = &App::new();
    let numeric = || BatchRequest::default().with_id(1);
    let execute = DbRequest::Execute {
        query_version: 5,
        db: "app".to_owned(),
        batch: numeric(),
    };
    assert_refused(execute, "$.batch", LOST);

    let body = || SubBatchOp {
        batch: numeric(),
        bind: std::iter::empty().collect(),
    };
    let nested = app.with(|batch| {
        batch.op("nested", body());
    });
    assert_refused(nested, "$.batch.queries.nested.batch", LOST);

    let reaction = Subscribe::source(SourceBuilder::table("users").build());
    let reaction = app.with(|batch| {
        batch.subscribe("a", reaction.deliver_batch(body()).build());
    });
    let place = "$.batch.queries.a.deliver.batch.batch";
    assert_refused(reaction, place, LOST);
}

/// The same for the labels of a read that was built elsewhere.
#[test]
fn a_read_that_has_lost_its_labels() {
    let app = &App::new();
    let columns = |items| ReadQuery {
        select: Select {
            items,
            distinct: false,
        },
        ..ReadQuery::new("users")
    };
    let read = |query: ReadQuery| {
        app.with(|batch| {
            batch.op("a", query);
        })
    };
    let place = "$.batch.queries.a.select.items[0]";
    let counted = read(columns(vec![select::count_all(0)]));
    assert_refused(counted, place, "the label of this column is not known");
    // `SELECT *` has none to lose.
    to_named_request(read(ReadQuery::new("users")), Confirm::No).unwrap();
}

#[test]
fn a_field_of_another_repository() {
    let app = &App::new();
    let words = "the field \"age\" is of the scope of repository \"main\", and it stands in an \
                 operation on \"second\"";
    let there = Query::with_repo("second", "users").with_scope(app.main.clone());
    let kind = assert_read_refused(app, there.where_eq("age", 1), ".where.field[0]", words);
    assert_eq!(kind, NamedErrorKind::Name);

    let row = Insert::with_repo("second", "users").row(doc().set("age", 1).unwrap());
    let request = inserted(app, row);
    assert_refused(request, "$.batch.queries.a.values[0]", words);

    // Two dictionaries never share an id, so none is read as another name.
    let foreign = OfflineNames::new().repo("main");
    let foreign = app.users().with_scope(foreign).where_eq("age", 1);
    let words = "a field of no scope of this `OfflineNames`";
    assert_read_refused(app, foreign, ".where.field[0]", words);
}

/// A field that the form would read as an output column of that label.
#[test]
fn a_field_behind_a_column() {
    let app = &App::new();
    let counted = || {
        let items = [select::named("age", select::count_all(0))];
        app.users().select(items).group_by("name")
    };
    let words = "\"age\" is the label of an output column here";
    let place = ".order_by.items[0].field";
    assert_read_refused(app, counted().order_by_asc("age"), place, words);
    let grown = filter::gt(&app.main, "age", 1).unwrap();
    let place = ".group_by.having.field";
    assert_read_refused(app, counted().having(grown), place, words);

    // The column itself is named by its slot, and written by its label.
    let by_column = counted().order_by(OrderByItem {
        field: FieldTarget::Output(OutputSlot(0)),
        direction: OrderDirection::Asc,
        nulls: None,
    });
    let text = to_named_request(app.read(by_column), Confirm::No).unwrap();
    assert!(
        text.contains(r#""order_by":{"items":[{"field":["age"]"#),
        "{text}"
    );
    // `WHERE` knows no columns.
    let grown = filter::gt(&app.main, "age", 1).unwrap();
    to_named_request(app.read(counted().where_(grown)), Confirm::No).unwrap();
}

/// `reader` compares with `steps` into the result of the operation of slot 0.
fn assert_path_refused(source: impl FnOnce(&App, &mut Batch<Offline>), words: &str, steps: Steps) {
    let app = &App::new();
    let request = app.with(|batch| {
        source(app, batch);
        let value = steps(app);
        let of_age = filter::eq(&app.main, "age", value).unwrap();
        batch
            .try_query("reader", app.users().where_(of_age))
            .unwrap();
    });
    let place = "$.batch.queries.reader.where.value.path";
    assert_refused(request, place, words);
}

type Steps = fn(&App) -> FilterValue;

fn everything(app: &App, batch: &mut Batch<Offline>) {
    batch.try_query("source", app.users()).unwrap();
}

fn key(name: &str) -> NavStepInput {
    NavStepInput::Key(name.to_owned())
}

/// The first row of the source, and there the field `name`.
fn in_first(app: &App, name: &str) -> FilterValue {
    val::qref(0, &app.main, [NavStepInput::Index(0), key(name)]).unwrap()
}

/// The form types each step by what the operation gives, and has no escapes.
#[test]
fn a_step_that_would_be_read_as_another() {
    let renamed = |app: &App, batch: &mut Batch<Offline>| {
        let items = [select::named("age", "name")];
        batch
            .try_query("source", app.users().select(items))
            .unwrap();
    };
    assert_path_refused(renamed, "an output column of that read", |app| {
        in_first(app, "age")
    });
    assert_path_refused(everything, "the record id", |app| in_first(app, "_id"));
    assert_path_refused(everything, "the number of records", |app| {
        val::qref(0, &app.main, [key("count")]).unwrap()
    });
    assert_path_refused(everything, "the records themselves", |app| {
        val::qref(0, &app.main, [key("records")]).unwrap()
    });
    let nested = |app: &App, batch: &mut Batch<Offline>| {
        let mut body = app.batch();
        body.try_query("found", app.users()).unwrap();
        batch.sub_batch_no_bind("source", body);
    };
    assert_path_refused(nested, "an operation of the nested batch", |app| {
        val::qref(0, &app.main, [key("found")]).unwrap()
    });
    for name in ["a.b", "a[0]", ""] {
        let app = &App::new();
        let request = app.with(|batch| {
            everything(app, batch);
            let of_age = filter::eq(&app.main, "age", in_first(app, name)).unwrap();
            batch
                .try_query("reader", app.users().where_(of_age))
                .unwrap();
        });
        let place = "$.batch.queries.reader.where.value.path";
        assert_refused(request, place, "cannot stand in a path");
    }
}

#[test]
fn a_step_the_form_does_not_have() {
    const NONE: &str = "has no such step here";
    assert_path_refused(everything, NONE, |app| {
        val::qref(0, &app.main, [NavStepInput::Index(0), NavStepInput::Count]).unwrap()
    });
    assert_path_refused(everything, NONE, |_| {
        val::qref_steps(0, vec![NavStep::NestedResult(OpSlot(0))])
    });
    assert_path_refused(everything, "no output column in slot 5", |app| {
        let steps = [NavStepInput::Index(0), NavStepInput::Output(5)];
        val::qref(0, &app.main, steps).unwrap()
    });
}

#[test]
fn a_value_without_a_named_form() {
    let app = &App::new();
    let words = "has no named form";
    let path = val::navigation(&app.main, [key("city")]).unwrap();
    let id = app.main.field("city").unwrap();
    let literal = val::literal_key(id.get()).unwrap();
    for (name, argument) in [("get_path", path), ("has_key", literal)] {
        let called = val::func(name, [argument]);
        let of_age = filter::eq(&app.main, "age", called).unwrap();
        let place = ".where.value.$fn.args[0]";
        assert_read_refused(app, app.users().where_(of_age), place, words);
    }
    let field = DVal::ReflectiveKey {
        scope: 0,
        field: id,
    };
    // The codec of a record has no place for it, so already the batch is refused.
    let row = inserted(app, insert("users").row(doc().set_dval("body", field)));
    assert_refused(row, "$", "malformed messagepack insert record");
}

/// The server stores such a field with an update, and refuses it in a new
/// record: by then it has registered the name for good.
#[test]
fn a_new_record_with_a_field_named_like_an_expression() {
    let app = &App::new();
    for name in [
        "$ref", "$query", "$fn", "$expr", "$cond", "$param", "$event",
    ] {
        let words = format!("no new record can have a field named {name:?}");
        let row = doc().set(name, 1).unwrap();
        assert_row_refused(app, row, &format!(".{name}"), &words);
        let map = [
            (name.to_owned(), QueryValue::from(1)),
            ("x".to_owned(), 2.into()),
        ];
        let map = QueryValue::Map(map.into_iter().collect());
        let deep = doc().set_literal("body", QueryValue::List(vec![map.clone()]));
        assert_row_refused(app, deep.clone(), &format!(".body[0].{name}"), &words);

        let change = app.with(|batch| {
            let change = update("users").scoped(app.main.clone()).set(deep);
            batch.try_update("a", change).unwrap();
        });
        to_named_request(change, Confirm::No).unwrap();
    }
}

/// What the reader of the form refuses is refused before it is sent: its words
/// and its places.
#[test]
fn what_the_server_would_refuse() {
    let app = &App::new();
    let numbered = app.with(|batch| {
        batch.try_query("1", app.users()).unwrap();
    });
    assert_refused(numbered, "$.batch.queries.1", "is a number");
    let starred = inserted(app, insert("users").row(doc().set("*", 1).unwrap()));
    let error = to_named_request(starred, Confirm::No).unwrap_err();
    assert!(
        error.path.starts_with("$.batch.queries.a.values[0]"),
        "{error}"
    );
    assert!(error.message.contains("cannot name a field"), "{error}");
    let rule = ddl::field(["age"]).int().min_f64(f64::NAN);
    let endless = app.with(|batch| {
        let add = ddl::add_schema_rule("users").rule(rule);
        batch.try_add_schema_rule("a", add, &app.main).unwrap();
    });
    let error = to_named_request(endless, Confirm::No).unwrap_err();
    assert!(
        error.path.starts_with("$.batch.queries.a.rule.min"),
        "{error}"
    );
}

/// What the codec refuses already has no place; its words are kept.
#[test]
fn what_the_codec_would_refuse() {
    let app = &App::new();
    let refused = |query: Query, words: &str| {
        let request = app.with(|batch| {
            batch.try_query("a", query).unwrap();
        });
        assert_refused(request, "$", words);
    };
    let column = |slot| Filter::Eq {
        field: FieldTarget::Output(OutputSlot(slot)),
        value: 1.into(),
    };
    let ages = || app.users().select(["age"]);
    let grouped = ages().group_by("age").having(column(4));
    refused(grouped, "output slot is not visible in this clause");
    let filtered = ages().where_(column(0));
    refused(filtered, "WHERE cannot reference output slots");
    // A reference counts from the front only.
    let last = val::qref(0, &app.main, [NavStepInput::IndexFromEnd(-1)]);
    let of_last = filter::eq(&app.main, "age", last.unwrap()).unwrap();
    let request = app.with(|batch| {
        batch.try_query("source", app.users()).unwrap();
        batch
            .try_query("reader", app.users().where_(of_last))
            .unwrap();
    });
    assert_refused(request, "$", "must be unsigned");
}

/// A tag the caller made is one of a session this request does not belong to.
#[test]
fn no_tag_leaves() {
    const TAG: &str = "c0ffee00";
    let app = &App::new();
    let drop = || ddl::drop_table("old").hmac(TAG).build().unwrap();
    let body = || {
        let mut body = app.batch();
        body.op("drop", drop());
        body
    };
    let batch = app.with(|batch| {
        batch.op("drop", drop());
        batch.sub_batch_no_bind("nested", body());
        batch.for_each("turns", vec![1_i64], 0, body());
        // Without a tag it is an ordinary function, and it takes one as well.
        let slug = ddl::create_function("slug").source("shamir", "return 1");
        batch.op("create", slug.build().unwrap());
        batch.op("list", ddl::list_databases());
    });
    let kick = DbRequest::KickSessions {
        user: "alice".to_owned(),
        session: None,
        hmac: Some(TAG.to_owned()),
    };
    for (request, places) in [(batch, 4), (OfflineRequest::from(kick), 1)] {
        let text = to_named_request(request.clone(), Confirm::No).unwrap();
        assert!(!text.contains("hmac") && !text.contains(TAG), "{text}");
        let text = to_named_request(request, Confirm::Yes).unwrap();
        let confirmed = text.matches(r#""hmac":"confirm""#).count();
        assert_eq!(confirmed, places, "{text}");
        assert_eq!(text.matches("hmac").count(), places, "{text}");
        assert!(!text.contains(TAG), "{text}");
    }
}

/// The steps of a migration are not confirmed one by one: the form has no place
/// for a tag there.
#[test]
fn a_migration_has_no_tag() {
    let app = &App::new();
    let drop = ddl::drop_table("old").hmac("c0ffee00").build().unwrap();
    let step = SchemaMigration::new("m1", 1, "first").op(drop).unwrap();
    let request = SchemaMigrationApplyRequest {
        protocol_version: 1,
        target: SchemaMigrationTarget {
            database_identity: "8DfbjXLth7APvt3qQPgtf".parse().unwrap(),
        },
        expected_predecessor: SchemaMigrationPredecessor {
            migration_id: None,
            ordinal: 0,
            checksum: [0; 32],
        },
        expected_fence_generation: 1,
        migration: SchemaMigrationSubmission::new(&step.build().unwrap(), [5; 32]),
    };
    let request = app.with(|batch| {
        batch.op("a", apply_application_schema_migration(request));
    });
    let text = to_named_request(request, Confirm::Yes).unwrap();
    assert!(text.contains(r#""drop_table":"old""#), "{text}");
    assert!(
        !text.contains("hmac") && !text.contains("c0ffee00"),
        "{text}"
    );
}
