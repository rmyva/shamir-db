//! Fault injection guards scan and interner error propagation, plus orphaned
//! known-operation and unknown-operation status reconciliation.

use async_trait::async_trait;
use bytes::Bytes;
use futures::Stream;
use shamir_index::base_index::ddl_op_log;
use shamir_query_types::read::{DdlOpKind, DdlOpState, DdlOpStatus};
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{RecordKey, Store};
use shamir_types::types::record_id::RecordId;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::TableManager;

type TestStream = Pin<Box<dyn Stream<Item = DbResult<Vec<(RecordKey, Bytes)>>> + Send>>;

struct FailingPrefixStore {
    inner: Arc<dyn Store>,
    fail_prefix: Bytes,
    armed: AtomicBool,
}

impl FailingPrefixStore {
    fn new(inner: Arc<dyn Store>, fail_prefix: &[u8]) -> Self {
        Self {
            inner,
            fail_prefix: Bytes::copy_from_slice(fail_prefix),
            armed: AtomicBool::new(false),
        }
    }

    fn arm(&self) {
        self.armed.store(true, Ordering::SeqCst);
    }
}

#[async_trait]
impl Store for FailingPrefixStore {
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

    fn iter_stream(&self, batch_size: usize) -> TestStream {
        self.inner.iter_stream(batch_size)
    }

    fn scan_prefix_stream(&self, prefix: Bytes, batch_size: usize) -> TestStream {
        if prefix == self.fail_prefix && self.armed.swap(false, Ordering::SeqCst) {
            return Box::pin(futures::stream::once(async {
                Err(DbError::Storage(
                    "injected reconciliation scan failure".into(),
                ))
            }));
        }
        self.inner.scan_prefix_stream(prefix, batch_size)
    }

    async fn set_many(&self, items: Vec<(RecordKey, Bytes)>) -> DbResult<Vec<bool>> {
        self.inner.set_many(items).await
    }

    async fn remove_many(&self, keys: Vec<RecordKey>) -> DbResult<Vec<bool>> {
        self.inner.remove_many(keys).await
    }
}

async fn manager_with_fault_store(
    prefix: &[u8],
) -> (TableManager, Arc<FailingPrefixStore>, Arc<dyn Store>) {
    let base: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let faulty = Arc::new(FailingPrefixStore::new(Arc::clone(&base), prefix));
    let wrapped: Arc<dyn Store> = faulty.clone();
    let manager = TableManager::create(
        "reconcile_test".into(),
        Arc::new(InMemoryStore::new()),
        wrapped,
    )
    .await
    .expect("table setup succeeds before arming the fault");
    (manager, faulty, base)
}

async fn write_status(store: &Arc<dyn Store>, status: DdlOpStatus) {
    ddl_op_log::write_op_status(store, &status)
        .await
        .expect("seed status write succeeds");
}

fn in_progress_drop(op_id: RecordId) -> DdlOpStatus {
    DdlOpStatus {
        op_id,
        kind: DdlOpKind::DropHashIndex {
            index_name: "orphaned_index".into(),
        },
        state: DdlOpState::InProgress,
    }
}

async fn read_status(store: &Arc<dyn Store>, op_id: &RecordId) -> DdlOpStatus {
    ddl_op_log::read_op_status(store, op_id)
        .await
        .expect("status read succeeds")
        .expect("status remains present")
}

#[tokio::test]
async fn reconciliation_propagates_status_scan_failure_without_terminal_status() {
    let (manager, faulty, store) = manager_with_fault_store(b"ddl_op:").await;
    let op_id = RecordId::new();
    write_status(&store, in_progress_drop(op_id)).await;

    faulty.arm();
    let error = manager
        .reconcile_orphan_ddl_statuses()
        .await
        .expect_err("status scan errors must fail reconciliation");

    assert!(matches!(error, DbError::Storage(_)));
    assert!(matches!(
        read_status(&store, &op_id).await.state,
        DdlOpState::InProgress
    ));
}

#[tokio::test]
async fn reconciliation_propagates_real_interner_hydration_failure() {
    // InternerManager is lazy: create and seed the DDL status first, then
    // fault its actual persisted-dictionary hydration scan.
    let (manager, faulty, store) = manager_with_fault_store(b"\0\0\0\0i.d").await;
    let op_id = RecordId::new();
    write_status(&store, in_progress_drop(op_id)).await;
    assert!(manager.interner().interner_cell().get().is_none());

    faulty.arm();
    let error = manager
        .reconcile_orphan_ddl_statuses()
        .await
        .expect_err("interner hydration errors must fail reconciliation");

    assert!(matches!(error, DbError::Storage(_)));
    assert!(manager.interner().interner_cell().get().is_none());
    assert!(matches!(
        read_status(&store, &op_id).await.state,
        DdlOpState::InProgress
    ));
}

#[tokio::test]
async fn reconciliation_fails_known_drop_with_missing_interned_name() {
    let (manager, _, store) = manager_with_fault_store(b"unused").await;
    let op_id = RecordId::new();
    let status = in_progress_drop(op_id);
    write_status(&store, status.clone()).await;

    manager
        .reconcile_orphan_ddl_statuses()
        .await
        .expect("missing interned name is a terminal failed operation, not an open error");

    let actual = read_status(&store, &op_id).await;
    assert_eq!(actual.op_id, op_id);
    assert_eq!(actual.kind, status.kind);
    assert!(matches!(actual.state, DdlOpState::Failed { .. }));
}

#[tokio::test]
async fn reconciliation_fails_known_rename_with_missing_interned_names() {
    let (manager, _, store) = manager_with_fault_store(b"unused").await;
    let op_id = RecordId::new();
    let status = DdlOpStatus {
        op_id,
        kind: DdlOpKind::RenameIndex2 {
            old_name: "missing_old_index".into(),
            new_name: "missing_new_index".into(),
        },
        state: DdlOpState::InProgress,
    };
    write_status(&store, status.clone()).await;

    manager
        .reconcile_orphan_ddl_statuses()
        .await
        .expect("missing interned names should fail the orphaned rename");

    let actual = read_status(&store, &op_id).await;
    assert_eq!(actual.op_id, op_id);
    assert_eq!(actual.kind, status.kind);
    assert!(matches!(actual.state, DdlOpState::Failed { .. }));
}

#[tokio::test]
async fn reconciliation_leaves_unknown_operation_kind_untouched() {
    let (manager, _, store) = manager_with_fault_store(b"unused").await;
    let op_id = RecordId::new();
    let status = DdlOpStatus {
        op_id,
        kind: DdlOpKind::Other,
        state: DdlOpState::InProgress,
    };
    write_status(&store, status.clone()).await;

    manager
        .reconcile_orphan_ddl_statuses()
        .await
        .expect("unknown operation kinds remain outside reconciliation");

    let actual = read_status(&store, &op_id).await;
    assert_eq!(actual.op_id, op_id);
    assert_eq!(actual.kind, status.kind);
    assert!(matches!(actual.state, DdlOpState::InProgress));
}
