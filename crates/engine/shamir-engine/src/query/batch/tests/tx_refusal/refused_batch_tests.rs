//! A batch refused inside an open transaction: a commit never stores a part
//! of it. Without the rollback-only mark every commit below succeeds and
//! stores the writes the batch staged before it was refused.

use shamir_query_builder::batch::Batch;
use shamir_query_builder::filter;
use shamir_query_builder::write::{self, doc};
use shamir_query_types::batch::{BatchLimits, TransactionStatus};
use shamir_query_types::filter::FilterValue;
use shamir_tx::TxContext;
use shamir_types::access::Actor;

use super::support::Fixture;
use crate::query::batch::interactive_tx::execute_in_open_tx_with_scope;
use crate::query::batch::{commit_interactive_tx, Authorized, BatchError, ExecScope};

/// The transaction refuses a further batch and the commit, and stores nothing.
async fn assert_only_rollback(fx: &Fixture, mut tx: TxContext) {
    assert!(tx.is_rollback_only());
    let mut next = Batch::new();
    fx.insert(&mut next, "next", "items", 1);
    let err = fx.run(&mut tx, next).await.expect_err("further batch");
    assert_eq!(err.code(), Some("tx_rollback_only"), "{err:?}");

    let repo = fx.resolver.db.get_repo("default").expect("repo");
    let commit = commit_interactive_tx(&repo.core, tx).await;
    assert!(
        matches!(commit, Err(crate::tx::CommitError::RollbackOnly)),
        "{commit:?}"
    );
}

fn update_parent(fx: &Fixture, from: i64, to: i64) -> Batch {
    let mut batch = Batch::new();
    batch
        .try_update(
            "upd",
            write::update("parent")
                .where_(filter::eq(fx.scope.as_ref(), "id", from).unwrap())
                .set(doc().set("id", to).unwrap())
                .scoped(std::rc::Rc::clone(&fx.scope)),
        )
        .unwrap();
    batch
}

async fn assert_parent_and_child_unchanged(fx: &Fixture) {
    assert_eq!(fx.count("parent", Some(("id", 5))).await, 1);
    assert_eq!(fx.count("child", Some(("parent_id", 5))).await, 1);
}

#[tokio::test]
async fn cascade_then_validator_refusal() {
    let fx = Fixture::new().await;
    fx.bind_cascade().await;
    fx.seed(&[5]).await;
    fx.bind_allowed_ids("parent", &[5]).await;
    let (mut tx, _guard) = fx.open().await;

    fx.run(&mut tx, update_parent(&fx, 5, 50))
        .await
        .expect_err("the validator refuses the parent update");

    assert_only_rollback(&fx, tx).await;
    assert_parent_and_child_unchanged(&fx).await;
}

#[tokio::test]
async fn cascade_then_unique_violation() {
    let fx = Fixture::new().await;
    fx.bind_cascade().await;
    fx.seed(&[5, 6]).await;
    fx.resolver
        .db
        .create_unique_index("default", "parent", "parent_id_uq", &["id"])
        .await
        .unwrap();
    let (mut tx, _guard) = fx.open().await;

    let err = fx
        .run(&mut tx, update_parent(&fx, 5, 6))
        .await
        .expect_err("id 6 is taken");
    assert_eq!(err.code(), Some("unique_violation"), "{err:?}");

    assert_only_rollback(&fx, tx).await;
    assert_parent_and_child_unchanged(&fx).await;
}

#[tokio::test]
async fn second_of_two_inserts_refused() {
    let fx = Fixture::new().await;
    fx.bind_allowed_ids("items", &[1]).await;
    let (mut tx, _guard) = fx.open().await;

    fx.run(&mut tx, fx.two_inserts(1, 50))
        .await
        .expect_err("id 50 is refused");

    assert_only_rollback(&fx, tx).await;
    assert_eq!(fx.count("items", None).await, 0);
}

#[tokio::test]
async fn failing_loop_body() {
    let fx = Fixture::new().await;
    fx.bind_allowed_ids("items", &[1]).await;
    let (mut tx, _guard) = fx.open().await;

    let body = fx.request(fx.two_inserts(1, 50));
    let mut batch = Batch::new();
    batch.for_each(
        "loop",
        FilterValue::Array(vec![FilterValue::Int(1), FilterValue::Int(2)]),
        0,
        body,
    );
    fx.run(&mut tx, batch).await.expect_err("body refused");

    assert_only_rollback(&fx, tx).await;
    assert_eq!(fx.count("items", None).await, 0);
}

#[tokio::test]
async fn failing_sub_batch() {
    let fx = Fixture::new().await;
    fx.bind_allowed_ids("items", &[1]).await;
    let (mut tx, _guard) = fx.open().await;

    let body = fx.request(fx.two_inserts(1, 50));
    let mut batch = Batch::new();
    batch.sub_batch_no_bind("sub", body);
    fx.run(&mut tx, batch).await.expect_err("body refused");

    assert_only_rollback(&fx, tx).await;
    assert_eq!(fx.count("items", None).await, 0);
}

#[tokio::test]
async fn batch_ending_on_the_result_size_limit() {
    let fx = Fixture::new().await;
    let (mut tx, _guard) = fx.open().await;
    let mut batch = Batch::new();
    fx.insert(&mut batch, "ins", "items", 1);
    let request = fx.request(batch);

    let limits = BatchLimits {
        max_result_size: 1,
        ..BatchLimits::default()
    };
    let err = execute_in_open_tx_with_scope(
        Authorized::unchecked(&request, Actor::System, "test"),
        &fx.resolver,
        None,
        None,
        &mut tx,
        &ExecScope::root_with_result_size(&limits, true).with_scopes(request.scopes.clone()),
    )
    .await
    .expect_err("the insert's result is over the cap");
    assert!(matches!(err, BatchError::LimitExceeded { .. }), "{err:?}");

    assert_only_rollback(&fx, tx).await;
    assert_eq!(fx.count("items", None).await, 0);
}

// Control: a refusal before anything was staged leaves the transaction usable.
#[tokio::test]
async fn refusal_before_staging_keeps_the_tx_usable() {
    let fx = Fixture::new().await;
    fx.bind_allowed_ids("items", &[1]).await;
    let (mut tx, _guard) = fx.open().await;

    let mut refused = Batch::new();
    fx.insert(&mut refused, "bad", "items", 50);
    fx.run(&mut tx, refused)
        .await
        .expect_err("id 50 is refused");
    assert!(!tx.is_rollback_only());

    let mut good = Batch::new();
    fx.insert(&mut good, "good", "items", 1);
    fx.run(&mut tx, good).await.expect("still usable");
    let repo = fx.resolver.db.get_repo("default").expect("repo");
    commit_interactive_tx(&repo.core, tx).await.expect("commit");
    assert_eq!(fx.count("items", None).await, 1);
}

// The one-shot transactional batch already dropped everything.
#[tokio::test]
async fn one_shot_transactional_batch_drops_everything() {
    let fx = Fixture::new().await;
    fx.bind_allowed_ids("items", &[1]).await;
    let mut batch = fx.two_inserts(1, 50);
    batch.transactional();

    let response = fx.autocommit(batch).await;
    let info = response.transaction.expect("transaction info");
    assert_eq!(info.status, TransactionStatus::Aborted);
    assert_eq!(fx.count("items", None).await, 0);
}
