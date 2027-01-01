//! The row decides about its vector: a refused direct write, a compaction
//! cutover, a replaced index and the settlement of abandoned chunks.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use bytes::Bytes;
use futures::Stream;
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{KvOp, RecordKey, Store};
use shamir_tx::{IsolationLevel, MvccStore, RepoTxGate};
use shamir_types::core::interner::InternerKey;
use shamir_types::types::common::new_map_wc;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;
use tokio::sync::Notify;

use super::promote_order_tests::{
    distance, field_id, index_op, join_tail, make_repo, parked_publish, reopen, row,
    vector_backend, vector_table, within,
};
use crate::table::TableManager;

type Batches =
    std::pin::Pin<Box<dyn Stream<Item = DbResult<Vec<(RecordKey, Bytes)>>> + Send + 'static>>;

/// A version log whose armed write parks, then is refused.
#[derive(Default)]
struct RefusingLog {
    inner: InMemoryStore,
    armed: AtomicBool,
    reached: Notify,
    resume: Notify,
}

impl RefusingLog {
    async fn refuse_if_armed(&self) -> DbResult<()> {
        if self.armed.swap(false, Ordering::AcqRel) {
            self.reached.notify_one();
            self.resume.notified().await;
            return Err(DbError::Internal("injected row write refusal".into()));
        }
        Ok(())
    }
}

#[async_trait::async_trait]
impl Store for RefusingLog {
    async fn insert(&self, value: Bytes) -> DbResult<RecordKey> {
        self.inner.insert(value).await
    }

    async fn set(&self, key: RecordKey, value: Bytes) -> DbResult<bool> {
        self.refuse_if_armed().await?;
        self.inner.set(key, value).await
    }

    async fn transact(&self, ops: Vec<KvOp>) -> DbResult<()> {
        self.refuse_if_armed().await?;
        self.inner.transact(ops).await
    }

    async fn get(&self, key: RecordKey) -> DbResult<Bytes> {
        self.inner.get(key).await
    }

    async fn remove(&self, key: RecordKey) -> DbResult<bool> {
        self.inner.remove(key).await
    }

    fn iter_stream(&self, batch_size: usize) -> Batches {
        self.inner.iter_stream(batch_size)
    }

    fn scan_prefix_stream(&self, prefix: Bytes, batch_size: usize) -> Batches {
        self.inner.scan_prefix_stream(prefix, batch_size)
    }
}

/// A version comparison alone would leave the commit's vector out: the refused
/// write raises the cell of the row and takes it back. It does not guard the
/// look after the put: `direct_set_returning_version_wins_after_parked_vector_put`
/// does.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn refused_direct_write_does_not_hide_the_row_of_a_commit() {
    let gate = Arc::new(RepoTxGate::fresh());
    let log = Arc::new(RefusingLog::default());
    let mvcc = Arc::new(MvccStore::new(
        Arc::clone(&log) as Arc<dyn Store>,
        Arc::clone(&gate),
    ));
    let store = || Arc::new(InMemoryStore::new()) as Arc<dyn Store>;
    let table = TableManager::create("t".into(), store(), store())
        .await
        .unwrap()
        .with_mvcc_store(Arc::clone(&mvcc))
        .with_changefeed(gate);
    let field = field_id(&table, "embedding").await;
    let label = field_id(&table, "label").await;
    table
        .create_index_v2(&index_op("t", "vec_idx", field))
        .await
        .unwrap();
    let backends = table.index2_registry().all_backends().await;
    let backend = vector_backend(&backends);
    let published = [0.0, 1.0, 0.0];
    let refused = [0.0, 0.0, 1.0];
    let rid = within(table.insert(&row(field, &[1.0, 0.0, 0.0], label, 1)))
        .await
        .unwrap();
    within(table.set(rid, &row(field, &published, label, 2)))
        .await
        .unwrap();
    let version = mvcc.version_of(rid.as_bytes());
    // The graph of that write is still to come, as after a publication.
    backends[0]
        .promote_graph_batch(&[(rid, vec![1.0, 0.0, 0.0])], &[])
        .await
        .unwrap();

    log.armed.store(true, Ordering::Release);
    let writer = table.clone();
    let refused_row = row(field, &refused, label, 3);
    let direct = tokio::spawn(async move { writer.set(rid, &refused_row).await });
    within(log.reached.notified()).await;
    assert_ne!(mvcc.version_of(rid.as_bytes()), version);
    within(table.put_row_vectors(&backends[0], version, &[(rid, vec![0.0, 1.0, 0.0])], &[]))
        .await
        .unwrap();
    log.resume.notify_one();
    assert!(within(direct).await.unwrap().is_err());

    assert_eq!(
        within(table.get(rid)).await.unwrap(),
        row(field, &published, label, 2)
    );
    assert!(within(distance(backend, &published, rid)).await < 0.1);
}

