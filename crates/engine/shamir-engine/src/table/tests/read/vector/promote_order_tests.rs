//! Direct vector writes racing published transaction promotions.

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use shamir_query_types::admin::CreateIndexOp;
use shamir_query_types::read::{FieldId, IdPath};
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryRepo;
use shamir_storage::types::Store;
use shamir_tx::IsolationLevel;
use shamir_types::core::interner::InternerKey;
use shamir_types::types::common::new_map_wc;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use crate::index2::backend::{IndexBackend, IndexQuery, IndexResult};
use crate::repo::repo_instance::RepoInstance;
use crate::repo::repo_types::BoxRepo;
use crate::table::{TableConfig, TableManager};
use crate::tx::commit_phases::FAIL_VECTOR_DELTA_TX_ID;
use crate::tx::test_seams::JournalPublishHook;
use crate::tx::tx_outcome::{MaterializationState, TxOutcome};
use shamir_index::vector::vector_backend::VectorBackend;

const DIM: usize = 3;
const WAIT: Duration = Duration::from_secs(45);

pub(super) async fn within<T>(future: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(WAIT, future)
        .await
        .expect("vector promote-order schedule stalled")
}

pub(super) fn make_repo() -> RepoInstance {
    RepoInstance::new(
        "vector_order_engine_tests".into(),
        BoxRepo::InMemory(Arc::new(InMemoryRepo::new())),
        Vec::new(),
    )
}

pub(super) async fn field_id(table: &TableManager, name: &str) -> u64 {
    table
        .interner()
        .get()
        .await
        .unwrap()
        .touch_ind(name)
        .unwrap()
        .into_key()
        .id()
}

pub(super) fn index_op(table: &str, name: &str, field: u64) -> CreateIndexOp {
    CreateIndexOp {
        create_index: name.into(),
        table: table.into(),
        fields: vec![IdPath::new(vec![FieldId::new(field).unwrap()]).unwrap()],
        unique: false,
        sorted: false,
        repo: "main".into(),
        index_type: Some("vector".into()),
        fts_tokenizer: None,
        fts_language: None,
        functional_op: None,
        functional_args: None,
        vector_dim: Some(DIM as u32),
        vector_metric: Some("cosine".into()),
        vector_quantization: None,
        include: Vec::new(),
        if_not_exists: false,
    }
}

pub(super) fn row(field: u64, vector: &[f64; DIM], label_field: u64, label: i64) -> InnerValue {
    let mut map = new_map_wc(2);
    map.insert(
        InternerKey::new(field),
        InnerValue::List(vector.iter().copied().map(InnerValue::F64).collect()),
    );
    map.insert(InternerKey::new(label_field), InnerValue::Int(label));
    InnerValue::Map(map)
}

pub(super) async fn vector_table(repo: &RepoInstance, name: &str) -> (TableManager, u64, u64) {
    repo.add_table_for_test(TableConfig::new(name));
    let table = repo.get_table(name).await.unwrap();
    let embedding = field_id(&table, "embedding").await;
    let label = field_id(&table, "label").await;
    table
        .create_index_v2(&index_op(name, "vec_idx", embedding))
        .await
        .unwrap();
    (table, embedding, label)
}

pub(super) fn vector_backend(backends: &[Arc<dyn IndexBackend>]) -> &VectorBackend {
    backends
        .iter()
        .find_map(|backend| backend.as_any().downcast_ref::<VectorBackend>())
        .expect("registered vector index has a VectorBackend")
}

pub(super) async fn distance(backend: &VectorBackend, query: &[f64; DIM], id: RecordId) -> f32 {
    let query: Vec<f32> = query.iter().map(|value| *value as f32).collect();
    match IndexBackend::lookup(
        backend,
        IndexQuery::Vector {
            vec: query,
            k: 20,
            opts: Default::default(),
        },
    )
    .await
    .unwrap()
    {
        IndexResult::Ranked(rows) => rows
            .iter()
            .find(|(rid, _)| *rid == id)
            .map(|(_, distance)| *distance)
            .unwrap_or(f32::INFINITY),
        _ => panic!("expected ranked vector query"),
    }
}

pub(super) fn parked_publish() -> Arc<JournalPublishHook> {
    let hook = Arc::new(JournalPublishHook::default());
    hook.broadcast_armed.store(true, Ordering::Release);
    hook
}

