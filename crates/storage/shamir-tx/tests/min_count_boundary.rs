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

/// The min_count floor must protect aged history from the age cap:
/// with `max_count = None`, an expired successor chain still keeps exactly
/// `min_count` versions. All versions are written at a frozen clock, every
/// successor is aged past the age window, and the public policy vacuum
/// (`vacuum_superseded`) runs without any further write — so the newest
/// aged version survives only when the floor is set.
#[tokio::test]
async fn vacuum_superseded_respects_min_count_age_floor() {
    for min_count in [None, Some(1)] {
        let mvcc = store();
        mvcc.set_retention(Retention {
            max_age_secs: Some(1),
            max_count: None,
            min_count,
        })
        .unwrap();

        let key = Bytes::from("min_count_age_floor");
        let mut versions = Vec::new();
        mvcc.set_test_now(1);
        for value in ["v1", "v2", "v3", "v4"] {
            versions.push(
                mvcc.set_versioned(RecordKey::from(key.clone()), Bytes::from(value))
                    .await
                    .unwrap(),
            );
        }
        // Age every successor past the age window, then run the public
        // policy-driven vacuum over the key (no additional write: v4 stays
        // current, and v3 is protected by the floor alone).
        mvcc.set_test_now(10_000);
        mvcc.vacuum_superseded(RecordKey::from(key.clone()))
            .await
            .unwrap();

        // v4 is the current version and is always kept; v1 and v2 are aged
        // out beyond the floor; v3 follows the floor exactly.
        for (version, value) in versions.iter().zip(["v1", "v2", "v3", "v4"]) {
            let expected =
                if (*version == versions[2] && min_count == Some(1)) || *version == versions[3] {
                    Some(value.as_bytes())
                } else {
                    None
                };
            assert_eq!(
                mvcc.get_at(&key, *version).await.unwrap().as_deref(),
                expected,
                "v{index} survival must match the min_count floor exactly",
                index = value.trim_start_matches('v'),
            );
        }
    }
}
