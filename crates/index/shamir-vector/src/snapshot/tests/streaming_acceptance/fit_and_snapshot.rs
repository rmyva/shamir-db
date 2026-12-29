//! A snapshot and the SQ8 fit (#2786): none is published across a fit, and a
//! restore ends with every record searchable or rebuilds the index.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use futures::FutureExt;
use shamir_collections::TFxSet;
use shamir_index_core::backend::IndexBackend;
use shamir_index_core::kind::{VectorMetric, VectorQuantization};
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_types::core::interner::Interner;
use shamir_types::types::record_id::RecordId;

use crate::adapter::{SearchOpts, VectorAdapter};
use crate::hnsw_adapter::{
    await_fitted, install_fit_test_hook, wait_for_fit, HnswAdapter, HnswConfig,
};
use crate::snapshot::codec::{encode_manifest, encode_sidecar, manifest_key, sidecar_key};
use crate::snapshot::legacy::decode_sidecar;
use crate::snapshot::manifest::{integrity_bytes, integrity_key};
use crate::snapshot::{
    append_delta, dump_snapshot_with_gen, finish_load, load_snapshot, read_manifest, DeltaOp,
    SnapshotError, SnapshotSidecar,
};
use crate::tests::backend::vector_restore_tests::{lcg_vec, make_backend, make_rec, rid, DIM};
use crate::vector_backend::settle_mutations;

const KS: &str = "fit-and-snapshot";

fn memory() -> Arc<dyn Store> {
    Arc::new(InMemoryStore::new())
}

fn vector(n: usize) -> Vec<f32> {
    lcg_vec(DIM as usize, n as u64 * 7 + 1)
}

fn rows(count: usize) -> Vec<(RecordId, Vec<f32>)> {
    (0..count).map(|n| (rid(n), vector(n))).collect()
}

fn adapter(quantized: bool) -> HnswAdapter {
    HnswAdapter::new_with_quantization(
        DIM,
        VectorMetric::L2,
        HnswConfig::default(),
        quantized.then_some(VectorQuantization::Sq8),
    )
}

/// Every record has its vector and a node of its own in the graph searched.
fn assert_whole(adapter: &HnswAdapter, count: usize) {
    finish_load(adapter).unwrap();
    assert_eq!(adapter.len(), count);
    let nodes: TFxSet<usize> = match adapter.hnsw_u8_handle() {
        Some(graph) => graph
            .get_point_indexation()
            .into_iter()
            .map(|point| point.get_origin_id())
            .collect(),
        None => adapter
            .hnsw_load()
            .expect("f32 graph")
            .get_point_indexation()
            .into_iter()
            .map(|point| point.get_origin_id())
            .collect(),
    };
    let mut records = 0;
    adapter.for_each_rid_to_internal(|_, internal| {
        assert!(nodes.contains(&internal), "{internal} has no graph node");
        records += 1;
    });
    assert_eq!(records, count);
}

/// Rewrite the published sidecar as a dump at another moment would have it.
async fn edit_sidecar(store: &Arc<dyn Store>, ks: &str, edit: impl FnOnce(&mut SnapshotSidecar)) {
    let manifest = read_manifest(store, ks).await.unwrap();
    let key = sidecar_key(ks, manifest.gen);
    let mut sidecar = decode_sidecar(&store.get(key.clone()).await.unwrap()).unwrap();
    edit(&mut sidecar);
    let sidecar = encode_sidecar(&sidecar).unwrap();
    let manifest = encode_manifest(&manifest).unwrap();
    let integrity = integrity_bytes(&manifest, &sidecar);
    store.set(key, sidecar.into()).await.unwrap();
    store.set(manifest_key(ks), manifest.into()).await.unwrap();
    store.set(integrity_key(ks), integrity).await.unwrap();
}

#[tokio::test]
async fn a_fit_during_the_dump_publishes_nothing() {
    let store = memory();
    let adapter = adapter(true);
    adapter.upsert_batch(&rows(255)).await.unwrap();
    dump_snapshot_with_gen(&adapter, &store, KS, 0)
        .await
        .unwrap();

    // Started on f32 and parked at its first blocking step.
    let mut dump = Box::pin(dump_snapshot_with_gen(&adapter, &store, KS, 1));
    assert!(dump.as_mut().now_or_never().is_none(), "the dump must park");
    adapter.upsert(rid(255), &vector(255)).await.unwrap();
    await_fitted(&adapter).await;
    assert!(matches!(dump.await, Err(SnapshotError::Backend(_))));

    assert_eq!(read_manifest(&store, KS).await.unwrap().gen, 0);
    assert_whole(&load_snapshot(&store, KS).await.unwrap(), 255);

    dump_snapshot_with_gen(&adapter, &store, KS, 1)
        .await
        .unwrap();
    assert_whole(&load_snapshot(&store, KS).await.unwrap(), 256);
}

#[tokio::test]
async fn no_dump_while_a_fit_runs_and_a_whole_one_after_it_failed_half_way() {
    let store = memory();
    let adapter = adapter(true);
    let hook = install_fit_test_hook(&adapter);
    hook.fail_after_publish.store(true, Ordering::Release);
    adapter.upsert_batch(&rows(256)).await.unwrap();
    hook.entered.notified().await;
    assert!(!adapter.is_quantized());
    let running = dump_snapshot_with_gen(&adapter, &store, KS, 0).await;
    assert!(matches!(running, Err(SnapshotError::Backend(_))));
    let published = read_manifest(&store, KS).await;
    assert!(matches!(published, Err(SnapshotError::NotFound)));

    hook.release.notify_one();
    wait_for_fit(&adapter).await;
    assert!(adapter.is_quantized() && adapter.f32_graph_present());
    dump_snapshot_with_gen(&adapter, &store, KS, 0)
        .await
        .unwrap();
    assert_whole(&load_snapshot(&store, KS).await.unwrap(), 256);
}

