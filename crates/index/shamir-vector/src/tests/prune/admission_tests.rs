//! One rule for the vector a row may bring: new rows are refused, stored and
//! journalled ones are left out and the index still opens.

use crate::adapter::{SearchOpts, VectorAdapter};
use crate::admission::{row_vector, RowVector};
use crate::hnsw_adapter::{HnswAdapter, HnswConfig};
use crate::snapshot::{self, DeltaOp};
use crate::vector_backend::VectorBackend;
use shamir_index_core::backend::IndexBackend;
use shamir_index_core::descriptor::IndexDescriptor;
use shamir_index_core::kind::{IndexKind, VectorBackendRef, VectorConfig, VectorMetric};
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_types::core::interner::InternerKey;
use shamir_types::types::common::new_map_wc;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;
use smallvec::SmallVec;
use std::sync::Arc;

const FIELD: u64 = 7;
const ID: u32 = 41;

fn list(values: &[f64]) -> InnerValue {
    InnerValue::List(values.iter().map(|v| InnerValue::F64(*v)).collect())
}

fn int_list(values: &[i64]) -> InnerValue {
    InnerValue::List(values.iter().map(|v| InnerValue::Int(*v)).collect())
}

fn row(value: InnerValue) -> InnerValue {
    let mut m = new_map_wc(1);
    m.insert(InternerKey::new(FIELD), value);
    InnerValue::Map(m)
}

fn bad_values() -> [InnerValue; 3] {
    [list(&[]), list(&[1.0, 2.0]), list(&[1e39, 0.0, 0.0])]
}

fn adapter() -> HnswAdapter {
    HnswAdapter::new(3, VectorMetric::L2, HnswConfig::default())
}

fn backend() -> VectorBackend {
    let desc = IndexDescriptor::new(
        ID,
        "emb_idx",
        1,
        SmallVec::new(),
        IndexKind::Vector(Box::new(VectorConfig {
            dim: 3,
            metric: VectorMetric::L2,
            backend: VectorBackendRef::InProcessHnsw {
                m: 16,
                ef_construct: 200,
            },
            quantization: None,
        })),
    );
    VectorBackend::new(desc, vec![FIELD], Arc::new(adapter()), None)
}

fn rid(n: u8) -> RecordId {
    RecordId([n; 16])
}

async fn put(store: &Arc<dyn Store>, id: RecordId, value: InnerValue) {
    store
        .set(id.to_bytes().into(), row(value).to_bytes().unwrap())
        .await
        .unwrap();
}

async fn stored_rows() -> Arc<dyn Store> {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    put(&data, rid(1), list(&[1.0, 0.0, 0.0])).await;
    for (n, bad) in bad_values().into_iter().enumerate() {
        put(&data, rid(2 + n as u8), bad).await;
    }
    data
}

#[test]
fn absent_and_null_are_not_refused() {
    let empty = InnerValue::Map(new_map_wc(0));
    assert_eq!(row_vector(&empty, &path(), 3), RowVector::Absent);
    assert_eq!(
        row_vector(&row(InnerValue::Null), &path(), 3),
        RowVector::Absent
    );
    for bad in bad_values() {
        assert!(matches!(
            row_vector(&row(bad), &path(), 3),
            RowVector::Refused(_)
        ));
    }
}

fn path() -> [InternerKey; 1] {
    [InternerKey::new(FIELD)]
}

// Old code: the scan handed every list to `upsert_batch`, which refused the page.
#[tokio::test]
async fn open_without_snapshot_skips_bad_rows() {
    let backend = backend();
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    backend
        .restore_on_open(info, stored_rows().await)
        .await
        .unwrap();
    assert_eq!(backend.adapter.load().adapter.len(), 1);
    assert_eq!(backend.skipped_rows(), 3);
    let hits = backend
        .adapter
        .load()
        .adapter
        .search(&[1.0, 0.0, 0.0], 3, SearchOpts::default(), None)
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].0, rid(1));
    assert!(hits[0].1 < 1e-6);
}

// Old code: replaying the journalled chunk failed the open.
#[tokio::test]
async fn open_with_snapshot_skips_bad_journalled_vectors() {
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let keyspace = format!("__vec_snap__{ID}");
    let base = adapter();
    base.upsert(rid(1), &[1.0, 0.0, 0.0]).await.unwrap();
    snapshot::dump_snapshot(&base, &info, &keyspace)
        .await
        .unwrap();
    let ops = [
        DeltaOp::Upsert(rid(2), vec![]),
        DeltaOp::Upsert(rid(3), vec![1.0, 2.0]),
        DeltaOp::Upsert(rid(4), vec![f32::INFINITY, 0.0, 0.0]),
        DeltaOp::Upsert(rid(5), vec![0.0, 1.0, 0.0]),
    ];
    let next = snapshot::read_manifest(&info, &keyspace)
        .await
        .unwrap()
        .delta_applied_upto;
    snapshot::append_delta(&info, &keyspace, next, &ops)
        .await
        .unwrap();

    let backend = backend();
    backend
        .restore_on_open(info, stored_rows().await)
        .await
        .unwrap();
    assert_eq!(backend.rebuild_count(), 0);
    assert_eq!(backend.adapter.load().adapter.len(), 2);
    let hits = backend
        .adapter
        .load()
        .adapter
        .search(&[0.0, 1.0, 0.0], 2, SearchOpts::default(), None)
        .await
        .unwrap();
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].0, rid(5));
    assert!(hits[0].1 < 1e-6);
    assert_eq!(hits[1].0, rid(1));
}

