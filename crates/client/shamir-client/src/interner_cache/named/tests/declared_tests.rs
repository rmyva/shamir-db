//! Reads declare their dictionary: a refusal is answered by fetching it once,
//! the delivered one is used, and ids are never named by another incarnation.

use shamir_connect::common::wire::RepoDictionarySnapshot;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::query::Query;
use shamir_query_builder::write::delete;
use shamir_query_builder::{ddl, filter};
use shamir_query_types::batch::BatchRequest;
use shamir_query_types::read::ScopeTable;
use shamir_query_types::wire::WireFaultCode;

use super::server::{connect, refusal, rows, Fake, INC, INC2};
use crate::error::ClientError;

fn select_all() -> BatchRequest {
    let mut batch = Batch::new();
    batch.query("all", Query::from("users").build().expect("query"));
    batch.build()
}

/// Refuses the first batch, as the server does for an undeclared or stale read.
fn refusing_once(names: &[&str]) -> Fake {
    Fake::new(names).on_batch(|fake, _| {
        if fake.batches.len() == 1 {
            return refusal(WireFaultCode::DictionaryMismatch);
        }
        rows(vec![(0, vec![fake.row("name", "Ann")])])
    })
}

fn delivered(incarnation: [u8; 16], names: &[&str]) -> RepoDictionarySnapshot {
    RepoDictionarySnapshot {
        database: "db".to_owned(),
        repo: "main".to_owned(),
        incarnation,
        watermark: names.len() as u64,
        complete: true,
        entries: names
            .iter()
            .enumerate()
            .map(|(at, name)| (at as u64 + 1, (*name).to_owned()))
            .collect(),
    }
}

#[tokio::test]
async fn an_undeclared_read_fetches_the_dictionary_and_is_sent_once_more() {
    let (client, fake) = connect(refusing_once(&["name"]));

    client.execute("db", select_all()).await.expect("retried");

    let fake = fake.lock().expect("fake state");
    assert_eq!(fake.log, ["batch", "dump", "batch"]);
    assert!(fake.batches[0].scopes.is_empty());
    assert_eq!(fake.batches[1].scopes[0].incarnation, INC.to_vec());
}

#[tokio::test]
async fn a_stale_read_declares_the_live_dictionary_on_the_retry() {
    let mut server = refusing_once(&["name"]);
    server.incarnation = INC2;
    let (client, fake) = connect(server);
    client
        .dictionary_cache()
        .apply_snapshots(&[delivered(INC, &["name"])])
        .expect("delivery");

    client.execute("db", select_all()).await.expect("retried");

    let fake = fake.lock().expect("fake state");
    assert_eq!(fake.log, ["batch", "dump", "batch"]);
    assert_eq!(fake.batches[0].scopes[0].incarnation, INC.to_vec());
    assert_eq!(fake.batches[1].scopes[0].incarnation, INC2.to_vec());
}

#[tokio::test]
async fn a_scope_of_the_caller_is_not_replaced() {
    let (client, fake) =
        connect(Fake::new(&["name"]).on_batch(|_, _| refusal(WireFaultCode::DictionaryMismatch)));
    let mut batch = select_all();
    batch.scopes = vec![ScopeTable {
        repo: "main".to_owned(),
        incarnation: INC2.to_vec(),
    }];

    let error = client.execute("db", batch).await.expect_err("refused");

    assert!(
        matches!(&error, ClientError::Db { code, .. } if code == "dictionary_mismatch"),
        "{error}"
    );
    assert_eq!(fake.lock().expect("fake state").log, ["batch"]);
}

#[tokio::test]
async fn delivered_names_resolve_without_a_dump() {
    let (client, fake) = connect(Fake::new(&["name"]));
    client
        .dictionary_cache()
        .apply_snapshots(&[delivered(INC, &["name"])])
        .expect("delivery");

    assert_eq!(client.resolve_field("db", "main", "name"), Some(1));
    assert_eq!(client.field_name("db", "main", 1).as_deref(), Some("name"));
    let ids = client
        .touch_fields("db", "main", &["name"])
        .await
        .expect("known already");

    assert_eq!(ids, [("name".to_owned(), 1)]);
    assert!(fake.lock().expect("fake state").log.is_empty());
}

#[tokio::test]
async fn ids_of_a_replaced_repository_are_not_named() {
    // The declared dictionary lacks the id; the refresh finds another one.
    let mut server =
        Fake::new(&["wrong"]).on_batch(|fake, _| rows(vec![(0, vec![fake.row("wrong", "Ann")])]));
    server.incarnation = INC2;
    let (client, _fake) = connect(server);
    client
        .dictionary_cache()
        .apply_snapshots(&[delivered(INC, &[])])
        .expect("delivery");

    let error = client
        .execute_with_touch("db", select_all())
        .await
        .expect_err("another dictionary must not name the reply");

    assert!(
        matches!(&error, ClientError::Protocol(m) if m.contains("was replaced")),
        "{error}"
    );
}

#[tokio::test]
async fn field_ids_whose_dictionary_is_not_declared_are_not_sent() {
    let (client, fake) = connect(Fake::new(&["name"]));
    client
        .dictionary_cache()
        .apply_snapshots(&[delivered(INC, &["name"])])
        .expect("delivery");
    let scope = client.repo_scope("db", "main").expect("scope");

    // A filter without `.scoped`, and rules added by a plain entry.
    let mut lost_filter = Batch::new();
    let filter = filter::eq(&scope, "name", "Ann").expect("lowers");
    lost_filter
        .try_delete("d", delete("users").where_(filter))
        .expect("registers");
    let mut lost_rules = Batch::new();
    let rule = ddl::field(["name"]).build(&scope).expect("rule");
    lost_rules.create_table("t", ddl::create_table("people").schema([rule]));

    for batch in [lost_filter.build(), lost_rules.build()] {
        let error = client.execute("db", batch).await.expect_err("not sent");
        assert!(
            matches!(&error, ClientError::Db { code, .. } if code == "unknown_repo_scope"),
            "{error}"
        );
        assert!(!error.is_outcome_unknown(), "{error}");
    }
    assert!(fake.lock().expect("fake state").log.is_empty());
}
