use crate::index2_backfill_hook::BackfillPauseHook as Index2BackfillPauseHook;
use crate::TableManager;
use shamir_index::base_index::backfill_pause_hook::BackfillPauseHook;
use shamir_index::base_index::ddl_op_log;
use shamir_query_types::read::DdlOpState;
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_tx::mvcc_store::newest_versions_above;
use shamir_tx::{MvccStore, RepoTxGate};
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;
use std::sync::Arc;

use crate::tests::index_lifecycle::recovery::rename::hash_rename::shared::p997_hash_rename_durability_tests::*;

// ============================================================================
// Regular hash rename refused by an orphan commit during online Phase D
// ============================================================================

#[tokio::test]
async fn p2846_regular_busy_during_online_rename_keeps_old_and_allows_retry() {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let history: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let gate = Arc::new(RepoTxGate::fresh());
    let mvcc = Arc::new(MvccStore::new(Arc::clone(&history), Arc::clone(&gate)));
    let mgr = TableManager::create("people".into(), Arc::clone(&data), Arc::clone(&info))
        .await
        .unwrap()
        .with_mvcc_store(Arc::clone(&mvcc))
        .with_changefeed(Arc::clone(&gate));
    let field = key_id(&mgr, "email").await;
    mgr.insert(&record_with_str(field, "busy@x.com"))
        .await
        .unwrap();
    mgr.create_index("old", &["email"]).await.unwrap();

    // The online build's Phase D announces that its barrier is held. Only then
    // leave an unresolved post-WAL ticket, before Phase D's residual check.
    let phase_d = Arc::new(Index2BackfillPauseHook::new());
    mgr.set_phase_d_pause_hook(Some(Arc::clone(&phase_d)));
    let permit = mgr.write_domain.admit().await.unwrap();
    let op_id = RecordId::new();
    let rename_gate = Arc::clone(&gate);
    let rename_table = mgr.clone();
    let mut rename = tokio::spawn(async move {
        rename_table
            .rename_index_admitted("old", "new", Some(op_id), &permit)
            .await
    });

    tokio::select! {
        result = &mut rename => {
            panic!("rename completed before Phase D was parked: {result:?}");
        }
        _ = phase_d.wait_until_parked() => {}
    }

    let mut commit = rename_gate.assign_next_version_guarded();
    commit.wal_accepted();
    drop(commit);
    phase_d.release();

    let result = rename.await.unwrap();
    assert!(matches!(result, Err(DbError::ServerBusy(_))), "{result:?}");
    assert!(mgr.index_exists("old").await);
    assert!(!mgr.index_exists("new").await);
    assert!(
        !mgr.lookup_by_index("old", &[InnerValue::Str("busy@x.com".into())])
            .await
            .unwrap()
            .is_empty(),
        "old index postings remain available"
    );
    let new_id = mgr.interner().get().await.unwrap().get_ind("new");
    assert!(
        new_id.is_none_or(|key| {
            mgr.index_manager_ref()
                .get_index_definition(key.id())
                .is_none()
        }),
        "failed rename must not leave a Building target"
    );
    assert_eq!(
        ddl_op_log::read_op_status(&info, &op_id)
            .await
            .unwrap()
            .map(|status| status.state),
        None,
        "clean rollback clears only the matching InProgress status"
    );
    assert!(load_regular_rename_tombstone(&info).await.is_empty());

    drop(mgr);
    let newest = newest_versions_above(history.as_ref(), 0, |_| false)
        .await
        .unwrap();
    let last = newest.map_or(0, |newest| newest.highest);
    let reopened_gate = Arc::new(RepoTxGate::new(last, 1));
    let reopened_mvcc = Arc::new(MvccStore::new(
        Arc::clone(&history),
        Arc::clone(&reopened_gate),
    ));
    let reopened = TableManager::create("people".into(), data, Arc::clone(&info))
        .await
        .unwrap()
        .with_mvcc_store(reopened_mvcc)
        .with_changefeed(reopened_gate);
    assert!(reopened.index_exists("old").await);
    assert!(!reopened.index_exists("new").await);
    assert!(
        !reopened
            .lookup_by_index("old", &[InnerValue::Str("busy@x.com".into())])
            .await
            .unwrap()
            .is_empty(),
        "reopen must preserve the old index postings"
    );
    reopened
        .rename_index("old", "new", Some(op_id))
        .await
        .unwrap();
    assert!(!reopened.index_exists("old").await);
    assert!(reopened.index_exists("new").await);
    let retried = ddl_op_log::read_op_status(&info, &op_id)
        .await
        .unwrap()
        .expect("same-id retry writes its final status");
    assert!(matches!(retried.state, DdlOpState::Succeeded { .. }));
}

