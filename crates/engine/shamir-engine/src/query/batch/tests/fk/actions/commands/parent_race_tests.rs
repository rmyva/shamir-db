use std::rc::Rc;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::filter;
use shamir_query_builder::write;
use shamir_query_types::admin::FkAction;
use shamir_tx::IsolationLevel;

use super::support::{fields, Key, Tables};
use crate::query::batch::{commit_interactive_tx, open_interactive_tx};
use crate::tx::CommitError;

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
) -> Result<(), CommitError> {
    let core = tables.core();
    let (mut tx, guard) = open_interactive_tx(&core, isolation).await.unwrap();
    let child = tables.insert("child", &[("id", 1), ("ref", 10)]);
    tables.run_in(&mut tx, child).await.unwrap();
    // The child is not stored yet: nothing holds the parent.
    tables.run(change_parent(tables, set)).await.unwrap();
    let outcome = commit_interactive_tx(&core, tx).await;
    drop(guard);
    outcome.map(drop)
}

#[tokio::test]
async fn a_child_is_not_stored_when_its_parent_has_gone() {
    for indexed in [false, true] {
        for isolation in [IsolationLevel::Snapshot, IsolationLevel::Serializable] {
            for set in [None, Some(("k", 11))] {
                let tables = parent_and_child_tables(indexed).await;
                let outcome = commit_after(&tables, isolation, set).await;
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
    let tables = parent_and_child_tables(true).await;
    commit_after(&tables, IsolationLevel::Snapshot, Some(("note", 5)))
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