pub(super) async fn join_tail(outcome: &mut TxOutcome) {
    if let Some(tail) = outcome.take_background() {
        within(tail.join()).await;
    }
}

pub(super) async fn reopen(
    backend: &VectorBackend,
    field: u64,
    info: &Arc<dyn Store>,
    data: &Arc<dyn Store>,
) -> VectorBackend {
    let descriptor = IndexBackend::descriptor(backend).clone();
    let adapter: Arc<dyn shamir_index::vector::adapter::VectorAdapter> =
        Arc::new(shamir_index::vector::hnsw_adapter::HnswAdapter::new(
            DIM as u32,
            shamir_index::kind::VectorMetric::Cosine,
            shamir_index::vector::hnsw_adapter::HnswConfig::default(),
        ));
    let backend = VectorBackend::new(descriptor, vec![field], adapter, None);
    IndexBackend::restore_on_open(&backend, Arc::clone(info), Arc::clone(data))
        .await
        .unwrap();
    assert_eq!(
        IndexBackend::rebuild_count(&backend),
        0,
        "the reopen must replay deltas over the base snapshot"
    );
    backend
}

/// Direct SET reinserts the deleted row before the parked transaction resumes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn direct_reinsert_during_parked_delete_survives_reopen() {
    let repo = make_repo();
    let (table, field, label) = vector_table(&repo, "delete_reinsert_order").await;
    let backends = within(table.index2_registry().all_backends()).await;
    let backend = vector_backend(&backends);
    let initial = [1.0, 0.0, 0.0];
    let replacement = [0.0, 1.0, 0.0];
    let rid = within(table.insert(&row(field, &initial, label, 1)))
        .await
        .unwrap();
    let info = table.info_store_for_test();
    within(backend.snapshot_now(&info)).await.unwrap();
    let (mut tx, _snapshot) = within(repo.begin_tx(IsolationLevel::Snapshot))
        .await
        .unwrap();
    assert!(within(table.delete_tx(rid, Some(&mut tx))).await.unwrap());
    let publish = parked_publish();
    repo.core.journal_publish_hook.store(Some(publish.clone()));
    let owner = repo.clone();
    let commit = tokio::spawn(async move { owner.commit_tx(tx).await });
    within(publish.reached.notified()).await;

    let direct_row = row(field, &replacement, label, 2);
    assert!(within(table.set(rid, &direct_row)).await.unwrap());
    assert_eq!(within(table.get(rid)).await.unwrap(), direct_row);
    publish.resume.notify_one();
    let mut outcome = within(commit).await.unwrap().unwrap();
    join_tail(&mut outcome).await;
    assert_eq!(within(table.get(rid)).await.unwrap(), direct_row);
    assert!(within(distance(backend, &replacement, rid)).await < 0.1);
    assert!(within(distance(backend, &initial, rid)).await > 0.9);

    let data = table.index_rows_for_test();
    let reopened = within(reopen(backend, field, &info, &data)).await;
    assert!(within(distance(&reopened, &replacement, rid)).await < 0.1);
    assert!(within(distance(&reopened, &initial, rid)).await > 0.9);
}

/// The initial row has vector A. The Snapshot tx changes the label and stages
/// vector B; during the parked publication, direct SET writes B as well.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unchanged_vector_commit_keeps_direct_other_field_update() {
    let repo = make_repo();
    let (table, field, label) = vector_table(&repo, "unchanged_vector_order").await;
    let backends = within(table.index2_registry().all_backends()).await;
    let backend = vector_backend(&backends);
    let initial = [1.0, 0.0, 0.0];
    let vector = [0.0, 1.0, 0.0];
    let rid = within(table.insert(&row(field, &initial, label, 1)))
        .await
        .unwrap();
    let info = table.info_store_for_test();
    within(backend.snapshot_now(&info)).await.unwrap();
    let (mut tx, _snapshot) = within(repo.begin_tx(IsolationLevel::Snapshot))
        .await
        .unwrap();
    within(table.update_tx(rid, &row(field, &vector, label, 2), Some(&mut tx)))
        .await
        .unwrap();
    let publish = parked_publish();
    repo.core.journal_publish_hook.store(Some(publish.clone()));
    let owner = repo.clone();
    let commit = tokio::spawn(async move { owner.commit_tx(tx).await });
    within(publish.reached.notified()).await;

    let direct_row = row(field, &vector, label, 99);
    assert!(!within(table.set(rid, &direct_row)).await.unwrap());
    assert_eq!(within(table.get(rid)).await.unwrap(), direct_row);
    publish.resume.notify_one();
    let mut outcome = within(commit).await.unwrap().unwrap();
    join_tail(&mut outcome).await;
    assert_eq!(within(table.get(rid)).await.unwrap(), direct_row);
    assert!(within(distance(backend, &vector, rid)).await < 0.1);
    assert!(within(distance(backend, &initial, rid)).await > 0.9);
    let data = table.index_rows_for_test();
    let reopened = within(reopen(backend, field, &info, &data)).await;
    assert!(within(distance(&reopened, &vector, rid)).await < 0.1);
    assert!(within(distance(&reopened, &initial, rid)).await > 0.9);
}

