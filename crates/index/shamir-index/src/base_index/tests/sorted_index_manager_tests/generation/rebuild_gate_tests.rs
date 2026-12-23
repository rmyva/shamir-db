//! A sorted index that is being rebuilt or renamed answers no read.

use std::sync::Arc;

use shamir_storage::error::DbError;
use shamir_types::types::record_id::RecordId;

use crate::base_index::backfill_pause_hook::BackfillPauseHook;
use crate::base_index::sorted_index_manager::{SortedIndexDefinition, SortedIndexManager};
use crate::state::IndexState;

use super::super::helpers::{fresh_mgr, record_with_int};

#[tokio::test]
async fn begin_rebuild_keeps_the_definition_and_refuses_reads() {
    let (store, mgr) = fresh_mgr().await;
    mgr.register(SortedIndexDefinition::new(101, vec![201]))
        .await
        .unwrap();
    let id = RecordId::new();
    mgr.on_record_created(&id, &record_with_int(201, 7), 1)
        .await
        .unwrap();

    assert!(mgr.begin_rebuild(101).await.unwrap());
    assert!(matches!(
        mgr.lookup_range(101, None, None).await,
        Err(DbError::IndexDrainInProgress(_))
    ));

    // A stop here: the definition survives, still not readable.
    let reopened = SortedIndexManager::new(Arc::clone(&store)).await.unwrap();
    let def = reopened.find_by_name_interned(101).unwrap();
    assert_eq!(def.state, IndexState::Building);
    assert!(matches!(
        reopened.lookup_range(101, None, None).await,
        Err(DbError::IndexDrainInProgress(_))
    ));
}

#[tokio::test]
async fn a_rename_in_progress_refuses_reads_of_both_names() {
    let (_, mgr) = fresh_mgr().await;
    mgr.register(SortedIndexDefinition::new(101, vec![201]))
        .await
        .unwrap();
    let id = RecordId::new();
    mgr.on_record_created(&id, &record_with_int(201, 7), 1)
        .await
        .unwrap();

    let hook = Arc::new(BackfillPauseHook::new());
    mgr.set_rename_rekey_pause_hook(Some(Arc::clone(&hook)));
    let renaming = mgr.clone();
    let rename = tokio::spawn(async move {
        renaming
            .rename_index_sorted(101, 102, None, None, None)
            .await
    });
    hook.wait_until_parked().await;

    // The definition is under the new name, the postings under the old one.
    for name in [101, 102] {
        assert!(matches!(
            mgr.lookup_range(name, None, None).await,
            Err(DbError::IndexDrainInProgress(_))
        ));
    }

    hook.release();
    rename.await.unwrap().unwrap();
    assert_eq!(mgr.lookup_range(102, None, None).await.unwrap(), vec![id]);
}
