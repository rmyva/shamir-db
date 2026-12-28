use std::rc::Rc;

use bytes::Bytes;
use futures::StreamExt;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::filter;
use shamir_query_builder::write;
use shamir_query_types::admin::FkAction;
use shamir_query_types::TableRef;
use shamir_tx::{IsolationLevel, StagingStore, TxContext, TxId};
use shamir_types::core::interner::InternerKey;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use super::super::support::intern_field_ids;
use super::support::{fields, refused_with, Key, Tables};
use crate::query::batch::fk_actions::plan_cascade;
use crate::query::batch::fk_on_update::plan_fk_on_update;

/// `b.k -> a.k`, `c.k -> b.k`: a chain by one key.
async fn chain(to_a: FkAction, to_b: FkAction) -> Tables {
    let key = |child, parent, action| Key {
        child,
        field: "k",
        parent,
        key: "k",
        on_delete: action,
        on_update: action,
    };
    let tables = Tables::new(
        &["a", "b", "c"],
        &[key("b", "a", to_a), key("c", "b", to_b)],
    )
    .await;
    for table in ["a", "b", "c"] {
        tables.seed(table, &[("id", 1), ("k", 1)]).await;
    }
    tables
}

fn rekey(tables: &Tables, table: &str, from: i64, to: i64) -> Batch {
    let mut batch = Batch::new();
    batch
        .try_update(
            "rekey",
            write::update(table)
                .where_(filter::eq(tables.scope.as_ref(), "k", from).unwrap())
                .set(fields(&[("k", to)]))
                .scoped(Rc::clone(&tables.scope)),
        )
        .unwrap();
    batch
}

fn delete(tables: &Tables, batch: &mut Batch, table: &str) {
    batch
        .try_delete(
            format!("delete_{table}"),
            write::delete(table).where_(filter::eq(tables.scope.as_ref(), "k", 1_i64).unwrap()),
        )
        .unwrap();
}

#[tokio::test]
async fn a_new_key_reaches_the_grandchildren() {
    for (to_b, expected) in [(FkAction::Cascade, Some(7)), (FkAction::SetNull, None)] {
        let tables = chain(FkAction::Cascade, to_b).await;
        tables.run(rekey(&tables, "a", 1, 7)).await.unwrap();
        assert_eq!(tables.column("b", "k").await, [Some(7)], "{to_b:?}");
        assert_eq!(tables.column("c", "k").await, [expected], "{to_b:?}");
    }
}

#[tokio::test]
async fn a_grandchild_may_refuse_a_new_key() {
    let tables = chain(FkAction::Cascade, FkAction::Restrict).await;
    let refused = tables.run(rekey(&tables, "a", 1, 7)).await;
    assert!(refused_with(refused, "fk_restrict"));
    for table in ["a", "b", "c"] {
        assert_eq!(tables.column(table, "k").await, [Some(1)], "{table}");
    }
}

#[tokio::test]
async fn a_ring_of_keys_is_followed_once() {
    let key = |child, parent| Key {
        child,
        field: "k",
        parent,
        key: "k",
        on_delete: FkAction::NoAction,
        on_update: FkAction::Cascade,
    };
    let ring = Tables::new(&["a", "b"], &[key("b", "a"), key("a", "b")]).await;
    let field = intern_field_ids(&ring.resolver.db, "a", &["k"]).await[0];
    for name in ["a", "b"] {
        // Past the checks: neither row can come first.
        let mut row = new_map();
        row.insert(InternerKey::new(field.get()), InnerValue::Int(1));
        let table = ring.resolver.db.get_table("default", name).await.unwrap();
        table.insert(&InnerValue::Map(row)).await.unwrap();
    }
    ring.run(rekey(&ring, "a", 1, 7)).await.unwrap();
    assert_eq!(ring.column("a", "k").await, [Some(7)]);
    assert_eq!(ring.column("b", "k").await, [Some(7)]);
}

#[tokio::test]
async fn a_cascade_stops_at_a_row_that_must_not_lose_its_parent() {
    for indexed in [false, true] {
        let tables = chain(FkAction::Cascade, FkAction::Restrict).await;
        if indexed {
            tables.index("c", "k").await;
        }
        let mut batch = Batch::new();
        delete(&tables, &mut batch, "a");
        assert!(refused_with(tables.run(batch).await, "fk_restrict"));
        for table in ["a", "b", "c"] {
            assert_eq!(tables.column(table, "k").await, [Some(1)], "{table}");
        }
    }
}

#[tokio::test]
async fn a_child_deleted_in_the_same_transaction_does_not_hold_its_parent() {
    for indexed in [false, true] {
        let tables = chain(FkAction::Restrict, FkAction::Restrict).await;
        if indexed {
            tables.index("b", "k").await;
            tables.index("c", "k").await;
        }
        let mut batch = Batch::new();
        batch.transactional();
        for table in ["c", "b", "a"] {
            delete(&tables, &mut batch, table);
        }
        let response = tables.run(batch).await.unwrap();
        assert!(
            response.transaction.unwrap().is_committed(),
            "indexed={indexed}"
        );
        assert_eq!(tables.column("a", "k").await, []);
    }
}

#[tokio::test]
async fn an_unreadable_child_row_stops_every_action() {
    let tables = chain(FkAction::Cascade, FkAction::Cascade).await;
    let parent = tables.resolver.db.get_table("default", "a").await.unwrap();
    let child = tables.resolver.db.get_table("default", "b").await.unwrap();
    let stored = parent.list_stream(8);
    futures::pin_mut!(stored);
    let (id, row) = stored.next().await.unwrap().unwrap().remove(0);
    let rows = [(id, row.into_inner().unwrap().to_bytes().unwrap())];

    let mut tx = TxContext::new(TxId::new(1), 0, u64::MAX, IsolationLevel::Snapshot);
    let mut staging = StagingStore::new(std::sync::Arc::clone(child.data_store()));
    staging.set(
        RecordId::from_ts(77).to_bytes().into(),
        Bytes::from_static(&[0x81]),
    );
    tx.write_set.insert(child.table_token(), staging);

    let table = TableRef::with_repo("default", "a");
    let resolver = &tables.resolver;
    let deleted = plan_cascade(resolver, &table, &rows, "x", &tx).await;
    assert_eq!(deleted.err().unwrap().code(), Some("fk_actions"));

    let set = fields(&[("k", 7)]).build(tables.scope.as_ref()).unwrap();
    let updated = plan_fk_on_update(resolver, &table, &set, &rows, "x", &tx).await;
    assert_eq!(updated.err().unwrap().code(), Some("fk_on_update"));
}
