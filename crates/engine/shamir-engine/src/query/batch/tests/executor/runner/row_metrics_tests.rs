//! End-to-end row counter coverage through the batch resolver boundary.

use std::rc::Rc;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::query::Query;
use shamir_query_builder::select;
use shamir_query_builder::write::{self, doc, LocalFieldDictionary};
use shamir_query_types::read::{FieldId, OpSlot};
use shamir_types::access::Actor;
use shamir_types::core::interner::TouchInd;

use super::super::common::setup_metrics_resolver;
use crate::query::batch::execute_batch_unchecked as execute_batch;
use crate::query::batch::tests::executor::common::default_repo_scope;

/// Field scope built from the REAL `users` table interner: every spelling the
/// test writes or queries is touched there first, so builder-issued `FieldId`s
/// match the ids the repo actually registers (persisted for the encode path).
async fn users_interner_scope(
    repo: &crate::repo::RepoInstance,
    names: &[&str],
) -> Rc<LocalFieldDictionary> {
    let tbl = repo.get_table("users").await.unwrap();
    let interner = tbl.interner().get().await.unwrap();
    let mut dict = LocalFieldDictionary::new();
    for name in names {
        let id = match interner.touch_ind(name).unwrap() {
            TouchInd::Exists(k) | TouchInd::New(k) => k.id(),
        };
        dict.touch(name, FieldId::new(id).expect("interner ids are nonzero"))
            .expect("valid field id");
    }
    tbl.interner().persist().await.unwrap();
    Rc::new(dict)
}

/// A fresh query bound to the interner-sourced dictionary scope.
fn q(table: &str, scope: Rc<LocalFieldDictionary>) -> Query {
    Query::from(table).with_scope(scope)
}

#[tokio::test]
async fn rows_viewed_and_returned_follow_actual_read_work() {
    let resolver = setup_metrics_resolver().await;
    let wire_scope = default_repo_scope(&resolver.db).await;
    let repo = resolver.db.get_repo(&resolver.repo).unwrap();
    let scope = users_interner_scope(&repo, &["active", "age"]).await;

    let mut seed = Batch::new();
    seed.id(1);
    seed.try_insert(
        "insert",
        write::insert("users")
            .row(doc().set("active", true).unwrap().set("age", 10).unwrap())
            .row(doc().set("active", true).unwrap().set("age", 20).unwrap())
            .row(doc().set("active", false).unwrap().set("age", 30).unwrap()),
        scope.as_ref(),
    )
    .unwrap();
    execute_batch(
        &{
            seed.scopes([wire_scope.clone()]);
            seed.build()
        },
        &resolver,
        None,
        None,
        Actor::System,
        "test",
    )
    .await
    .unwrap();

    let mut reads = Batch::new();
    reads.id(2);
    reads
        .try_query("page", q("users", scope.clone()).count_total(true).limit(1))
        .unwrap();
    reads
        .try_query(
            "count",
            q("users", scope.clone()).select([select::count_all(0)]),
        )
        .unwrap();
    let response = execute_batch(
        &{
            reads.scopes([wire_scope.clone()]);
            reads.build()
        },
        &resolver,
        None,
        None,
        Actor::System,
        "test",
    )
    .await
    .unwrap();

    assert_eq!(response.results[&OpSlot(0)].records.len(), 1);
    assert_eq!(response.results[&OpSlot(1)].records.len(), 1);
    let snapshot = resolver.metrics.snapshot();
    // The count_total scan streams all three stored rows despite its one-row
    // page; the count(*) shortcut consults metadata and examines no table rows.
    // (A filter pushed down into the store's stream would hide rejected rows
    // from the engine, so this read carries no filter.)
    assert_eq!(snapshot.rows_viewed, 3);
    assert_eq!(snapshot.rows_returned, 2);
}
