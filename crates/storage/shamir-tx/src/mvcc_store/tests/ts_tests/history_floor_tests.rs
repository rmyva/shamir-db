use std::sync::Arc;

use bytes::Bytes;
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{RecordKey, Store};

use crate::mvcc_store::{MvccStore, Retention};
use crate::repo_tx_gate::RepoTxGate;

async fn write(mvcc: &MvccStore, value: &'static str) -> u64 {
    mvcc.set_versioned(
        RecordKey::from_slice(b"k"),
        Bytes::from_static(value.as_bytes()),
    )
    .await
    .unwrap()
}

fn keep(max_count: Option<u64>, max_age_secs: Option<u64>) -> Retention {
    Retention {
        max_age_secs,
        max_count,
        min_count: None,
    }
}

fn store_over(history: Arc<dyn Store>, max_count: u64) -> (Arc<RepoTxGate>, MvccStore) {
    let gate = Arc::new(RepoTxGate::fresh());
    let mvcc = MvccStore::new(history, Arc::clone(&gate));
    mvcc.set_retention(keep(Some(max_count), None)).unwrap();
    (gate, mvcc)
}

/// Old code counted the current version too and kept no old one here.
#[tokio::test]
async fn max_count_counts_old_versions_only() {
    let (_, mvcc) = store_over(Arc::new(InMemoryStore::new()), 1);
    write(&mvcc, "v1").await;
    write(&mvcc, "v2").await;
    assert_eq!(mvcc.history_of(b"k").await.unwrap().len(), 2);
    write(&mvcc, "v3").await;
    assert_eq!(mvcc.history_of(b"k").await.unwrap().len(), 2);
}

/// Old code served a missing row below the removed versions. The floor is
/// stored, so a new instance over the same data refuses too.
#[tokio::test]
async fn a_read_below_the_floor_is_refused_also_after_a_restart() {
    let history: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let (_, mvcc) = store_over(Arc::clone(&history), 1);
    let v1 = write(&mvcc, "v1").await;
    assert_eq!(mvcc.history_floor().await.unwrap(), 0);
    let v2 = write(&mvcc, "v2").await;
    write(&mvcc, "v3").await;

    let reopened = store_over(history, 1).1;
    for store in [&mvcc, &reopened] {
        assert_eq!(store.history_floor().await.unwrap(), v2);
        assert!(matches!(
            store.pin_as_of(v1).await,
            Err(DbError::AsOfBelowHistoryFloor { requested, floor })
                if requested == v1 && floor == v2
        ));
        assert!(
            store.pin_as_of(v2).await.is_ok(),
            "the floor itself is kept"
        );
    }
}

#[tokio::test]
async fn a_snapshot_version_below_the_floor_is_not_refused() {
    let (gate, mvcc) = store_over(Arc::new(InMemoryStore::new()), 1);
    let v1 = write(&mvcc, "v1").await;
    write(&mvcc, "v2").await;
    write(&mvcc, "v3").await;

    let snapshot = gate.open_snapshot_at(v1).await;
    assert!(mvcc.pin_as_of(v1).await.is_ok());
    drop(snapshot);
    assert!(mvcc.pin_as_of(v1).await.is_err());
}

/// Old code removed the version a pinned read had chosen.
#[tokio::test]
async fn a_pinned_read_keeps_its_version() {
    let (_, mvcc) = store_over(Arc::new(InMemoryStore::new()), 1);
    let v1 = write(&mvcc, "v1").await;
    let pin = mvcc.pin_as_of(v1).await.unwrap();
    write(&mvcc, "v2").await;
    write(&mvcc, "v3").await;
    assert_eq!(
        mvcc.get_at(b"k", v1).await.unwrap(),
        Some(Bytes::from_static(b"v1"))
    );
    drop(pin);
}

/// Old code measured the age from the write of the version, so a value replaced
/// a moment ago went at once.
#[tokio::test]
async fn age_counts_from_the_replacement() {
    let (_, mvcc) = store_over(Arc::new(InMemoryStore::new()), 0);
    mvcc.set_retention(keep(None, Some(60))).unwrap();
    mvcc.set_test_now(1);
    write(&mvcc, "v1").await;
    mvcc.set_test_now(100_000);
    write(&mvcc, "v2").await;
    write(&mvcc, "v3").await;
    assert_eq!(mvcc.history_of(b"k").await.unwrap().len(), 3);
    assert_eq!(
        mvcc.purge_below_ts(100_000).await.unwrap(),
        0,
        "at the limit"
    );
    assert_eq!(mvcc.purge_below_ts(100_001).await.unwrap(), 1, "one above");
}
