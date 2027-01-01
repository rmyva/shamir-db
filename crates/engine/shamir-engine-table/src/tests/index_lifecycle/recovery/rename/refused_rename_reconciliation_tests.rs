use super::refused_rename_support::Stores;
use async_trait::async_trait;
use bytes::Bytes;
use futures::Stream;
use shamir_index::base_index::backfill_pause_hook::BackfillPauseHook;
use shamir_index::base_index::ddl_op_log;
use shamir_query_types::read::{DdlOpKind, DdlOpState, DdlOpStatus};
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{RecordKey, Store};
use shamir_types::core::sorted_index_layout::sorted_prefix;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;
use std::io::{Error as IoError, ErrorKind};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Make the sorted RENAME fail after its durable tombstone, definition swap,
/// and InProgress status. The actual call writes Failed; reopening replays the
/// tombstone and promotes that Failed status from the recovered catalogue.
#[tokio::test]
async fn actual_sorted_failed_rename_promotes_after_recovery_finishes_tombstone() {
    let inner: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let faulty = Arc::new(FailableScanStore {
        inner,
        failing_prefix: Arc::new(std::sync::Mutex::new(Bytes::new())),
        armed: AtomicBool::new(false),
    });
    let info: Arc<dyn Store> = faulty.clone();
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let table = crate::TableManager::create("t".into(), Arc::clone(&data), Arc::clone(&info))
        .await
        .unwrap();
    let interner = table.interner().get().await.unwrap();
    let mut row = new_map();
    row.insert(
        interner.touch_ind("n").unwrap().into_key(),
        InnerValue::Int(1),
    );
    table.insert(&InnerValue::Map(row)).await.unwrap();
    table.create_sorted_index("old", &["n"]).await.unwrap();
    let old_id = table
        .interner()
        .get()
        .await
        .unwrap()
        .get_ind("old")
        .expect("created sorted index name is interned")
        .id();
    let posting_prefix = Bytes::copy_from_slice(&sorted_prefix(old_id));
    *faulty.failing_prefix.lock().unwrap() = posting_prefix;
    let op_id = RecordId::new();
    let hook = Arc::new(BackfillPauseHook::new());
    table
        .sorted_indexes_for_test()
        .set_rename_rekey_pause_hook(Some(Arc::clone(&hook)));
    let task_table = table.clone();
    let mut rename =
        tokio::spawn(async move { task_table.rename_index("old", "new", Some(op_id)).await });
    tokio::select! {
        result = &mut rename => panic!("sorted rename completed before the rekey pause: {result:?}"),
        _ = hook.wait_until_parked() => {}
    }
    assert!(matches!(
        ddl_op_log::read_op_status(&info, &op_id)
            .await
            .unwrap()
            .map(|row| row.state),
        Some(DdlOpState::InProgress)
    ));
    faulty.armed.store(true, Ordering::Release);
    hook.release();
    assert!(rename.await.unwrap().is_err());
    assert!(matches!(
        ddl_op_log::read_op_status(&info, &op_id)
            .await
            .unwrap()
            .map(|row| row.state),
        Some(DdlOpState::Failed { .. })
    ));
    drop(table);

    let reopened = crate::TableManager::create("t".into(), Arc::clone(&data), Arc::clone(&info))
        .await
        .unwrap();
    assert!(!reopened.sorted_index_exists("old").await);
    assert!(reopened.sorted_index_exists("new").await);
    assert!(matches!(
        ddl_op_log::read_op_status(&info, &op_id)
            .await
            .unwrap()
            .map(|row| row.state),
        Some(DdlOpState::SucceededViaCrashRecovery { .. })
    ));
}

struct FailableScanStore {
    inner: Arc<dyn Store>,
    failing_prefix: Arc<std::sync::Mutex<Bytes>>,
    armed: AtomicBool,
}

type TestStream = Pin<Box<dyn Stream<Item = Result<Vec<(RecordKey, Bytes)>, DbError>> + Send>>;

#[async_trait]
impl Store for FailableScanStore {
    async fn insert(&self, value: Bytes) -> DbResult<RecordKey> {
        self.inner.insert(value).await
    }
    async fn set(&self, key: RecordKey, value: Bytes) -> DbResult<bool> {
        self.inner.set(key, value).await
    }
    async fn get(&self, key: RecordKey) -> DbResult<Bytes> {
        self.inner.get(key).await
    }
    async fn remove(&self, key: RecordKey) -> DbResult<bool> {
        self.inner.remove(key).await
    }
    fn iter_stream(&self, size: usize) -> TestStream {
        self.inner.iter_stream(size)
    }
    fn scan_prefix_stream(&self, prefix: Bytes, size: usize) -> TestStream {
        let failing_prefix = Arc::clone(&self.failing_prefix);
        let current = failing_prefix.lock().unwrap();
        let matched = prefix == *current;
        drop(current);
        if matched && self.armed.swap(false, Ordering::AcqRel) {
            return Box::pin(futures::stream::once(async {
                Err(DbError::Io(IoError::new(
                    ErrorKind::PermissionDenied,
                    "injected rename rekey scan failure",
                )))
            }));
        }
        self.inner.scan_prefix_stream(prefix, size)
    }
}

/// Unknown and CREATE statuses are intentionally outside DROP/RENAME recovery.
#[tokio::test]
async fn create_status_is_not_finished_by_drop_rename_reconciliation() {
    let stores = Stores::new();
    let (table, _gate) = stores.open().await;
    let permit = table.write_domain.admit().await.unwrap();
    let id = RecordId::new();
    table
        .write_ddl_op_status_admitted(
            &DdlOpStatus {
                op_id: id,
                kind: DdlOpKind::CreateHashIndex {
                    index_name: "still-building".into(),
                    table_name: "t".into(),
                },
                state: DdlOpState::InProgress,
            },
            &permit,
        )
        .await
        .unwrap();
    drop(permit);
    drop(table);
    let (_reopened, _gate) = stores.open().await;
    assert_eq!(stores.state(id).await, Some(DdlOpState::InProgress));
}
