use std::rc::Rc;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::filter;
use shamir_query_builder::write::{self, doc};
use shamir_query_types::admin::FkAction;

use super::support::{fields, refused_with, Key, Tables};

fn upsert(tables: &Tables, key: &[(&str, i64)], value: &[(&str, i64)], in_tx: bool) -> Batch {
    let mut batch = Batch::new();
    if in_tx {
        batch.transactional();
    }
    batch
        .try_upsert(
            "upsert",
            write::upsert("parent")
                .scoped(Rc::clone(&tables.scope))
                .key(fields(key))
                .value(fields(value)),
        )
        .unwrap();
    batch
}

/// `child.ref` refers to `parent.k`; the parent holds 10, one child refers to
/// it and one to nothing.
async fn parent_and_children(on_update: FkAction) -> Tables {
    let tables = Tables::new(
        &["parent", "child"],
        &[Key {
            child: "child",
            field: "ref",
            parent: "parent",
            key: "k",
            on_delete: FkAction::NoAction,
            on_update,
        }],
    )
    .await;
    tables.seed("parent", &[("id", 5), ("k", 10)]).await;
    tables.seed("parent", &[("id", 6), ("k", 11)]).await;
    tables.seed("child", &[("id", 1), ("ref", 10)]).await;
    tables.seed("child", &[("id", 2), ("ref", 11)]).await;
    tables
}

#[tokio::test]
async fn an_upsert_follows_the_on_update_rule() {
    for in_tx in [false, true] {
        for (rule, children) in [
            (FkAction::Cascade, vec![Some(11), Some(20)]),
            (FkAction::SetNull, vec![None, Some(11)]),
        ] {
            let tables = parent_and_children(rule).await;
            let request = upsert(&tables, &[("id", 5)], &[("id", 5), ("k", 20)], in_tx);
            tables.run(request).await.unwrap();
            assert_eq!(
                tables.column("parent", "k").await,
                [Some(11), Some(20)],
                "{rule:?}"
            );
            assert_eq!(tables.column("child", "ref").await, children, "{rule:?}");
        }
    }
}

#[tokio::test]
async fn an_upsert_is_refused_by_on_update_restrict() {
    for in_tx in [false, true] {
        let tables = parent_and_children(FkAction::Restrict).await;
        let request = upsert(&tables, &[("id", 5)], &[("k", 20)], in_tx);
        assert!(refused_with(tables.run(request).await, "fk_restrict"));
        assert_eq!(tables.column("parent", "k").await, [Some(10), Some(11)]);
        assert_eq!(tables.column("child", "ref").await, [Some(10), Some(11)]);
    }
}

#[tokio::test]
async fn an_upsert_that_inserts_or_keeps_the_key_leaves_the_children() {
    let tables = parent_and_children(FkAction::Restrict).await;
    for (key, value) in [(7, 20), (5, 10)] {
        let request = upsert(&tables, &[("id", key)], &[("id", key), ("k", value)], false);
        tables.run(request).await.unwrap();
    }
    assert_eq!(
        tables.column("parent", "k").await,
        [Some(10), Some(11), Some(20)]
    );
}

#[tokio::test]
async fn an_upsert_sees_what_its_transaction_changed() {
    for indexed in [false, true] {
        let tables = Tables::new(&["parent"], &[]).await;
        if indexed {
            tables.index("parent", "id").await;
        }
        tables.seed("parent", &[("id", 1), ("k", 10)]).await;
        tables.seed("parent", &[("id", 2), ("k", 20)]).await;

        let set = |id: i64, k: i64| {
            write::upsert("parent")
                .scoped(Rc::clone(&tables.scope))
                .key(fields(&[("id", id)]))
                .value(fields(&[("id", id), ("k", k)]))
        };
        let mut batch = Batch::new();
        batch.transactional();
        // A new key twice: one row.
        batch.try_upsert("new", set(3, 30)).unwrap();
        batch.try_upsert("new_again", set(3, 31)).unwrap();
        // The key moved to another value: the row is found by the new one only.
        batch
            .try_update(
                "move",
                write::update("parent")
                    .where_(filter::eq(tables.scope.as_ref(), "id", 1_i64).unwrap())
                    .set(doc().set("id", 4_i64).unwrap())
                    .scoped(Rc::clone(&tables.scope)),
            )
            .unwrap();
        batch.try_upsert("moved", set(4, 11)).unwrap();
        batch.try_upsert("left", set(1, 12)).unwrap();
        // The row was deleted: a new one takes its key.
        batch
            .try_delete(
                "delete",
                write::delete("parent")
                    .where_(filter::eq(tables.scope.as_ref(), "id", 2_i64).unwrap()),
            )
            .unwrap();
        batch.try_upsert("deleted", set(2, 21)).unwrap();

        let response = tables.run(batch).await.unwrap();
        assert!(response.transaction.unwrap().is_committed());
        assert_eq!(
            tables.column("parent", "id").await,
            [Some(1), Some(2), Some(3), Some(4)],
            "indexed={indexed}"
        );
        assert_eq!(
            tables.column("parent", "k").await,
            [Some(11), Some(12), Some(21), Some(31)],
            "indexed={indexed}"
        );
    }
}

#[tokio::test]
async fn an_upsert_without_a_key_field_is_refused() {
    let tables = Tables::new(&["parent"], &[]).await;
    tables.seed("parent", &[("id", 1), ("k", 10)]).await;
    let request = upsert(&tables, &[], &[("k", 99)], false);
    assert!(refused_with(tables.run(request).await, "validation"));
    assert_eq!(tables.column("parent", "k").await, [Some(10)]);
}
