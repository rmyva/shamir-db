//! Overflow: `execute_batch` parity regression for the interactive-tx
//! depth guard, split out of `tx/interactive_tx_tests.rs` to keep it under
//! the 1000-line layout limit while staying nested in its test scope.

use super::filter_depth_overflow::deeply_nested_not_filter;
use super::*;

/// Regression pairing: the SAME shape over the plain `execute_batch` path
/// must ALSO reject — proving both call sites now agree (before #670 they
/// silently diverged: `execute_batch` rejected, `execute_in_open_tx` did not).
#[tokio::test]
async fn execute_batch_rejects_deeply_nested_filter_parity_check() {
    let factory = crate::repo::repo_types::BoxRepoFactory::in_memory();
    let repo = crate::repo::RepoInstance::from_factory(
        "test".into(),
        factory,
        vec![crate::table::TableConfig::new("users")],
    )
    .await
    .unwrap();
    let resolver = TxTestResolver { repo: repo.clone() };

    let users = repo.get_table("users").await.unwrap();
    let scope = std::rc::Rc::new(InternerScope::from_table(&users, &["x"]).await);

    let mut b = Batch::new();
    b.id(1);
    b.try_query(
        "r",
        Query::from("users")
            .with_scope(scope.clone())
            .where_(deeply_nested_not_filter(100, target(scope.as_ref(), "x"))),
    )
    .unwrap();
    let req = b.build();

    let err = execute_batch(&req, &resolver, None, None, Actor::System, "test")
        .await
        .expect_err("execute_batch must reject the same over-deep filter");
    assert!(
        matches!(err, BatchError::QueryError { .. }),
        "expected a QueryError naming the nesting-depth violation, got {:?}",
        err
    );
}
