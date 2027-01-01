use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::index2_backfill_hook::BackfillPauseHook as Index2BackfillPauseHook;
use async_trait::async_trait;
use bytes::Bytes;
use futures::{Stream, StreamExt};
use shamir_engine_repo::RepoWriteDomain;
use shamir_index::base_index::backfill_pause_hook::BackfillPauseHook;
use shamir_index::base_index::ddl_op_log;
use shamir_query_types::admin::types::CreateIndexOp;
use shamir_query_types::read::{DdlOpKind, DdlOpState, FieldId, IdPath};
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{RecordKey, Store};
use shamir_tunables::store_defaults::MAINT_SCAN_BATCH;
use shamir_tx::mvcc_store::newest_versions_above;
use shamir_tx::{MvccStore, RepoTxGate, Retention};
use shamir_types::core::interner::TouchInd;
use shamir_types::types::record_id::RecordId;

use crate::TableManager;

type SnapshotImage = Vec<(RecordKey, Bytes)>;
type SnapshotImages = Vec<SnapshotImage>;
type SnapshotStore = Arc<std::sync::Mutex<SnapshotImages>>;

#[derive(Clone, Copy, Debug)]
pub(super) enum Family {
    Regular,
    Unique,
    Sorted,
    Index2,
}

impl Family {
    pub(super) async fn create(self, table: &TableManager, name: &str) {
        let result = match self {
            Self::Regular => table.create_index(name, &["n"]).await,
            Self::Unique => table.create_unique_index(name, &["n"]).await,
            Self::Sorted => table.create_sorted_index(name, &["n"]).await,
            Self::Index2 => {
                let interner = table.interner().get().await.unwrap();
                let field = match interner.touch_ind("name").unwrap() {
                    TouchInd::Exists(key) | TouchInd::New(key) => key.id(),
                };
                table
                    .create_index_v2(&functional_lower_op(name, "t", field))
                    .await
            }
        };
        result.unwrap();
    }

    pub(super) async fn exists(self, table: &TableManager, name: &str) -> bool {
        match self {
            Self::Regular => table.index_exists(name).await,
            Self::Unique => table.unique_index_exists(name).await,
            Self::Sorted => table.sorted_index_exists(name).await,
            Self::Index2 => table.index2_exists(name).await,
        }
    }

    pub(super) fn drop_kind(self, name: &str) -> DdlOpKind {
        match self {
            Self::Regular => DdlOpKind::DropHashIndex {
                index_name: name.into(),
            },
            Self::Unique => DdlOpKind::DropUniqueHashIndex {
                index_name: name.into(),
            },
            Self::Sorted => DdlOpKind::DropSortedIndex {
                index_name: name.into(),
            },
            Self::Index2 => DdlOpKind::DropIndex2 {
                index_name: name.into(),
            },
        }
    }

    pub(super) fn install_drop_pause(self, table: &TableManager, hook: &PauseHook) {
        match (self, hook) {
            (Self::Regular | Self::Unique, PauseHook::Legacy(hook)) => table
                .index_manager_ref()
                .set_drop_index_pause_hook(Some(Arc::clone(hook))),
            (Self::Sorted, PauseHook::Legacy(hook)) => table
                .sorted_indexes_for_test()
                .set_drop_index_pause_hook(Some(Arc::clone(hook))),
            (Self::Index2, PauseHook::Index2(hook)) => {
                table.set_drop_index2_pause_hook(Some(Arc::clone(hook)))
            }
            _ => unreachable!("pause-hook type must match index family"),
        }
    }

    pub(super) fn install_rename_pause(self, table: &TableManager, hook: &PauseHook) {
        match (self, hook) {
            (Self::Regular | Self::Unique, PauseHook::Legacy(hook)) => table
                .index_manager_ref()
                .set_rename_mid_pause_hook(Some(Arc::clone(hook))),
            (Self::Sorted, PauseHook::Legacy(hook)) => table
                .sorted_indexes_for_test()
                .set_rename_rekey_pause_hook(Some(Arc::clone(hook))),
            (Self::Index2, PauseHook::Index2(hook)) => {
                table.set_rename_index2_early_pause_hook(Some(Arc::clone(hook)))
            }
            _ => unreachable!("pause-hook type must match index family"),
        }
    }

    pub(super) async fn drop(
        self,
        table: &TableManager,
        name: &str,
        id: RecordId,
    ) -> DbResult<bool> {
        match self {
            Self::Regular => table.drop_index(name, Some(id)).await,
            Self::Unique => table.drop_unique_index(name, Some(id)).await,
            Self::Sorted => table.drop_sorted_index(name, Some(id)).await,
            Self::Index2 => table.drop_index2(name, Some(id)).await,
        }
    }
}

pub(super) enum PauseHook {
    Legacy(Arc<BackfillPauseHook>),
    Index2(Arc<Index2BackfillPauseHook>),
}

impl PauseHook {
    pub(super) fn for_family(family: Family) -> Self {
        match family {
            Family::Index2 => Self::Index2(Arc::new(Index2BackfillPauseHook::new())),
            Family::Regular | Family::Unique | Family::Sorted => {
                Self::Legacy(Arc::new(BackfillPauseHook::new()))
            }
        }
    }

    pub(super) async fn wait_until_parked(&self) {
        match self {
            Self::Legacy(hook) => hook.wait_until_parked().await,
            Self::Index2(hook) => hook.wait_until_parked().await,
        }
    }
}

