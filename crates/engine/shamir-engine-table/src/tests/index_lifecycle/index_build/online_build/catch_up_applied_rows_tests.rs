//! #2822 — the catch-up of an online CREATE INDEX leaves the index as the rows
//! are, also when a captured row is not visible yet, is captured before it is
//! applied, or changes again between two rounds.

use std::sync::Arc;

use shamir_index::base_index::index_definition::IndexDefinition;
use shamir_index::base_index::index_info_item::IndexInfoItem;
use shamir_index::state::IndexState;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{KvOp, RecordKey, Store};
use shamir_tx::{MvccStore, RepoTxGate};
use shamir_types::core::interner::InternerKey;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use crate::TableManager;

struct Building {
    table: TableManager,
    gate: Arc<RepoTxGate>,
    mvcc: Arc<MvccStore>,
    name: InternerKey,
    index: u64,
}

impl Building {
    async fn new() -> Self {
        let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
        let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
        let history: Arc<dyn Store> = Arc::new(InMemoryStore::new());
        let gate = Arc::new(RepoTxGate::fresh());
        let mvcc = Arc::new(MvccStore::new(history, Arc::clone(&gate)));
        let table = TableManager::create("t".into(), data, info)
            .await
            .unwrap()
            .with_mvcc_store(Arc::clone(&mvcc))
            .with_changefeed(Arc::clone(&gate));
        let interner = table.interner().get().await.unwrap();
        let name = interner.touch_ind("name").unwrap().into_key();
        let index = interner.touch_ind("by_name").unwrap().into_key().id();
        table.interner().persist().await.unwrap();
        Self {
            table,
            gate,
            mvcc,
            name,
            index,
        }
    }

    fn row(&self, name: &str) -> InnerValue {
        let mut row = new_map();
        row.insert(self.name.clone(), InnerValue::Str(name.into()));
        InnerValue::Map(row)
    }

    fn definition(&self) -> IndexDefinition {
        IndexDefinition {
            name_interned: self.index,
            paths: vec![IndexInfoItem::new(vec![self.name.id()])],
            state: IndexState::Building,
            instance_epoch: 0,
        }
    }

    async fn posted(&self, name: &str) -> Vec<RecordId> {
        self.table
            .index_manager_ref()
            .lookup_by_index(self.index, &[InnerValue::Str(name.into())])
            .await
            .unwrap()
            .map_or_else(Vec::new, |rows| rows.to_vec())
    }
}

/// An insert, a set and a delete are durable and captured, but a pending
/// version of another table holds theirs back until the index is ready.
///
/// Red while the catch-up read the committed state: the inserted row stayed
/// out of the index, the changed one under its old name, the deleted one in it.
#[tokio::test]
async fn direct_writes_held_back_during_the_build_are_in_the_index() {
    let build = Building::new().await;
    let table = &build.table;
    let changed = table.insert(&build.row("old")).await.unwrap();
    let deleted = table.insert(&build.row("deleted")).await.unwrap();

    let permit = table.write_domain.admit().await.unwrap();
    let phase = table
        .phase_b_a_backfill("by_name", build.definition(), 1000, &permit)
        .await
        .unwrap()
        .expect("the table has a changefeed");
    let other_table = build.gate.assign_next_version_guarded();
    let (inserted, _) = table
        .insert_unacknowledged(&build.row("inserted"))
        .await
        .unwrap();
    table
        .set_unacknowledged(changed, &build.row("new"))
        .await
        .unwrap();
    table.delete_unacknowledged(deleted).await.unwrap();
    assert!(
        table.get(inserted).await.is_err(),
        "the version must still be held back"
    );

    table
        .phase_c_d_catchup_and_publish(build.index, phase, &permit)
        .await
        .unwrap();
    other_table.commit();

    assert_eq!(table.get(inserted).await.unwrap(), build.row("inserted"));
    assert_eq!(build.posted("inserted").await, [inserted]);
    assert_eq!(build.posted("new").await, [changed]);
    assert!(build.posted("old").await.is_empty());
    assert!(build.posted("deleted").await.is_empty());
}

/// A row changes, a round takes it, and it changes again before the last one:
/// back to what it was at the pin, and on to a third value.
///
/// Red while each round started from the value at the pin: the first row looked
/// unchanged and stayed under the name in between, the second had two entries.
#[tokio::test]
async fn a_row_that_changes_again_after_its_round_has_one_entry() {
    let build = Building::new().await;
    let table = &build.table;
    let back = table.insert(&build.row("back")).await.unwrap();
    let on = table.insert(&build.row("first")).await.unwrap();

    let permit = table.write_domain.admit().await.unwrap();
    let mut phase = table
        .phase_b_a_backfill("by_name", build.definition(), 1000, &permit)
        .await
        .unwrap()
        .expect("the table has a changefeed");
    table.set(back, &build.row("between")).await.unwrap();
    table.set(on, &build.row("second")).await.unwrap();
    assert!(table.catch_up_round(build.index, &mut phase).await.unwrap());
    table.set(back, &build.row("back")).await.unwrap();
    table.set(on, &build.row("third")).await.unwrap();
    table
        .phase_c_d_catchup_and_publish(build.index, phase, &permit)
        .await
        .unwrap();

    assert_eq!(build.posted("back").await, [back]);
    assert_eq!(build.posted("third").await, [on]);
    for gone in ["between", "first", "second"] {
        assert!(build.posted(gone).await.is_empty(), "{gone}");
    }
}

/// A transaction captures its row while it plans the index entries, and applies
/// the row at its commit. A round between the two finds nothing there, and
/// nothing captures the row again.
///
/// Red while the last round took only the rows captured since: the committed
/// row was not in the index.
#[tokio::test]
async fn a_row_applied_after_its_round_is_in_the_index() {
    let build = Building::new().await;
    let table = &build.table;
    let permit = table.write_domain.admit().await.unwrap();
    let mut phase = table
        .phase_b_a_backfill("by_name", build.definition(), 1000, &permit)
        .await
        .unwrap()
        .expect("the table has a changefeed");

    // The two halves of a transactional insert.
    let id = RecordId::new();
    let row = build.row("late");
    let planned = table
        .index_manager_ref()
        .plan_record_created(&id, &row)
        .await
        .unwrap();
    assert!(planned.is_empty(), "captured instead of planned");
    assert!(table.catch_up_round(build.index, &mut phase).await.unwrap());
    let version = build.gate.assign_next_version_guarded();
    let key = RecordKey::from_slice(id.as_bytes());
    build.mvcc.apply_committed_visible(
        &[KvOp::Set(key, row.to_bytes().unwrap())],
        version.version(),
    );
    version.commit();

    table
        .phase_c_d_catchup_and_publish(build.index, phase, &permit)
        .await
        .unwrap();
    assert_eq!(table.get(id).await.unwrap(), row);
    assert_eq!(build.posted("late").await, [id]);
}
