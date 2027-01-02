//! #2836 — refusal, successful rename and final-status regressions.

use super::refused_rename_support::{Family, Stores};
use shamir_query_types::read::{DdlOpKind, DdlOpState, DdlOpStatus};
use shamir_storage::error::DbError;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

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