fn id_path(key: u64) -> IdPath {
    IdPath::new(vec![FieldId::new(key).expect("interned field id")])
        .expect("single-segment field path")
}

fn functional_lower_op(name: &str, table: &str, field: u64) -> CreateIndexOp {
    CreateIndexOp {
        create_index: name.into(),
        table: table.into(),
        fields: vec![id_path(field)],
        unique: false,
        sorted: false,
        repo: "main".into(),
        index_type: Some("functional".into()),
        fts_tokenizer: None,
        fts_language: None,
        functional_op: Some("lower".into()),
        functional_args: None,
        vector_dim: None,
        vector_metric: None,
        vector_quantization: None,
        include: Vec::new(),
        if_not_exists: false,
    }
}

/// Captures the complete info-store image at each `set` boundary; no clock is used.
struct RecordingStore {
    inner: Arc<dyn Store>,
    snapshots: SnapshotStore,
    capture: Arc<AtomicBool>,
}

type TestStream = Pin<Box<dyn Stream<Item = Result<Vec<(RecordKey, Bytes)>, DbError>> + Send>>;

#[async_trait]
impl Store for RecordingStore {
    async fn insert(&self, value: Bytes) -> DbResult<RecordKey> {
        self.inner.insert(value).await
    }

    async fn set(&self, key: RecordKey, value: Bytes) -> DbResult<bool> {
        let result = self.inner.set(key, value).await?;
        if self.capture.load(Ordering::Acquire) {
            let stream = self.inner.iter_stream(MAINT_SCAN_BATCH);
            futures::pin_mut!(stream);
            let mut image = Vec::new();
            while let Some(batch) = stream.next().await {
                image.extend(batch?);
            }
            self.snapshots.lock().unwrap().push(image);
        }
        Ok(result)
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
        self.inner.scan_prefix_stream(prefix, size)
    }
}

pub(super) struct Stores {
    pub(super) data: Arc<dyn Store>,
    pub(super) info: Arc<dyn Store>,
    pub(super) history: Arc<dyn Store>,
    snapshots: SnapshotStore,
    capture: Arc<AtomicBool>,
}

impl Stores {
    pub(super) fn new() -> Self {
        let store = || Arc::new(InMemoryStore::new()) as Arc<dyn Store>;
        let snapshots = Arc::new(std::sync::Mutex::new(Vec::new()));
        let capture = Arc::new(AtomicBool::new(false));
        let info: Arc<dyn Store> = Arc::new(RecordingStore {
            inner: store(),
            snapshots: Arc::clone(&snapshots),
            capture: Arc::clone(&capture),
        });
        Self {
            data: store(),
            info,
            history: store(),
            snapshots,
            capture,
        }
    }

    pub(super) fn snapshot_position(snapshots: &[SnapshotImage], key: &[u8]) -> Option<usize> {
        snapshots
            .iter()
            .position(|snapshot| snapshot.iter().any(|(stored, _)| stored.as_ref() == key))
    }

    pub(super) async fn begin_snapshot_capture(&self) {
        let stream = self.info.iter_stream(MAINT_SCAN_BATCH);
        futures::pin_mut!(stream);
        let mut baseline = Vec::new();
        while let Some(batch) = stream.next().await {
            baseline.extend(batch.unwrap());
        }
        self.snapshots.lock().unwrap().push(baseline);
        self.capture.store(true, Ordering::Release);
    }

    pub(super) fn end_snapshot_capture(&self) -> SnapshotImages {
        self.capture.store(false, Ordering::Release);
        self.snapshots.lock().unwrap().clone()
    }

    pub(super) async fn snapshot_store(snapshot: &SnapshotImage) -> Arc<dyn Store> {
        let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
        for (key, value) in snapshot {
            store.set(key.clone(), value.clone()).await.unwrap();
        }
        store
    }

    pub(super) async fn open_with_info(
        &self,
        info: Arc<dyn Store>,
    ) -> (TableManager, Arc<RepoTxGate>) {
        let newest = newest_versions_above(self.history.as_ref(), 0, |_| false)
            .await
            .unwrap();
        let gate = Arc::new(RepoTxGate::new(newest.map_or(0, |n| n.highest), 1));
        let mvcc = Arc::new(MvccStore::new(Arc::clone(&self.history), Arc::clone(&gate)));
        mvcc.set_retention(Retention::keep_history()).unwrap();
        // As the repository does it: recovery at the open reads the rows.
        let domain = RepoWriteDomain::new("t");
        let permit = domain.admit().await.unwrap();
        let table = TableManager::open_with_domain_admitted(
            "t".into(),
            Arc::clone(&self.data),
            info,
            Arc::clone(&domain),
            &permit,
            Some(Arc::clone(&mvcc)),
            None,
        )
        .await
        .unwrap()
        .with_mvcc_store(mvcc)
        .with_changefeed(Arc::clone(&gate));
        (table, gate)
    }

    pub(super) async fn open(&self) -> (TableManager, Arc<RepoTxGate>) {
        self.open_with_info(Arc::clone(&self.info)).await
    }

    pub(super) async fn state(&self, id: RecordId) -> Option<DdlOpState> {
        ddl_op_log::read_op_status(&self.info, &id)
            .await
            .unwrap()
            .map(|status| status.state)
    }
}
