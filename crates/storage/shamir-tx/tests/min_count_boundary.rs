use bytes::Bytes;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::RecordKey;
use shamir_tx::{MvccStore, RepoTxGate, Retention};
use std::sync::Arc;

fn store() -> MvccStore {
    MvccStore::new(
        Arc::new(InMemoryStore::new()),
        Arc::new(RepoTxGate::fresh()),
    )
}

#[tokio::test]
async fn min_count_equal_to_max_count_keeps_exact_boundary() {
    let mvcc = store();
    mvcc.set_retention(Retention {
        max_age_secs: None,
        max_count: Some(3),
        min_count: Some(3),
    })
    .unwrap();

    let key = Bytes::from("min_count_equal_boundary");
    let mut versions = Vec::new();
    for value in ["v1", "v2", "v3", "v4", "v5", "v6"] {
        versions.push(
            mvcc.set_versioned(RecordKey::from(key.clone()), Bytes::from(value))
                .await
                .unwrap(),
        );
    }

    for version in &versions[..2] {
        assert!(mvcc.get_at(&key, *version).await.unwrap().is_none());
    }
    for version in &versions[2..] {
        assert!(mvcc.get_at(&key, *version).await.unwrap().is_some());
    }
}

#[tokio::test]
async fn expired_versions_beyond_min_count_are_reclaimed() {
    let mvcc = store();
    mvcc.set_retention(Retention {
        max_age_secs: Some(1),
        max_count: Some(1),
        min_count: Some(1),
    })
    .unwrap();

    let key = Bytes::from("min_count_expired_neighbor");
    let mut versions = Vec::new();
    mvcc.set_test_now(1);
    for value in ["v1", "v2", "v3", "v4"] {
        versions.push(
            mvcc.set_versioned(RecordKey::from(key.clone()), Bytes::from(value))
                .await
                .unwrap(),
        );
    }
    mvcc.set_test_now(10_000);
    versions.push(
        mvcc.set_versioned(RecordKey::from(key.clone()), Bytes::from("v5"))
            .await
            .unwrap(),
    );

    assert!(mvcc.get_at(&key, versions[2]).await.unwrap().is_none());
    assert!(mvcc.get_at(&key, versions[3]).await.unwrap().is_some());
    assert!(mvcc.get_at(&key, versions[4]).await.unwrap().is_some());
}
