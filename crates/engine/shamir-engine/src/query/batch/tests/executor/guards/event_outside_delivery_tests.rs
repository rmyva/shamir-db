//! An event reference has a value only inside a subscription delivery: batch
//! entry refuses it wherever it stands, before anything runs.

use shamir_query_builder::batch::subscribe::{SourceBuilder, Subscribe};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::filter::{eq, value_eq};
use shamir_query_builder::query::Query;
use shamir_query_builder::val::{event, func, lit, ReactiveEventField};
use shamir_query_builder::write::{doc, insert, LocalFieldDictionary};
use shamir_query_types::batch::{BatchRequest, SubBatchOp};
use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::read::{BindingSlot, FieldId};
use shamir_types::access::Actor;
use shamir_types::types::common::new_map;

use super::super::common::setup_metrics_resolver;
use crate::query::batch::{execute_batch_unchecked, BatchError};

fn dictionary() -> LocalFieldDictionary {
    let mut dict = LocalFieldDictionary::new();
    dict.touch("k", FieldId::new(1).expect("nonzero"))
        .expect("touch");
    dict
}

fn is_event() -> FilterValue {
    event(ReactiveEventField::Table)
}

fn event_filter() -> Filter {
    eq(&dictionary(), "k", is_event()).expect("filter")
}

async fn run(request: &BatchRequest) -> Result<(), BatchError> {
    let resolver = setup_metrics_resolver().await;
    execute_batch_unchecked(request, &resolver, None, None, Actor::System, "db")
        .await
        .map(|_| ())
}

async fn assert_refused(place: &str, batch: Batch) {
    let request = batch.build();
    let error = run(&request).await.expect_err(place);
    assert_eq!(error.code(), Some("validation"), "{place}: {error}");
    assert!(error.to_string().contains("delivery"), "{place}: {error}");
}

fn read_with_event() -> Batch {
    let mut batch = Batch::new();
    batch.id(1);
    batch.query(
        "q",
        Query::with_repo("main", "users")
            .where_(event_filter())
            .build()
            .expect("query"),
    );
    batch
}

#[tokio::test]
async fn an_event_in_where_is_refused() {
    assert_refused("where", read_with_event()).await;
}

#[tokio::test]
async fn an_event_in_when_is_refused() {
    let mut batch = Batch::new();
    batch.id(1);
    let guarded = batch.query(
        "q",
        Query::with_repo("main", "users").build().expect("query"),
    );
    batch.when(
        &guarded,
        value_eq(event(ReactiveEventField::Op), lit("put")),
    );
    assert_refused("when", batch).await;
}

#[tokio::test]
async fn an_event_in_a_written_value_is_refused() {
    for value in [
        event(ReactiveEventField::Key),
        func("strings/lower", [event(ReactiveEventField::Key)]),
    ] {
        let mut batch = Batch::new();
        batch.id(1);
        batch
            .try_insert(
                "i",
                insert("users").row(doc().set("k", value).expect("doc")),
                &dictionary(),
            )
            .expect("insert");
        assert_refused("insert", batch).await;
    }
}

#[tokio::test]
async fn an_event_in_call_parameters_is_refused() {
    let mut batch = Batch::new();
    batch.id(1);
    batch.call("c", "f", [event(ReactiveEventField::CommitVersion)]);
    assert_refused("call", batch).await;
}

#[tokio::test]
async fn an_event_in_bind_is_refused() {
    let mut inner = Batch::new();
    inner.id(2);
    let mut bind = new_map();
    bind.insert(BindingSlot(0), is_event());
    let mut batch = Batch::new();
    batch.id(1);
    batch.sub_batch("s", inner.build(), bind);
    assert_refused("bind", batch).await;
}

#[tokio::test]
async fn an_event_in_a_loop_list_or_a_nested_body_is_refused() {
    let mut empty = Batch::new();
    empty.id(2);
    let mut batch = Batch::new();
    batch.id(1);
    batch.for_each("l", vec![is_event()], 0, empty.build());
    assert_refused("loop list", batch).await;

    let mut batch = Batch::new();
    batch.id(1);
    batch.sub_batch_no_bind("s", read_with_event().build());
    assert_refused("nested body", batch).await;

    let mut batch = Batch::new();
    batch.id(1);
    batch.for_each("l", vec![lit(1_i64)], 0, read_with_event().build());
    assert_refused("loop body", batch).await;
}

#[tokio::test]
async fn an_event_in_a_source_filter_is_refused() {
    let mut batch = Batch::new();
    batch.id(1);
    let source = SourceBuilder::table("users").filter(event_filter()).build();
    batch.subscribe("s", Subscribe::source(source).build());
    assert_refused("source filter", batch).await;
}

/// A subscription's `deliver` is where the event lives: it passes the guard
/// and reaches the activation refusal.
#[tokio::test]
async fn an_event_in_a_delivered_batch_is_not_refused_at_subscribe() {
    let delivered = SubBatchOp {
        batch: read_with_event().build(),
        bind: Default::default(),
    };
    let mut batch = Batch::new();
    batch.id(1);
    batch.subscribe(
        "s",
        Subscribe::table("users").deliver_batch(delivered).build(),
    );
    let error = run(&batch.build())
        .await
        .expect_err("activation is the server's");
    assert_eq!(error.code(), Some("unsupported_operation"), "{error}");
}
