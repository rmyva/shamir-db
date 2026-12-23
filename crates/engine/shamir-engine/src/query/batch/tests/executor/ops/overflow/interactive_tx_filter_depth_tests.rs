//! #670 — `execute_in_open_tx` must enforce the filter-nesting-depth DoS
//! guard, exactly like `execute_batch_impl`/`run_nested_body_in_outer_tx`
//! already do. Before the fix, `execute_in_open_tx` called `BatchPlanner::plan`
//! + `validate_tables` but never `validate_filter_depth`, letting an
//! interactive-tx client submit an arbitrarily deeply nested filter.
//!
//! Included via `#[path = ...]` from `tx/interactive_tx_tests.rs` so the
//! parent's private helpers (`target`, `InternerScope`, tx fns) stay in scope.

use shamir_query_types::filter::Filter;

use super::*;

/// Build a `Filter::Not` chain `depth` levels deep, wrapping a trivial
/// `IsNotNull` leaf — the cheapest way to exceed `MAX_FILTER_DEPTH` (64)
/// without needing real field data.
pub(super) fn deeply_nested_not_filter(depth: usize, leaf: FieldTarget) -> Filter {
    let mut f = Filter::IsNotNull { field: leaf };
    for _ in 0..depth {
        f = Filter::Not {
            filter: Box::new(f),
        };
    }
    f
}

#[tokio::test]
async fn execute_in_open_tx_rejects_deeply_nested_filter() {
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

    let (mut tx, guard) = open_interactive_tx(&repo.core, shamir_tx::IsolationLevel::Snapshot)
        .await
        .unwrap();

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

    let err = execute_in_open_tx(&req, &resolver, None, None, &Actor::System, "test", &mut tx)
        .await
        .expect_err(
            "a filter nesting 100 levels deep (> MAX_FILTER_DEPTH=64) must be \
             rejected by execute_in_open_tx, exactly like execute_batch already \
             rejects it",
        );
    assert!(
        matches!(err, BatchError::QueryError { .. }),
        "expected a QueryError naming the nesting-depth violation, got {:?}",
        err
    );

    drop(tx);
    drop(guard);
}
