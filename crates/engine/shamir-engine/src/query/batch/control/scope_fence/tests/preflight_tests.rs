//! `check_field_scopes`: which requests must declare a repo's scope.

use std::rc::Rc;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::{field_target, FieldResolver, LocalFieldDictionary};
use shamir_query_builder::val::NavStepInput;
use shamir_query_builder::write::{insert, Insert};
use shamir_query_builder::{ddl, doc, Query, SourceBuilder, Subscribe};
use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::read::{FieldId, ScopeTable};
use shamir_query_types::TableRef;

use crate::query::batch::{check_field_scopes, BatchError};

fn dict() -> Rc<dyn FieldResolver> {
    let mut dict = LocalFieldDictionary::new();
    dict.touch("a", FieldId::new(1).expect("nonzero id"))
        .expect("fixture field");
    Rc::new(dict)
}

fn scope(repo: &str) -> ScopeTable {
    ScopeTable {
        repo: repo.to_string(),
        incarnation: vec![7; 16],
    }
}

fn refusal(batch: &Batch) -> Option<String> {
    match check_field_scopes(&batch.build(), "db") {
        Ok(()) => None,
        Err(error @ (BatchError::QueryError { .. } | BatchError::Rejected { .. })) => {
            error.code().map(str::to_owned)
        }
        Err(other) => panic!("unexpected refusal: {other}"),
    }
}

fn filtered_read(repo: &str) -> shamir_query_types::read::ReadQuery {
    Query::with_repo(repo, "items")
        .with_scope(dict())
        .where_eq("a", 1_i64)
        .build()
        .expect("read builds")
}

fn whole_read(repo: &str) -> shamir_query_types::read::ReadQuery {
    Query::with_repo(repo, "items")
        .build()
        .expect("read builds")
}

#[test]
fn a_field_free_read_needs_no_scope() {
    let mut batch = Batch::new();
    batch.query("all", whole_read("main"));
    assert_eq!(refusal(&batch), None);
}

#[test]
fn a_filtered_read_needs_its_scope() {
    let mut batch = Batch::new();
    batch.query("q", filtered_read("main"));
    assert_eq!(refusal(&batch).as_deref(), Some("unknown_repo_scope"));

    batch.scopes([scope("main")]);
    assert_eq!(refusal(&batch), None);
}

#[test]
fn a_write_needs_its_scope_before_anything_runs() {
    let mut batch = Batch::new();
    batch.insert(
        "declared",
        insert("items")
            .row(doc! { "a" => 1 })
            .build(dict().as_ref())
            .expect("insert builds"),
    );
    batch.insert(
        "undeclared",
        Insert::with_repo("other", "items")
            .row(doc! { "a" => 1 })
            .build(dict().as_ref())
            .expect("insert builds"),
    );
    batch.scopes([scope("main")]);
    assert_eq!(refusal(&batch).as_deref(), Some("unknown_repo_scope"));
}

#[test]
fn navigating_a_field_of_a_result_needs_the_producer_scope() {
    let resolver = dict();
    let mut batch = Batch::new();
    let produced = batch.query("all", whole_read("main"));
    let reference = produced
        .first()
        .field(resolver.as_ref(), [NavStepInput::Key("a".to_string())])
        .expect("reference builds");
    batch.query(
        "consumer",
        Query::with_repo("other", "items")
            .with_scope(resolver.clone())
            .where_eq("a", reference)
            .build()
            .expect("read builds"),
    );
    batch.scopes([scope("other")]);
    assert_eq!(refusal(&batch).as_deref(), Some("unknown_repo_scope"));

    batch.scopes([scope("other"), scope("main")]);
    assert_eq!(refusal(&batch), None);
}

#[test]
fn a_nested_body_needs_its_scope() {
    let mut inner = Batch::new();
    inner.query("q", filtered_read("main"));
    let mut batch = Batch::new();
    batch.for_each("loop", FilterValue::Array(vec![]), 0, inner.build());
    assert_eq!(refusal(&batch).as_deref(), Some("unknown_repo_scope"));
}

#[test]
fn field_ddl_needs_its_scope() {
    let mut batch = Batch::new();
    batch.op(
        "index",
        ddl::create_index("by_a", "items")
            .repo("main")
            .field("a")
            .build(dict().as_ref())
            .expect("index builds"),
    );
    assert_eq!(refusal(&batch).as_deref(), Some("unknown_repo_scope"));
}

#[test]
fn a_table_created_with_rules_needs_its_scope() {
    let mut plain = Batch::new();
    plain.create_table("t", ddl::create_table("items"));
    assert_eq!(refusal(&plain), None);

    let mut batch = Batch::new();
    batch.create_table(
        "t",
        ddl::create_table("items").schema([ddl::field(["a"])
            .int()
            .build(dict().as_ref())
            .expect("rule builds")]),
    );
    assert_eq!(refusal(&batch).as_deref(), Some("unknown_repo_scope"));

    batch.scopes([scope("main")]);
    assert_eq!(refusal(&batch), None);
}

#[test]
fn a_filtered_subscription_needs_its_scope() {
    let filtered = SourceBuilder::table(TableRef::with_repo("main", "items"))
        .filter(Filter::Eq {
            field: field_target(dict().as_ref(), "a").expect("target"),
            value: FilterValue::Int(1),
        })
        .build();
    let mut batch = Batch::new();
    batch.subscribe("s", Subscribe::source(filtered).build());
    assert_eq!(refusal(&batch).as_deref(), Some("unknown_repo_scope"));

    let mut unfiltered = Batch::new();
    unfiltered.subscribe(
        "s",
        Subscribe::table(TableRef::with_repo("main", "items")).build(),
    );
    assert_eq!(refusal(&unfiltered), None);
}

#[test]
fn a_batch_must_not_drop_a_repo_it_addresses() {
    let mut batch = Batch::new();
    batch.query("q", filtered_read("main"));
    batch
        .try_op("drop", ddl::drop_repo("main").hmac("x"))
        .expect("drop builds");
    batch.scopes([scope("main")]);
    assert_eq!(refusal(&batch).as_deref(), Some("invalid_request"));

    let mut unrelated = Batch::new();
    unrelated.query("q", filtered_read("main"));
    unrelated
        .try_op("drop", ddl::drop_repo("other").hmac("x"))
        .expect("drop builds");
    unrelated.scopes([scope("main")]);
    assert_eq!(refusal(&unrelated), None);
}
