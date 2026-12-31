//! #2836 — an index rename that is refused changes nothing, at the next open
//! either, and its request id can run again.

use std::sync::Arc;

use shamir_index::base_index::ddl_op_log;
use shamir_query_types::read::{DdlOpKind, DdlOpState, DdlOpStatus};
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_tx::mvcc_store::newest_versions_above;
use shamir_tx::{MvccStore, RepoTxGate};
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use crate::TableManager;

#[derive(Clone, Copy, Debug)]
enum Family {
    Regular,
    Unique,
    Sorted,
}

impl Family {
    async fn create(self, table: &TableManager, name: &str) {
        let created = match self {
            Self::Regular => table.create_index(name, &["n"]).await,
            Self::Unique => table.create_unique_index(name, &["n"]).await,
            Self::Sorted => table.create_sorted_index(name, &["n"]).await,
        };
        created.unwrap();
    }

    async fn exists(self, table: &TableManager, name: &str) -> bool {
        match self {
            Self::Regular => table.index_exists(name).await,
            Self::Unique => table.unique_index_exists(name).await,
            Self::Sorted => table.sorted_index_exists(name).await,
        }
    }
}

struct Stores {
    data: Arc<dyn Store>,
    info: Arc<dyn Store>,
    history: Arc<dyn Store>,
}

impl Stores {
    fn new() -> Self {
        let store = || Arc::new(InMemoryStore::new()) as Arc<dyn Store>;
        Self {
            data: store(),
            info: store(),
            history: store(),
        }
    }

    async fn open(&self) -> (TableManager, Arc<RepoTxGate>) {
        let newest = newest_versions_above(self.history.as_ref(), 0, |_| false)
            .await
            .unwrap();
        let last = newest.map_or(0, |newest| newest.highest);
        let gate = Arc::new(RepoTxGate::new(last, 1));
        let mvcc = MvccStore::new(Arc::clone(&self.history), Arc::clone(&gate));
        let table =
            TableManager::create("t".into(), Arc::clone(&self.data), Arc::clone(&self.info))
                .await
                .unwrap()
                .with_mvcc_store(Arc::new(mvcc))
                .with_changefeed(Arc::clone(&gate));
        (table, gate)
    }

    async fn state(&self, id: RecordId) -> Option<DdlOpState> {
        let status = ddl_op_log::read_op_status(&self.info, &id).await.unwrap();
        status.map(|status| status.state)
    }
}

/// A commit breaks off after the rename has waited for the others and before it
/// holds the writers out.
///
/// Red while the rename had stored its tombstone by then: the caller was told
/// that nothing was changed, and the next open renamed the index.
#[tokio::test]
async fn a_rename_refused_beside_a_broken_off_commit_is_not_done_at_the_next_open() {
    for family in [Family::Regular, Family::Unique, Family::Sorted] {
        let stores = Stores::new();
        let (table, gate) = stores.open().await;
        let interner = table.interner().get().await.unwrap();
        let mut row = new_map();
        row.insert(
            interner.touch_ind("n").unwrap().into_key(),
            InnerValue::Int(1),
        );
        table.insert(&InnerValue::Map(row)).await.unwrap();
        family.create(&table, "old").await;

        let permit = table.write_domain.admit().await.unwrap();
        let mut commit = gate.assign_next_version_guarded();
        commit.wal_accepted();
        drop(commit);
        let id = RecordId::new();
        let refused = table
            .rename_index_admitted("old", "new", Some(id), &permit)
            .await;
        assert!(
            matches!(&refused, Err(DbError::ServerBusy(_))),
            "{family:?}: {refused:?}"
        );
        assert_eq!(stores.state(id).await, None, "{family:?}");
        drop(permit);
        drop(table);

        let (table, _gate) = stores.open().await;
        assert!(family.exists(&table, "old").await, "{family:?}: renamed");
        assert!(!family.exists(&table, "new").await, "{family:?}: renamed");

        // The same request once more.
        table.rename_index("old", "new", Some(id)).await.unwrap();
        let state = stores.state(id).await;
        assert!(
            matches!(state, Some(DdlOpState::Succeeded { .. })),
            "{family:?}: {state:?}"
        );
        assert!(!family.exists(&table, "old").await, "{family:?}");
        assert!(family.exists(&table, "new").await, "{family:?}");
    }
}

/// A renamed index and its interner name survive reopening for each family.
#[tokio::test]
async fn renamed_name_is_durable_for_each_family() {
    for family in [Family::Regular, Family::Unique, Family::Sorted] {
        let stores = Stores::new();
        let (table, _gate) = stores.open().await;
        let interner = table.interner().get().await.unwrap();
        let mut row = new_map();
        row.insert(
            interner.touch_ind("n").unwrap().into_key(),
            InnerValue::Int(1),
        );
        table.insert(&InnerValue::Map(row)).await.unwrap();
        family.create(&table, "old").await;

        let rename_target = "new";
        table
            .rename_index("old", rename_target, None)
            .await
            .unwrap();
        drop(table);

        let (reopened, _gate) = stores.open().await;
        let interner = reopened.interner().get().await.unwrap();
        assert!(interner.get_ind(rename_target).is_some(), "{family:?}");
        assert!(family.exists(&reopened, rename_target).await, "{family:?}");
    }
}

/// An operation that has ended keeps its final state; one that has not is ended
/// as failed.
#[tokio::test]
async fn only_an_open_status_is_ended_as_failed() {
    let stores = Stores::new();
    let (table, _gate) = stores.open().await;
    let permit = table.write_domain.admit().await.unwrap();
    let kind = DdlOpKind::DropHashIndex {
        index_name: "old".into(),
    };
    let done = DdlOpState::Succeeded { completed_at: 1 };
    for (state, failed) in [(DdlOpState::InProgress, true), (done.clone(), false)] {
        let op_id = RecordId::new();
        let status = DdlOpStatus {
            op_id,
            kind: kind.clone(),
            state,
        };
        table
            .write_ddl_op_status_admitted(&status, &permit)
            .await
            .unwrap();
        table
            .end_failed_ddl_op_admitted(op_id, kind.clone(), &permit)
            .await;
        match stores.state(op_id).await {
            Some(DdlOpState::Failed { .. }) => assert!(failed),
            other => assert_eq!(other, Some(done.clone())),
        }
    }
}