#[tokio::test]
async fn p997_regular_live_rename_crash_at_mid_hook() {
    let (data_store, info_store) = make_stores();
    let mgr = TableManager::create(
        "people".into(),
        Arc::clone(&data_store),
        Arc::clone(&info_store),
    )
    .await
    .unwrap();
    let email_field = key_id(&mgr, "email").await;
    mgr.insert(&record_with_str(email_field, "a@b.com"))
        .await
        .unwrap();
    mgr.interner.persist().await.unwrap();
    mgr.create_index("by_email", &["email"]).await.unwrap();

    // Install the mid-rename pause hook.
    let hook = Arc::new(BackfillPauseHook::new());
    mgr.index_manager_ref()
        .set_rename_mid_pause_hook(Some(Arc::clone(&hook)));

    // Start rename — it will park at the hook (tombstone written, new created,
    // old NOT yet dropped).
    let mgr_c = mgr.clone();
    tokio::select! {
        _ = mgr_c.rename_index("by_email", "by_email_new", None) => {
            panic!("rename completed before mid-pause hook fired");
        }
        _ = hook.wait_until_parked() => {
            // Parked: mid-rename.
        }
    }

    // Simulate crash: drop the manager (cancels the rename future).
    drop(mgr_c);
    drop(mgr);

    // Reopen — recovery MUST finish the rename.
    let new_mgr = TableManager::create("people".into(), data_store, Arc::clone(&info_store))
        .await
        .unwrap();

    assert!(
        !new_mgr.index_exists("by_email").await,
        "old index must be gone after recovery"
    );
    assert!(
        new_mgr.index_exists("by_email_new").await,
        "new index must exist after recovery"
    );

    let results = new_mgr
        .lookup_by_index("by_email_new", &[InnerValue::Str("a@b.com".into())])
        .await
        .unwrap();
    assert!(
        !results.is_empty(),
        "postings must be resolvable under new name after live crash recovery"
    );

    assert!(
        load_regular_rename_tombstone(&info_store).await.is_empty(),
        "tombstone cleared after live crash recovery"
    );
}

#[tokio::test]
async fn p997_unique_live_rename_crash_at_mid_hook() {
    let (data_store, info_store) = make_stores();
    let mgr = TableManager::create(
        "people".into(),
        Arc::clone(&data_store),
        Arc::clone(&info_store),
    )
    .await
    .unwrap();
    let email_field = key_id(&mgr, "email").await;
    mgr.insert(&record_with_str(email_field, "unique@x.com"))
        .await
        .unwrap();
    mgr.interner.persist().await.unwrap();
    mgr.create_unique_index("uniq_email", &["email"])
        .await
        .unwrap();

    // Install the mid-rename pause hook.
    let hook = Arc::new(BackfillPauseHook::new());
    mgr.index_manager_ref()
        .set_rename_mid_pause_hook(Some(Arc::clone(&hook)));

    // Start rename — it will park at the hook (tombstone written, old dropped,
    // new NOT yet created — the SEVERE crash window).
    let mgr_c = mgr.clone();
    tokio::select! {
        _ = mgr_c.rename_index("uniq_email", "uniq_email_new", None) => {
            panic!("rename completed before mid-pause hook fired");
        }
        _ = hook.wait_until_parked() => {
            // Parked: mid-rename (SEVERE window: neither index exists).
        }
    }

    // Simulate crash.
    drop(mgr_c);
    drop(mgr);

    // Reopen — recovery MUST rebuild the unique constraint from the tombstone.
    let new_mgr = TableManager::create("people".into(), data_store, Arc::clone(&info_store))
        .await
        .unwrap();

    assert!(
        !new_mgr.unique_index_exists("uniq_email").await,
        "old unique index must be gone"
    );
    assert!(
        new_mgr.unique_index_exists("uniq_email_new").await,
        "new unique index must be REBUILT after SEVERE crash"
    );

    // Uniqueness must be enforced.
    let email_field = key_id(&new_mgr, "email").await;
    let dup = new_mgr
        .insert(&record_with_str(email_field, "unique@x.com"))
        .await;
    assert!(
        dup.is_err(),
        "duplicate must be rejected — unique constraint was rebuilt by recovery"
    );

    assert!(
        load_unique_rename_tombstone(&info_store).await.is_empty(),
        "tombstone cleared after SEVERE crash recovery"
    );
}