/// The graph is swapped while a commit is parked before its change.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parked_commit_over_a_compaction_cutover_looks_at_the_row() {
    let repo = make_repo();
    let (table, field, label) = vector_table(&repo, "cutover_order").await;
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
    let reached = Arc::new(Notify::new());
    let resume = Arc::new(Notify::new());
    table.pause_next_vector_put(Arc::clone(&reached), Arc::clone(&resume));
    let owner = repo.clone();
    let commit = tokio::spawn(async move { owner.commit_tx(tx).await });
    within(reached.notified()).await;

    within(table.set(rid, &row(field, &direct, label, 3)))
        .await
        .unwrap();
    within(backend.compact_now(&info)).await.unwrap();
    resume.notify_one();
    let mut outcome = within(commit).await.unwrap().unwrap();
    join_tail(&mut outcome).await;

    assert!(within(distance(backend, &direct, rid)).await < 0.1);
    assert!(within(distance(backend, &staged, rid)).await > 0.9);
    let data = table.index_rows_for_test();
    let reopened = within(reopen(backend, field, &info, &data)).await;
    assert!(within(distance(&reopened, &direct, rid)).await < 0.1);
    assert!(within(distance(&reopened, &staged, rid)).await > 0.9);
}

/// `{embedding, other}`: a vector for the old index and one for the new.
fn two_vectors(fields: [u64; 2], vectors: [[f64; 3]; 2]) -> InnerValue {
    let mut map = new_map_wc(2);
    for (field, vector) in fields.into_iter().zip(vectors) {
        map.insert(
            InternerKey::new(field),
            InnerValue::List(vector.into_iter().map(InnerValue::F64).collect()),
        );
    }
    InnerValue::Map(map)
}

/// The index is dropped and another one created between staging and commit:
/// the new index gets its vectors from the staged rows.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn replaced_index_takes_its_vectors_from_the_staged_rows() {
    let repo = make_repo();
    let (table, embedding, _) = vector_table(&repo, "replaced_index").await;
    let other = field_id(&table, "other").await;
    let fields = [embedding, other];
    let old_vector = [1.0, 0.0, 0.0];
    let new_vector = [0.0, 1.0, 0.0];
    let updated = within(table.insert(&two_vectors(fields, [old_vector; 2])))
        .await
        .unwrap();
    let (mut tx, _snapshot) = within(repo.begin_tx(IsolationLevel::Snapshot))
        .await
        .unwrap();
    let staged = two_vectors(fields, [old_vector, new_vector]);
    within(table.update_tx(updated, &staged, Some(&mut tx)))
        .await
        .unwrap();
    let inserted = within(table.insert_tx(&staged, Some(&mut tx)))
        .await
        .unwrap();

    assert!(within(table.drop_index2("vec_idx", None)).await.unwrap());
    within(table.create_index_v2(&index_op("replaced_index", "other_idx", other)))
        .await
        .unwrap();
    let backends = within(table.index2_registry().all_backends()).await;
    let backend = vector_backend(&backends);
    let info = table.info_store_for_test();
    within(backend.snapshot_now(&info)).await.unwrap();

    let mut outcome = within(repo.commit_tx(tx)).await.unwrap();
    join_tail(&mut outcome).await;
    let data = table.index_rows_for_test();
    let reopened = within(reopen(backend, other, &info, &data)).await;
    for graph in [backend, &reopened] {
        for rid in [updated, inserted] {
            assert!(within(distance(graph, &new_vector, rid)).await < 0.1);
            assert!(within(distance(graph, &old_vector, rid)).await > 0.9);
        }
    }
}