/// The Snapshot tx changes only the label while retaining vector A; during
/// the parked publication, a direct vector SET or delete is overwritten.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn snapshot_label_write_overrides_direct_vector_set_or_delete() {
    for direct_delete in [false, true] {
        let repo = make_repo();
        let (table, field, label) = vector_table(&repo, "f1_snapshot_direct").await;
        let backends = within(table.index2_registry().all_backends()).await;
        let backend = vector_backend(&backends);
        let vector_a = [0.0, 1.0, 0.0];
        let vector_b = [0.0, 0.0, 1.0];
        let rid = within(table.insert(&row(field, &vector_a, label, 1)))
            .await
            .unwrap();
        let info = table.info_store_for_test();
        within(backend.snapshot_now(&info)).await.unwrap();

        let (mut tx, _snapshot) = within(repo.begin_tx(IsolationLevel::Snapshot))
            .await
            .unwrap();
        within(table.update_tx(rid, &row(field, &vector_a, label, 2), Some(&mut tx)))
            .await
            .unwrap();

        if direct_delete {
            assert!(within(table.delete(rid)).await.unwrap());
        } else {
            let direct = row(field, &vector_b, label, 3);
            assert!(!within(table.set(rid, &direct)).await.unwrap());
        }
        let mut outcome = within(repo.commit_tx(tx)).await.unwrap();
        assert_eq!(outcome.materialization, MaterializationState::Complete);
        join_tail(&mut outcome).await;
        assert_eq!(
            within(table.get(rid)).await.unwrap(),
            row(field, &vector_a, label, 2)
        );
        assert!(within(distance(backend, &vector_a, rid)).await < 0.1);
        assert!(within(distance(backend, &vector_b, rid)).await > 0.9);

        let data = table.index_rows_for_test();
        let reopened = within(reopen(backend, field, &info, &data)).await;
        assert!(within(distance(&reopened, &vector_a, rid)).await < 0.1);
        assert!(within(distance(&reopened, &vector_b, rid)).await > 0.9);
    }
}

/// The graph tail is paused before promotion. Complete set_returning_version
/// inline, then compare its actual MVCC version against the transaction's.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn direct_set_returning_version_wins_after_parked_vector_put() {
    let repo = make_repo();
    let (table, field, label) = vector_table(&repo, "direct_version_order").await;
    let backends = within(table.index2_registry().all_backends()).await;
    let backend = vector_backend(&backends);
    let initial = [1.0, 0.0, 0.0];
    let staged = [0.0, 1.0, 0.0];
    let direct = [0.0, 0.0, 1.0];
    let rid = within(table.insert(&row(field, &initial, label, 1)))
        .await
        .unwrap();
    let info = table.info_store_for_test();
    within(backend.snapshot_now(&info)).await.unwrap();
    let (mut tx, _snapshot) = within(repo.begin_tx(IsolationLevel::Snapshot))
        .await
        .unwrap();
    within(table.update_tx(rid, &row(field, &staged, label, 2), Some(&mut tx)))
        .await
        .unwrap();
    let reached = Arc::new(tokio::sync::Notify::new());
    let resume = Arc::new(tokio::sync::Notify::new());
    table.pause_next_vector_put(Arc::clone(&reached), Arc::clone(&resume));
    let owner = repo.clone();
    let commit = tokio::spawn(async move { owner.commit_tx(tx).await });
    within(reached.notified()).await;

    let direct_row = row(field, &direct, label, 3);
    let (created, direct_version) = within(table.set_returning_version(rid, &direct_row))
        .await
        .unwrap();
    assert!(!created);
    assert_eq!(within(table.get(rid)).await.unwrap(), direct_row);
    resume.notify_one();
    let mut outcome = within(commit).await.unwrap().unwrap();
    join_tail(&mut outcome).await;
    assert!(direct_version > outcome.commit_version);
    assert_eq!(within(table.get(rid)).await.unwrap(), direct_row);
    assert!(within(distance(backend, &direct, rid)).await < 0.1);
    assert!(within(distance(backend, &staged, rid)).await > 0.9);
    let data = table.index_rows_for_test();
    let reopened = within(reopen(backend, field, &info, &data)).await;
    assert!(within(distance(&reopened, &direct, rid)).await < 0.1);
    assert!(within(distance(&reopened, &staged, rid)).await > 0.9);
}

