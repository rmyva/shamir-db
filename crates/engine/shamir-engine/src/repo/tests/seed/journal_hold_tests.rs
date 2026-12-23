//! A pull racing the retention pass that certifies its history away.

use std::sync::Arc;

use shamir_storage::storage_in_memory::InMemoryRepo;
use shamir_tx::IsolationLevel;
use shamir_types::types::value::InnerValue;

use crate::repo::instance::repo_instance::RepoInstance;
use crate::repo::repo_types::BoxRepo;
use crate::repo::{SeedFollower, SeedHold};
use crate::table::TableConfig;

#[tokio::test]
async fn no_hold_is_taken_for_versions_certified_away_while_the_pull_waited() {
    let repo = RepoInstance::new(
        "holds".into(),
        BoxRepo::InMemory(Arc::new(InMemoryRepo::new())),
        vec![TableConfig::new("t")],
    );
    let table = repo.get_table("t").await.unwrap();
    for index in 0..3 {
        let (mut tx, _guard) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
        let row = InnerValue::Str(format!("row-{index}"));
        table.insert_tx(&row, Some(&mut tx)).await.unwrap();
        repo.commit_tx(tx).await.unwrap();
    }
    let info = repo.tx_info_store().await.unwrap();
    let feed = repo.changefeed().await.unwrap().feed;
    let follower = SeedFollower {
        user_id: [1; 16],
        user: "replicator".to_owned(),
        follower_id: "ab".to_owned(),
        node_id: String::new(),
    };

    // Retention holds the hold mutex while it certifies a gap.
    let retention = repo.core.durability_handle().seed_hold_mutex.lock().await;
    let puller = repo.clone();
    let pull = tokio::spawn(async move { puller.track_journal_hold(&follower, None, 1).await });
    // Let the pull run up to the mutex.
    for _ in 0..32 {
        tokio::task::yield_now().await;
    }
    feed.record_recovery_gap(1, 2).await.unwrap();
    drop(retention);
    pull.await.unwrap().unwrap();

    assert_eq!(SeedHold::list(&info).await.unwrap(), []);
}