/// The index is replaced after the commit has written its chunk and before it
/// reaches the graph: the new index gets nothing of the dropped one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn index_replaced_after_the_delta_phase_takes_its_vectors_from_the_rows() {
    let repo = make_repo();
    let (table, embedding, _) = vector_table(&repo, "replaced_late").await;
    let other = field_id(&table, "other").await;
    let fields = [embedding, other];
    let old_vector = [1.0, 0.0, 0.0];
    let new_vector = [0.0, 1.0, 0.0];
    let updated = within(table.insert(&two_vectors(fields, [new_vector; 2])))
        .await
        .unwrap();
    let (mut tx, _snapshot) = within(repo.begin_tx(IsolationLevel::Snapshot))
        .await
        .unwrap();
    let staged = two_vectors(fields, [old_vector, new_vector]);
    within(table.update_tx(updated, &staged, Some(&mut tx)))
        .await
        .unwrap();
    let inserted = within(table.insert_tx(&staged, Some(&mut tx)))
        .await
        .unwrap();
    let publish = parked_publish();
    repo.core.journal_publish_hook.store(Some(publish.clone()));
    let owner = repo.clone();
    let commit = tokio::spawn(async move { owner.commit_tx(tx).await });
    within(publish.reached.notified()).await;

    assert!(within(table.drop_index2("vec_idx", None)).await.unwrap());
    within(table.create_index_v2(&index_op("replaced_late", "other_idx", other)))
        .await
        .unwrap();
    let backends = within(table.index2_registry().all_backends()).await;
    let backend = vector_backend(&backends);
    let info = table.info_store_for_test();
    within(backend.snapshot_now(&info)).await.unwrap();

    publish.resume.notify_one();
    let mut outcome = within(commit).await.unwrap().unwrap();
    join_tail(&mut outcome).await;
    let data = table.index_rows_for_test();
    let reopened = within(reopen(backend, other, &info, &data)).await;
    for graph in [backend, &reopened] {
        for rid in [updated, inserted] {
            assert!(within(distance(graph, &new_vector, rid)).await < 0.1);
            assert!(within(distance(graph, &old_vector, rid)).await > 0.9);
        }
    }
}

/// An abandoned chunk with a stale vector is settled by the next direct write
/// on the table: graph and log get what the row holds.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn direct_write_settles_an_abandoned_chunk_from_the_row() {
    let repo = make_repo();
    let (table, field, label) = vector_table(&repo, "settled_by_write").await;
    let backends = within(table.index2_registry().all_backends()).await;
    let backend = vector_backend(&backends);
    let held = [1.0, 0.0, 0.0];
    let stale = [0.0, 0.0, 1.0];
    let rid = within(table.insert(&row(field, &held, label, 1)))
        .await
        .unwrap();
    let info = table.info_store_for_test();
    within(backend.snapshot_now(&info)).await.unwrap();
    let stale_row = [(rid, vec![0.0, 0.0, 1.0])];
    let (_, ticket) = shamir_index::append_ticket(backends[0].clone(), &info, &stale_row, &[])
        .await
        .unwrap()
        .unwrap();
    backends[0]
        .promote_graph_batch(&stale_row, &[])
        .await
        .unwrap();
    drop(ticket);
    assert_eq!(backends[0].pending_vector_deltas().len(), 1);

    within(table.insert(&row(field, &[0.0, 1.0, 0.0], label, 2)))
        .await
        .unwrap();
    assert!(backends[0].pending_vector_deltas().is_empty());
    let data = table.index_rows_for_test();
    let reopened = within(reopen(backend, field, &info, &data)).await;
    for graph in [backend, &reopened] {
        assert!(within(distance(graph, &held, rid)).await < 0.1);
        assert!(within(distance(graph, &stale, rid)).await > 0.9);
    }
}

/// A cell pruned away reads 0, which is not the commit's version: the row is
/// asked. Guards the comparison by difference, not by "newer".
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn row_without_a_cell_is_read() {
    let repo = make_repo();
    let (table, _, _) = vector_table(&repo, "pruned_cell").await;
    let backends = within(table.index2_registry().all_backends()).await;
    let backend = vector_backend(&backends);
    let absent = RecordId::new();
    within(table.put_row_vectors(&backends[0], 7, &[(absent, vec![1.0, 0.0, 0.0])], &[]))
        .await
        .unwrap();
    assert!(within(distance(backend, &[1.0, 0.0, 0.0], absent)).await > 0.9);
}

/// A table without a version log has no version to compare: the row is asked,
/// so a parked commit does not beat a later write.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn table_without_a_version_log_takes_the_vector_of_the_row() {
    let store = || Arc::new(InMemoryStore::new()) as Arc<dyn Store>;
    let table = TableManager::create("t".into(), store(), store())
        .await
        .unwrap();
    let field = field_id(&table, "embedding").await;
    let label = field_id(&table, "label").await;
    table
        .create_index_v2(&index_op("t", "vec_idx", field))
        .await
        .unwrap();
    let backends = table.index2_registry().all_backends().await;
    let backend = vector_backend(&backends);
    let held = [0.0, 1.0, 0.0];
    let rid = within(table.insert(&row(field, &held, label, 1)))
        .await
        .unwrap();
    within(table.put_row_vectors(&backends[0], 7, &[(rid, vec![1.0, 0.0, 0.0])], &[]))
        .await
        .unwrap();
    assert!(within(distance(backend, &held, rid)).await < 0.1);
}