struct FailNextVectorDeltaSet {
    inner: Arc<dyn Store>,
    armed: std::sync::atomic::AtomicBool,
}

impl FailNextVectorDeltaSet {
    fn new(inner: Arc<dyn Store>) -> Self {
        Self {
            inner,
            armed: std::sync::atomic::AtomicBool::new(false),
        }
    }

    fn arm(&self) {
        self.armed.store(true, Ordering::Release);
    }
}

#[async_trait::async_trait]
impl Store for FailNextVectorDeltaSet {
    async fn insert(
        &self,
        value: bytes::Bytes,
    ) -> shamir_storage::error::DbResult<shamir_storage::types::RecordKey> {
        self.inner.insert(value).await
    }

    async fn set(
        &self,
        key: shamir_storage::types::RecordKey,
        value: bytes::Bytes,
    ) -> shamir_storage::error::DbResult<bool> {
        if key.as_slice().windows(7).any(|part| part == b".delta.")
            && self.armed.swap(false, Ordering::AcqRel)
        {
            return Err(DbError::Internal(
                "injected vector delta Store::set failure".into(),
            ));
        }
        self.inner.set(key, value).await
    }

    async fn get(
        &self,
        key: shamir_storage::types::RecordKey,
    ) -> shamir_storage::error::DbResult<bytes::Bytes> {
        self.inner.get(key).await
    }

    async fn remove(
        &self,
        key: shamir_storage::types::RecordKey,
    ) -> shamir_storage::error::DbResult<bool> {
        self.inner.remove(key).await
    }

    fn iter_stream(
        &self,
        cap: usize,
    ) -> std::pin::Pin<
        Box<
            dyn futures::Stream<
                    Item = shamir_storage::error::DbResult<
                        Vec<(shamir_storage::types::RecordKey, bytes::Bytes)>,
                    >,
                > + Send,
        >,
    > {
        self.inner.iter_stream(cap)
    }

    fn scan_prefix_stream(
        &self,
        prefix: bytes::Bytes,
        cap: usize,
    ) -> std::pin::Pin<
        Box<
            dyn futures::Stream<
                    Item = shamir_storage::error::DbResult<
                        Vec<(shamir_storage::types::RecordKey, bytes::Bytes)>,
                    >,
                > + Send,
        >,
    > {
        self.inner.scan_prefix_stream(prefix, cap)
    }

    async fn flush(&self) -> shamir_storage::error::DbResult<()> {
        self.inner.flush().await
    }

    async fn flush_drain(&self) -> shamir_storage::error::DbResult<()> {
        self.inner.flush_drain().await
    }
}

