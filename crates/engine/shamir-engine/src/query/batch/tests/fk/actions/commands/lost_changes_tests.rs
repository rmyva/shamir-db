//! Two writers of one row: no change is undone in silence.

use std::rc::Rc;

use futures::future::join3;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::filter;
use shamir_query_builder::write;
use shamir_tx::IsolationLevel;

use super::support::{fields, Tables};
use crate::query::batch::{commit_interactive_tx, open_interactive_tx};
use crate::tx::CommitError;

/// One row: `id = 1`, everything else 0.
async fn one_row(indexed: bool) -> Tables {
    let tables = Tables::new(&["t"], &[]).await;
    if indexed {
        tables.index("t", "id").await;
    }
    tables
        .seed("t", &[("id", 1), ("k", 0), ("ref", 0), ("note", 0)])
        .await;
    tables
}

fn update_where(tables: &Tables, (field, value): (&str, i64), set: (&str, i64)) -> Batch {
    let mut batch = Batch::new();
    batch
        .try_update(
            "update",
            write::update("t")
                .where_(filter::eq(tables.scope.as_ref(), field, value).unwrap())
                .set(fields(&[set]))
                .scoped(Rc::clone(&tables.scope)),
        )
        .unwrap();
    batch
}

fn update(tables: &Tables, set: (&str, i64)) -> Batch {
    update_where(tables, ("id", 1), set)
}

fn upsert(tables: &Tables, set: (&str, i64)) -> Batch {
    let mut batch = Batch::new();
    batch
        .try_upsert(
            "upsert",
            write::upsert("t")
                .scoped(Rc::clone(&tables.scope))
                .key(fields(&[("id", 1)]))
                .value(fields(&[set])),
        )
        .unwrap();
    batch
}

fn delete(tables: &Tables) -> Batch {
    let mut batch = Batch::new();
    batch
        .try_delete(
            "delete",
            write::delete("t").where_(filter::eq(tables.scope.as_ref(), "id", 1_i64).unwrap()),
        )
        .unwrap();
    batch
}

#[tokio::test]
async fn single_writes_of_different_fields_all_survive() {
    const ROUNDS: i64 = 40;
    for indexed in [false, true] {
        let tables = one_row(indexed).await;
        let writer = |field: &'static str, upserts: bool| {
            let tables = &tables;
            async move {
                for round in 1..=ROUNDS {
                    let batch = if upserts {
                        upsert(tables, (field, round))
                    } else {
                        update(tables, (field, round))
                    };
                    tables.run(batch).await.unwrap();
                    // Nobody else writes this field.
                    assert_eq!(tables.column("t", field).await, [Some(round)]);
                }
            }
        };
        join3(
            writer("k", false),
            writer("ref", false),
            writer("note", true),
        )
        .await;
    }
}

/// A single operation reads the row, `meanwhile` is carried out, the operation
/// is committed.
async fn commit_single_after(tables: &Tables, single: Batch, meanwhile: Batch) -> CommitError {
    let core = tables.core();
    let (mut tx, _guard) = open_interactive_tx(&core, IsolationLevel::Snapshot)
        .await
        .unwrap();
    tx.set_implicit(true);
    tables.run_in(&mut tx, single).await.unwrap();
    tables.run(meanwhile).await.unwrap();
    commit_interactive_tx(&core, tx).await.err().unwrap()
}

#[tokio::test]
async fn a_single_write_does_not_undo_another() {
    for indexed in [false, true] {
        for upserts in [false, true] {
            let tables = one_row(indexed).await;
            let single = if upserts {
                upsert(&tables, ("k", 5))
            } else {
                update(&tables, ("k", 5))
            };
            let refused = commit_single_after(&tables, single, update(&tables, ("ref", 7))).await;
            assert!(
                matches!(refused, CommitError::SsiConflict { .. }),
                "{refused:?}"
            );
            assert_eq!(tables.column("t", "ref").await, [Some(7)]);
        }
    }
}

#[tokio::test]
async fn a_deleted_row_does_not_come_back() {
    let tables = one_row(false).await;
    let refused = commit_single_after(&tables, update(&tables, ("k", 5)), delete(&tables)).await;
    assert!(
        matches!(refused, CommitError::SsiConflict { .. }),
        "{refused:?}"
    );
    assert_eq!(tables.column("t", "id").await, []);
}

#[tokio::test]
async fn a_pessimistic_update_starts_from_what_the_lock_protected() {
    let tables = one_row(false).await;
    let core = tables.core();
    let open = || open_interactive_tx(&core, IsolationLevel::Pessimistic);
    let (mut first, _first) = open().await.unwrap();
    let (mut second, _second) = open().await.unwrap();
    tables
        .run_in(&mut first, update(&tables, ("k", 50)))
        .await
        .unwrap();

    // The second one waits for the lock of the first.
    let waiting = tables.run_in(&mut second, update(&tables, ("note", 1)));
    let releasing = async {
        tokio::task::yield_now().await;
        commit_interactive_tx(&core, first).await
    };
    let (waited, released) = tokio::join!(waiting, releasing);
    waited.unwrap();
    released.unwrap();
    commit_interactive_tx(&core, second).await.unwrap();

    assert_eq!(tables.column("t", "k").await, [Some(50)]);
    assert_eq!(tables.column("t", "note").await, [Some(1)]);
}

#[tokio::test]
async fn a_pessimistic_commit_notices_a_writer_without_locks() {
    let tables = one_row(false).await;
    let core = tables.core();
    let (mut tx, _guard) = open_interactive_tx(&core, IsolationLevel::Pessimistic)
        .await
        .unwrap();
    tables
        .run_in(&mut tx, update(&tables, ("k", 50)))
        .await
        .unwrap();
    tables.run(update(&tables, ("note", 1))).await.unwrap();
    let refused = commit_interactive_tx(&core, tx).await.err().unwrap();
    assert!(
        matches!(refused, CommitError::SsiConflict { .. }),
        "{refused:?}"
    );
    assert_eq!(tables.column("t", "note").await, [Some(1)]);
}

/// "All white ones black" and "all black ones white": one after the other they
/// leave one colour, so both at once must not swap the colours.
#[tokio::test]
async fn serializable_updates_do_not_swap_colours() {
    for indexed in [false, true] {
        let tables = Tables::new(&["t"], &[]).await;
        if indexed {
            tables.index("t", "k").await;
        }
        tables.seed("t", &[("id", 1), ("k", 1)]).await;
        tables.seed("t", &[("id", 2), ("k", 2)]).await;
        let core = tables.core();
        let open = || open_interactive_tx(&core, IsolationLevel::Serializable);
        let (mut first, _first) = open().await.unwrap();
        let (mut second, _second) = open().await.unwrap();
        tables
            .run_in(&mut first, update_where(&tables, ("k", 1), ("k", 2)))
            .await
            .unwrap();
        tables
            .run_in(&mut second, update_where(&tables, ("k", 2), ("k", 1)))
            .await
            .unwrap();
        commit_interactive_tx(&core, first).await.unwrap();
        assert!(commit_interactive_tx(&core, second).await.is_err());
        assert_eq!(tables.column("t", "k").await, [Some(2), Some(2)]);
    }
}