#[tokio::test]
async fn a_reopened_index_is_whole_on_both_sides_of_the_fit() {
    for count in [255, 256, 257, 513] {
        let store = memory();
        let adapter = adapter(true);
        adapter.upsert_batch(&rows(count)).await.unwrap();
        if count >= 256 {
            await_fitted(&adapter).await;
        }
        dump_snapshot_with_gen(&adapter, &store, KS, 0)
            .await
            .unwrap();
        assert_whole(&load_snapshot(&store, KS).await.unwrap(), count);
    }
}

// The dump saw the graph before a record and the maps after it.
#[tokio::test]
async fn a_record_without_a_node_or_a_code_gets_it_at_the_load() {
    for quantized in [false, true] {
        let count = if quantized { 256 } else { 40 };
        let store = memory();
        let adapter = adapter(quantized);
        adapter.upsert_batch(&rows(count)).await.unwrap();
        if quantized {
            await_fitted(&adapter).await;
        }
        dump_snapshot_with_gen(&adapter, &store, KS, 0)
            .await
            .unwrap();
        edit_sidecar(&store, KS, |sidecar| {
            sidecar.rid_to_internal.push((rid(count), count));
            // The scan of the map met this record twice.
            let twice = sidecar.rid_to_internal[0];
            sidecar.rid_to_internal.push(twice);
            sidecar.vectors.push((count, vector(count)));
            // Two more numbers were given out and never named.
            sidecar.next_id = count + 3;
        })
        .await;
        let loaded = load_snapshot(&store, KS).await.unwrap();
        assert_whole(&loaded, count + 1);
        assert_eq!(loaded.next_id_value(), count + 3, "no number is used twice");
        let found = loaded
            .search(&vector(count), 1, SearchOpts::default(), None)
            .await
            .unwrap();
        assert_eq!(found[0].0, rid(count));
    }
}

/// The table and a snapshot of it whose sidecar `edit` has changed.
async fn table_with_snapshot(
    interner: &Interner,
    index: u32,
    count: usize,
    edit: impl FnOnce(&mut SnapshotSidecar),
) -> (Arc<dyn Store>, Arc<dyn Store>, String) {
    let (info, data) = (memory(), memory());
    let ks = format!("__vec_snap__{index}");
    let adapter = adapter(false);
    adapter.upsert_batch(&rows(count)).await.unwrap();
    for (rid, vector) in rows(count) {
        let floats: Vec<f64> = vector.iter().map(|value| f64::from(*value)).collect();
        let record = make_rec(interner, &floats).to_bytes().unwrap();
        data.set(rid.0.to_vec().into(), record).await.unwrap();
    }
    dump_snapshot_with_gen(&adapter, &info, &ks, 0)
        .await
        .unwrap();
    edit_sidecar(&info, &ks, edit).await;
    (info, data, ks)
}

#[tokio::test]
async fn a_snapshot_that_lost_vectors_is_rebuilt_from_the_table() {
    let interner = Interner::new();
    let (info, data, _) = table_with_snapshot(&interner, 81, 300, |sidecar| {
        sidecar.vectors.retain(|(internal, _)| *internal >= 5);
    })
    .await;
    let backend = make_backend(&interner, 81, DIM, VectorMetric::L2);
    backend.restore_on_open(info, data).await.unwrap();
    assert_eq!(backend.rebuild_count(), 1);
    assert_whole(backend.adapter_arc().as_hnsw_adapter().unwrap(), 300);
}

// The record was being written during the dump: its delta is not absorbed.
#[tokio::test]
async fn a_record_only_the_log_has_whole_needs_no_rebuild_however_often_reopened() {
    let interner = Interner::new();
    let (info, data, ks) = table_with_snapshot(&interner, 82, 300, |sidecar| {
        sidecar.rid_map.retain(|(internal, _)| *internal != 7);
        sidecar.vectors.retain(|(internal, _)| *internal != 7);
    })
    .await;
    let record = {
        let loaded = load_snapshot(&info, &ks).await.unwrap();
        assert!(matches!(
            finish_load(&loaded),
            Err(SnapshotError::Corrupt(_))
        ));
        loaded.record_without_vector().unwrap()
    };
    let ops = [DeltaOp::Upsert(record, vector(7))];
    append_delta(&info, &ks, 0, &ops).await.unwrap();
    for _ in 0..2 {
        let backend = make_backend(&interner, 82, DIM, VectorMetric::L2);
        backend
            .restore_on_open(Arc::clone(&info), Arc::clone(&data))
            .await
            .unwrap();
        assert_eq!(backend.rebuild_count(), 0);
        assert_whole(backend.adapter_arc().as_hnsw_adapter().unwrap(), 300);
    }
}

#[test]
fn mutations_that_arrive_during_a_snapshot_stay_counted() {
    let counter = AtomicU64::new(10);
    settle_mutations(&counter, 4);
    assert_eq!(counter.load(Ordering::Relaxed), 6);
    settle_mutations(&counter, 7);
    assert_eq!(counter.load(Ordering::Relaxed), 0);
}