/// Refuse delta Store::set after a base snapshot: the row is committed, the
/// live graph follows it, and so does a fresh backend.
#[tokio::test(flavor = "current_thread")]
async fn direct_append_store_refusal_keeps_row_and_reopens_snapshot() {
    let repo = make_repo();
    let (table, field, label) = vector_table(&repo, "direct_delta_store_refusal").await;
    let backends = within(table.index2_registry().all_backends()).await;
    let backend = vector_backend(&backends);
    let initial = [1.0, 0.0, 0.0];
    let replacement = [0.0, 0.0, 1.0];
    let logged_vector = [0.0, 1.0, 0.0];
    let rid = within(table.insert(&row(field, &initial, label, 1)))
        .await
        .unwrap();
    let info = table.info_store_for_test();
    within(backend.snapshot_now(&info)).await.unwrap();
    let logged = within(table.insert(&row(field, &logged_vector, label, 3)))
        .await
        .unwrap();

    let mut writable_table = table.clone();
    let failing = Arc::new(FailNextVectorDeltaSet::new(
        writable_table.info_store_for_test(),
    ));
    writable_table.set_info_store_for_test(failing.clone());
    failing.arm();
    let result = within(writable_table.set(rid, &row(field, &replacement, label, 2))).await;
    assert!(format!("{result:?}").contains("injected vector delta Store::set failure"));
    assert_eq!(
        within(writable_table.get(rid)).await.unwrap(),
        row(field, &replacement, label, 2)
    );
    assert!(within(distance(backend, &replacement, rid)).await < 0.1);

    let info = writable_table.info_store_for_test();
    let data = writable_table.index_rows_for_test();
    let reopened = within(reopen(backend, field, &info, &data)).await;
    // The refused chunk was logged again from the row.
    assert!(backend.pending_vector_deltas().is_empty());
    assert!(within(distance(&reopened, &replacement, rid)).await < 0.1);
    assert!(within(distance(&reopened, &initial, rid)).await > 0.9);
    assert!(within(distance(&reopened, &logged_vector, logged)).await < 0.1);
}

struct ResetVectorDeltaFailure;

impl Drop for ResetVectorDeltaFailure {
    fn drop(&mut self) {
        FAIL_VECTOR_DELTA_TX_ID.store(0, Ordering::SeqCst);
    }
}

/// The delta failpoint fires before Store::set. After the Deferred result, a
/// successful direct B write appends durable delta state and must win live and
/// after a fresh backend reopen.
#[tokio::test(flavor = "current_thread")]
#[serial_test::serial]
async fn failed_commit_delta_then_direct_set_b_wins_after_reopen() {
    let repo = make_repo();
    let (table, field, label) = vector_table(&repo, "failed_commit_delta").await;
    let backends = within(table.index2_registry().all_backends()).await;
    let backend = vector_backend(&backends);
    let initial = [1.0, 0.0, 0.0];
    let staged = [0.0, 1.0, 0.0];
    let direct = [0.0, 0.0, 1.0];
    let rid = within(table.insert(&row(field, &initial, label, 1)))
        .await
        .unwrap();
    let info = table.info_store_for_test();
    within(backend.snapshot_now(&info)).await.unwrap();
    let (mut tx, _snapshot) = within(repo.begin_tx(IsolationLevel::Snapshot))
        .await
        .unwrap();
    within(table.update_tx(rid, &row(field, &staged, label, 2), Some(&mut tx)))
        .await
        .unwrap();
    FAIL_VECTOR_DELTA_TX_ID.store(tx.tx_id.0, Ordering::SeqCst);
    let reset = ResetVectorDeltaFailure;
    let result = within(repo.commit_tx(tx)).await;
    drop(reset);
    let mut outcome = result.unwrap();
    assert_eq!(outcome.materialization, MaterializationState::Deferred);
    join_tail(&mut outcome).await;
    assert_eq!(
        within(table.get(rid)).await.unwrap(),
        row(field, &staged, label, 2)
    );
    // No later write has repaired anything yet.
    assert!(within(distance(backend, &staged, rid)).await < 0.1);
    assert!(within(distance(backend, &initial, rid)).await > 0.9);

    let direct_row = row(field, &direct, label, 3);
    assert!(!within(table.set(rid, &direct_row)).await.unwrap());
    assert_eq!(within(table.get(rid)).await.unwrap(), direct_row);
    assert!(within(distance(backend, &direct, rid)).await < 0.1);
    assert!(within(distance(backend, &staged, rid)).await > 0.9);
    let data = table.index_rows_for_test();
    let reopened = within(reopen(backend, field, &info, &data)).await;
    assert!(within(distance(&reopened, &direct, rid)).await < 0.1);
    assert!(within(distance(&reopened, &initial, rid)).await > 0.9);
}