#[test]
fn nested_and_above_dim_are_refused_but_the_dim_boundary_admits() {
    let nested = InnerValue::List(vec![
        InnerValue::List(vec![InnerValue::F64(1.0)]),
        InnerValue::F64(2.0),
    ]);
    assert!(matches!(
        row_vector(&row(nested), &path(), 1),
        RowVector::Refused(_)
    ));
    assert!(matches!(
        row_vector(&row(list(&[1.0, 0.0, 0.0, 4.0])), &path(), 3),
        RowVector::Refused(_)
    ));
    assert!(matches!(
        row_vector(&row(list(&[1.0, 0.0])), &path(), 3),
        RowVector::Refused(_)
    ));
    assert_eq!(
        row_vector(&row(int_list(&[1, 0, 0])), &path(), 3),
        RowVector::Admitted(vec![1.0, 0.0, 0.0])
    );
}

// Old code: the tx planners accepted anything and staging dropped it silently.
#[tokio::test]
async fn new_rows_are_refused_but_an_unchanged_stored_one_is_not() {
    let backend = backend();
    let tx = Some(shamir_tx::TxId::new(1));
    let good = row(list(&[1.0, 0.0, 0.0]));
    for bad in bad_values() {
        let bad = row(bad);
        let error = backend.plan_insert_tx(rid(1), &bad, tx).await.unwrap_err();
        assert!(error.to_string().contains("emb_idx"), "{error}");
        assert!(backend
            .plan_update_tx(rid(1), &good, &bad, tx)
            .await
            .is_err());
        assert!(backend.plan_update_tx(rid(1), &bad, &bad, tx).await.is_ok());
    }
    assert!(backend
        .plan_insert_tx(rid(1), &row(InnerValue::Null), tx)
        .await
        .is_ok());
}

// Old code: the graph refused the whole batch on every retry.
#[tokio::test]
async fn promotion_leaves_a_bad_vector_out() {
    let backend = backend();
    let vecs = [(rid(1), vec![1.0, 0.0, 0.0]), (rid(2), vec![1.0])];
    backend.promote_graph_batch(&vecs, &[]).await.unwrap();
    assert_eq!(backend.adapter.load().adapter.len(), 1);
}

#[tokio::test]
async fn unchanged_update_leaves_the_graph_alone_but_a_change_tombstones() {
    let backend = backend();
    let deleted = || {
        backend
            .adapter
            .load()
            .adapter
            .as_hnsw_adapter()
            .unwrap()
            .deleted_count()
    };
    backend
        .plan_insert_tx(rid(1), &row(int_list(&[1, 0, 0])), None)
        .await
        .unwrap();
    assert_eq!(deleted(), 0);
    let int_row = row(int_list(&[1, 0, 0]));
    let same = row(list(&[1.0, 0.0, 0.0]));
    backend
        .plan_update_tx(rid(1), &int_row, &same, None)
        .await
        .unwrap();
    assert_eq!(deleted(), 0);
    for n in 0..3 {
        let mut next = same.clone();
        if let InnerValue::Map(fields) = &mut next {
            fields.insert(InternerKey::new(FIELD + 1), InnerValue::Int(n));
        }
        backend
            .plan_update_tx(rid(1), &same, &next, None)
            .await
            .unwrap();
    }
    assert_eq!(deleted(), 0);

    let legacy = row(InnerValue::Str("legacy".into()));
    backend
        .plan_update_tx(rid(1), &legacy, &legacy, None)
        .await
        .unwrap();
    assert_eq!(deleted(), 0);

    let short_a = row(list(&[1.0]));
    let short_b = row(list(&[1.0, 2.0]));
    assert!(backend
        .plan_update_tx(rid(1), &short_a, &short_b, None)
        .await
        .is_err());
    assert!(backend
        .plan_update_tx(rid(1), &short_b, &short_a, None)
        .await
        .is_err());
    let content_a = row(list(&[1.0, 3.0]));
    let content_b = row(list(&[1.0, 4.0]));
    assert!(backend
        .plan_update_tx(rid(1), &content_a, &content_b, None)
        .await
        .is_err());
    assert_eq!(deleted(), 0);

    let changed = row(list(&[0.0, 1.0, 0.0]));
    backend
        .plan_update_tx(rid(1), &same, &changed, None)
        .await
        .unwrap();
    assert_eq!(deleted(), 1);
}
