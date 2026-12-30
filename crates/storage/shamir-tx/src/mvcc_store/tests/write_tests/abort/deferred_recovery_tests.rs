use bytes::Bytes;
use shamir_storage::storage_fjall::FjallRepo;
use shamir_storage::types::{RecordKey, Repo};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::mvcc_store::MvccStore;
use crate::repo_tx_gate::RepoTxGate;
use crate::version_codec::encode_version_key;

#[derive(Clone, Copy)]
enum DeferredWrite {
    Set,
    Delete,
    Insert,
}

static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

async fn recover_dropped_deferred_write(write: DeferredWrite) {
    let dir = std::env::temp_dir().join(format!(
        "shamir-tx-deferred-recovery-{}-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
        NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed),
    ));
    std::fs::create_dir(&dir).unwrap();
    let dir_guard = TempDir(dir.clone());
    let repo = FjallRepo::new(&dir).unwrap();
    let history = repo.store_get("history").await.unwrap();
    let old_gate = Arc::new(RepoTxGate::fresh());
    let old_mvcc = MvccStore::new(Arc::clone(&history), Arc::clone(&old_gate));
    let key = RecordKey::from(Bytes::from_static(b"deferred-key"));

    let base_version = match write {
        DeferredWrite::Set | DeferredWrite::Delete => old_mvcc
            .set_versioned(key.clone(), Bytes::from_static(b"before"))
            .await
            .unwrap(),
        DeferredWrite::Insert => 0,
    };
    let (version, expected) = match write {
        DeferredWrite::Set => {
            let value = Bytes::from_static(b"after");
            let deferred = old_mvcc
                .set_versioned_deferred(key.clone(), value.clone())
                .await
                .unwrap();
            let version = deferred.version();
            drop(deferred);
            (version, Some(value))
        }
        DeferredWrite::Delete => {
            let deferred = old_mvcc
                .delete_versioned_deferred(key.clone())
                .await
                .unwrap();
            let version = deferred.version();
            drop(deferred);
            (version, None)
        }
        DeferredWrite::Insert => {
            let value = Bytes::from_static(b"inserted");
            let deferred = old_mvcc
                .set_versioned_many_append_only_deferred(vec![(key.clone(), value.clone())])
                .await
                .unwrap();
            let version = deferred.max_version();
            drop(deferred);
            (version, Some(value))
        }
    };

    assert_eq!(version, base_version + 1);
    assert!(old_gate.requires_reopen());
    assert_eq!(old_gate.last_committed(), base_version);
    assert_eq!(old_gate.durable_watermark(), base_version);
    assert!(old_gate.orphaned_post_wal_versions().is_empty());
    assert!(old_gate.unresolved_wal_versions().is_empty());
    assert_eq!(
        history
            .get(encode_version_key(&key, version).into())
            .await
            .unwrap(),
        expected.clone().unwrap_or_default(),
        "the deferred row must already be durable before publication"
    );
    history.flush().await.unwrap();

    drop(old_mvcc);
    drop(history);
    drop(repo);

    // Reopen the same durable history. The cold point read is the normal MVCC
    // history bootstrap: it discovers the latest persisted version and seeds
    // the empty cell from history, without a WAL replay or explicit settling.
    let reopened_repo = FjallRepo::new(&dir).unwrap();
    let reopened_history = reopened_repo.store_get("history").await.unwrap();
    let history_view = MvccStore::new(Arc::clone(&reopened_history), Arc::new(RepoTxGate::fresh()));
    assert_eq!(
        history_view.get_current(key.clone()).await.unwrap(),
        expected
    );
    let recovered_version = history_view.version_of(key.as_slice());
    assert_eq!(recovered_version, version);

    // Seed a fresh gate from the version discovered by the history bootstrap,
    // as startup does from its durable recovery floor.
    let recovery_gate = Arc::new(RepoTxGate::new(recovered_version, 1));
    let recovered = MvccStore::new(Arc::clone(&reopened_history), Arc::clone(&recovery_gate));
    assert_eq!(recovery_gate.last_committed(), version);
    assert_eq!(recovery_gate.durable_watermark(), version);
    assert_eq!(recovered.get_current(key).await.unwrap(), expected);

    let next = recovered
        .set_versioned(
            RecordKey::from(Bytes::from_static(b"after-reopen")),
            Bytes::from_static(b"next"),
        )
        .await
        .unwrap();
    assert_eq!(next, version + 1);
    assert_eq!(recovery_gate.last_committed(), next);
    assert_eq!(recovery_gate.durable_watermark(), next);
    assert!(recovery_gate.orphaned_post_wal_versions().is_empty());
    assert_eq!(recovery_gate.orphan_max(), 0);
    assert!(recovery_gate.unresolved_wal_versions().is_empty());
    assert!(!recovery_gate.requires_reopen());
    drop(recovered);
    drop(history_view);
    drop(reopened_history);
    drop(reopened_repo);
    drop(dir_guard);
}

struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn dropped_deferred_set_is_recovered_after_durable_reopen() {
    recover_dropped_deferred_write(DeferredWrite::Set).await;
}

#[tokio::test]
async fn dropped_deferred_delete_is_recovered_after_durable_reopen() {
    recover_dropped_deferred_write(DeferredWrite::Delete).await;
}

#[tokio::test]
async fn dropped_deferred_single_insert_is_recovered_after_durable_reopen() {
    recover_dropped_deferred_write(DeferredWrite::Insert).await;
}
