use std::sync::Arc;

use bytes::Bytes;
use shamir_storage::storage_in_memory::InMemoryRepo;
use shamir_storage::types::RecordKey;

use crate::meta::MetaKey;
use crate::repo::instance::support::metrics::index_metrics_snapshot;
use crate::repo::{BoxRepo, RepoInstance};
use crate::table::TableConfig;

/// One table whose durable count cannot be read costs only its own rows.
#[tokio::test]
async fn an_unreadable_table_does_not_hide_the_others() {
    let repo = RepoInstance::new(
        "unreadable_table".into(),
        BoxRepo::InMemory(Arc::new(InMemoryRepo::new())),
        vec![TableConfig::new("broken"), TableConfig::new("sound")],
    );
    let sound = repo.get_table("sound").await.unwrap();
    sound.create_index("sound_idx", &["k"]).await.unwrap();
    let broken = repo.get_table("broken").await.unwrap();
    // An empty record has no header, so it never decodes as a count.
    broken
        .info_store_for_test()
        .set(
            RecordKey::from_slice(MetaKey::Count.as_record_id().as_bytes()),
            Bytes::new(),
        )
        .await
        .unwrap();
    assert!(
        broken.counter().get().await.is_err(),
        "the count is unreadable"
    );

    let snapshot = index_metrics_snapshot(&repo).await.expect("snapshot");
    let rows: Vec<_> = snapshot
        .entries
        .iter()
        .map(|row| (row.table.as_str(), row.index.as_str()))
        .collect();
    assert_eq!(rows, [("sound", "sound_idx")]);
    assert_eq!(snapshot.tables_known, 2);
    assert_eq!(snapshot.tables_skipped, 1);
    assert!(!snapshot.tables_truncated, "nothing was folded");
}