// ============================================================================
// Regression smoke: normal (no-crash) rename still works
// ============================================================================

#[tokio::test]
async fn p997_regular_rename_no_crash_regression() {
    let (data_store, info_store) = make_stores();
    let mgr = TableManager::create(
        "people".into(),
        Arc::clone(&data_store),
        Arc::clone(&info_store),
    )
    .await
    .unwrap();
    let email_field = key_id(&mgr, "email").await;
    let rid = mgr
        .insert(&record_with_str(email_field, "a@b.com"))
        .await
        .unwrap();
    mgr.interner.persist().await.unwrap();
    mgr.create_index("by_email", &["email"]).await.unwrap();

    // Normal rename — no crash.
    mgr.rename_index("by_email", "by_email_new", None)
        .await
        .unwrap();

    assert!(!mgr.index_exists("by_email").await);
    assert!(mgr.index_exists("by_email_new").await);

    let results = mgr
        .lookup_by_index("by_email_new", &[InnerValue::Str("a@b.com".into())])
        .await
        .unwrap();
    assert!(results.contains(&rid), "record must survive normal rename");

    // Tombstone must be cleared after a successful rename.
    assert!(
        load_regular_rename_tombstone(&info_store).await.is_empty(),
        "tombstone must be cleared after successful rename"
    );
}

#[tokio::test]
async fn p997_unique_rename_no_crash_regression() {
    let (data_store, info_store) = make_stores();
    let mgr = TableManager::create(
        "people".into(),
        Arc::clone(&data_store),
        Arc::clone(&info_store),
    )
    .await
    .unwrap();
    let email_field = key_id(&mgr, "email").await;
    let rid = mgr
        .insert(&record_with_str(email_field, "unique@x.com"))
        .await
        .unwrap();
    mgr.interner.persist().await.unwrap();
    mgr.create_unique_index("uniq_email", &["email"])
        .await
        .unwrap();

    // Normal rename — no crash.
    mgr.rename_index("uniq_email", "uniq_email_new", None)
        .await
        .unwrap();

    assert!(!mgr.unique_index_exists("uniq_email").await);
    assert!(mgr.unique_index_exists("uniq_email_new").await);

    let new_id = key_id(&mgr, "uniq_email_new").await;
    let owner = mgr
        .index_manager_ref()
        .lookup_by_unique_index(new_id, &[InnerValue::Str("unique@x.com".into())])
        .await
        .unwrap();
    assert_eq!(owner, Some(rid), "unique record must survive rename");

    // Uniqueness must be enforced.
    let dup = mgr
        .insert(&record_with_str(email_field, "unique@x.com"))
        .await;
    assert!(dup.is_err(), "duplicate must be rejected after rename");

    // Tombstone must be cleared.
    assert!(
        load_unique_rename_tombstone(&info_store).await.is_empty(),
        "tombstone must be cleared after successful rename"
    );
}
