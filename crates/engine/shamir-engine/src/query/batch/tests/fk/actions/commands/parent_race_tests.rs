use std::rc::Rc;
use std::time::Duration;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::filter;
use shamir_query_builder::write;
use shamir_query_types::admin::FkAction;
use shamir_test_diag::FlakeGuard;
use shamir_tx::IsolationLevel;

use super::support::{fields, Key, Tables};
use crate::query::batch::{commit_interactive_tx, open_interactive_tx};
use crate::tx::CommitError;

/// Below the runner's kill, so a hung test still prints where it stopped.
fn watched(name: &str) -> FlakeGuard {
    FlakeGuard::with_watchdog(name, Duration::from_secs(120))
}

async fn parent_and_child_tables(indexed: bool) -> Tables {
    let tables = Tables::new(
        &["parent", "child"],
        &[Key {
            child: "child",
            field: "ref",
            parent: "parent",
            key: "k",
            on_delete: FkAction::Restrict,
            on_update: FkAction::Restrict,
        }],
    )
    .await;
    if indexed {
        tables.index("parent", "k").await;
    }
    tables.seed("parent", &[("id", 1), ("k", 10)]).await;
    tables
}

fn change_parent(tables: &Tables, set: Option<(&str, i64)>) -> Batch {
    let the_parent = || filter::eq(tables.scope.as_ref(), "id", 1_i64).unwrap();
    let mut batch = Batch::new();
    match set {
        None => batch
            .try_delete("change", write::delete("parent").where_(the_parent()))
            .map(drop),
        Some(field) => batch
            .try_update(
                "change",
                write::update("parent")
                    .where_(the_parent())
                    .set(fields(&[field]))
                    .scoped(Rc::clone(&tables.scope)),
            )
            .map(drop),
    }
    .unwrap();
    batch
}

/// A transaction inserts a child, another command changes the parent before
/// the commit.
async fn commit_after(
    tables: &Tables,
    isolation: IsolationLevel,
    set: Option<(&str, i64)>,
    guard: &FlakeGuard,
) -> Result<(), CommitError> {
    let core = tables.core();
    let (mut tx, snapshot) = open_interactive_tx(&core, isolation).await.unwrap();
    guard.mark("tx-open");
    let child = tables.insert("child", &[("id", 1), ("ref", 10)]);
    tables.run_in(&mut tx, child).await.unwrap();
    guard.mark("child-staged");
    // The child is not stored yet: nothing holds the parent.
    tables.run(change_parent(tables, set)).await.unwrap();
    guard.mark("parent-changed");
    let outcome = commit_interactive_tx(&core, tx).await;
    guard.mark("child-commit-answered");
    drop(snapshot);
    outcome.map(drop)
}

#[tokio::test]
async fn a_child_is_not_stored_when_its_parent_has_gone() {
    let guard = watched("a_child_is_not_stored_when_its_parent_has_gone");
    for indexed in [false, true] {
        for isolation in [IsolationLevel::Snapshot, IsolationLevel::Serializable] {
            for set in [None, Some(("k", 11))] {
                guard.note("case", format!("indexed={indexed} {isolation:?} {set:?}"));
                guard.mark("seed");
                let tables = parent_and_child_tables(indexed).await;
                guard.mark("seeded");
                let outcome = commit_after(&tables, isolation, set, &guard).await;
                assert!(
                    matches!(outcome, Err(CommitError::PhantomConflict { .. })),
                    "indexed={indexed} {isolation:?} {set:?}: {outcome:?}"
                );
                assert_eq!(tables.column("child", "ref").await, []);
            }
        }
    }
}

#[tokio::test]
async fn another_change_of_the_parent_is_no_conflict() {
    let guard = watched("another_change_of_the_parent_is_no_conflict");
    let tables = parent_and_child_tables(true).await;
    guard.mark("seeded");
    let set = Some(("note", 5));
    commit_after(&tables, IsolationLevel::Snapshot, set, &guard)
        .await
        .unwrap();
    assert_eq!(tables.column("child", "ref").await, [Some(10)]);
}

#[tokio::test]
async fn a_child_and_its_parent_may_come_in_one_transaction() {
    let tables = parent_and_child_tables(true).await;
    let core = tables.core();
    let (mut tx, _guard) = open_interactive_tx(&core, IsolationLevel::Snapshot)
        .await
        .unwrap();
    for (table, row) in [
        ("parent", [("id", 2), ("k", 20)]),
        ("child", [("id", 1), ("ref", 20)]),
    ] {
        tables
            .run_in(&mut tx, tables.insert(table, &row))
            .await
            .unwrap();
    }
    commit_interactive_tx(&core, tx).await.unwrap();
    assert_eq!(tables.column("child", "ref").await, [Some(20)]);
}

/// With the task's budget spent, tokio resources answer "later" until the task
/// yields: a fixture that blocks the only worker on one of them never returns.
#[tokio::test]
async fn a_fixture_builds_when_the_task_budget_is_spent() {
    while tokio::task::coop::has_budget_remaining() {
        tokio::task::consume_budget().await;
    }
    let tables = parent_and_child_tables(false).await;
    assert_eq!(tables.column("parent", "k").await, [Some(10)]);
}
