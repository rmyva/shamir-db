//! #2636 — `trigger_snapshot_check` compaction trigger tests: guard,
//! threshold boundaries, reservation mutual exclusion and recovery.

use super::basic::{random_vec, rid};
use crate::adapter::VectorAdapter;
use crate::hnsw_adapter::{HnswAdapter, HnswConfig};
use crate::snapshot;
use crate::vector_backend::VectorBackend;
use shamir_index_core::backend::IndexBackend;
use shamir_index_core::descriptor::IndexDescriptor;
use shamir_index_core::kind::{
    IndexKind, VectorBackendRef, VectorConfig, VectorMetric, VectorQuantization,
};
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_types::core::interner::{Interner, TouchInd};
use shamir_types::types::record_id::RecordId;
use smallvec::SmallVec;
use std::sync::Arc;
use std::time::Duration;

// Deterministic trigger-guard tests: no sleeps.

const COMPACTION_HANG: Duration = Duration::from_secs(10);

async fn wait_compaction_done(backend: &VectorBackend) {
    let idle = tokio::time::timeout(COMPACTION_HANG, async {
        while backend.compaction_in_flight_for_test() {
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert!(idle.is_ok(), "compaction task hung");
}

const CHURN_ID_BASE: u32 = 100;

fn churn_backend(
    id: u32,
    quantization: Option<VectorQuantization>,
) -> (VectorBackend, Arc<dyn Store>) {
    let interner = Interner::new();
    let intern = |s: &str| match interner.touch_ind(s).unwrap() {
        TouchInd::Exists(k) | TouchInd::New(k) => k.id(),
    };
    let info_store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let desc = IndexDescriptor::new(
        id,
        format!("vec_idx_{id}"),
        intern(&format!("vec_idx_{id}")),
        SmallVec::new(),
        IndexKind::Vector(Box::new(VectorConfig {
            dim: 3,
            metric: VectorMetric::L2,
            backend: VectorBackendRef::InProcessHnsw {
                ef_construct: 200,
                m: 16,
            },
            quantization,
        })),
    );
    let adapter: Arc<dyn VectorAdapter> = Arc::new(HnswAdapter::new_with_quantization(
        3,
        VectorMetric::L2,
        HnswConfig {
            max_elements: 256,
            ..Default::default()
        },
        quantization,
    ));
    let backend = VectorBackend::new(desc, vec![intern("embedding")], adapter, None);
    backend.set_compaction_thresholds_for_test(0.5, 8);
    (backend, info_store)
}

async fn churn(backend: &VectorBackend, n: u16, d: u16) {
    for k in 0..n {
        let a = backend.adapter_arc();
        a.upsert(rid(k), &random_vec(3, k as u64)).await.unwrap();
    }
    for k in 0..d {
        let a = backend.adapter_arc();
        a.delete(rid(k)).await.unwrap();
    }
    let a = backend.adapter_arc();
    let hnsw = a.as_hnsw_adapter().unwrap();
    assert_eq!(hnsw.deleted_count(), d as usize);
    assert_eq!(hnsw.live_count(), (n - d) as usize);
}

/// #2636 regression — the production engine commit path
/// (`trigger_snapshot_check`) must run compaction on a SMALL graph: nine
/// tombstones out of twelve exceeds `min_live = 8` by deleted count while
/// live (3) is below it. Red on the old code: no-op trigger, no manifest.
#[tokio::test]
async fn trait_snapshot_trigger_runs_compaction_on_small_churned_graph() {
    const ID: u32 = 44;
    let (backend, info_store) = churn_backend(ID, None);
    churn(&backend, 12, 9).await;
    backend.trigger_snapshot_check(&info_store);
    assert!(backend.compaction_in_flight_for_test());
    wait_compaction_done(&backend).await;
    assert!(
        !backend.snapshot_in_flight_for_test(),
        "reservation cleared"
    );
    let keyspace = format!("__vec_snap__{ID}");
    snapshot::read_manifest(&info_store, &keyspace)
        .await
        .expect("post-compaction snapshot manifest missing");
    let adapter = backend.adapter_arc();
    let hnsw = adapter.as_hnsw_adapter().unwrap();
    assert_eq!(hnsw.deleted_count(), 0, "tombstones compacted away");
    assert_eq!(hnsw.live_count(), 3, "live vectors survived");
}

/// SQ8-configured graphs are skipped by the trigger: the quantizer's fit
/// can start while the live set is scanned. Red on the old code.
#[tokio::test]
async fn trigger_skips_sq8_configured_graph() {
    let (backend, info_store) = churn_backend(CHURN_ID_BASE, Some(VectorQuantization::Sq8));
    churn(&backend, 12, 9).await;
    backend.trigger_snapshot_check(&info_store);
    assert!(
        !backend.compaction_in_flight_for_test(),
        "SQ8-configured graph must not enter compaction via the trigger"
    );
    let a = backend.adapter_arc();
    let hnsw = a.as_hnsw_adapter().unwrap();
    assert_eq!(hnsw.deleted_count(), 9, "tombstones untouched");
    assert_eq!(hnsw.live_count(), 3, "live set untouched");
}

/// Zero tombstones never fire compaction, even above the ratio threshold.
#[tokio::test]
async fn trigger_ignores_zero_deleted() {
    let (backend, info_store) = churn_backend(CHURN_ID_BASE + 1, None);
    // Ratio threshold 0.0: only the zero-tombstone guard may skip.
    backend.set_compaction_thresholds_for_test(0.0, 8);
    churn(&backend, 12, 0).await;
    backend.trigger_snapshot_check(&info_store);
    assert!(
        !backend.compaction_in_flight_for_test(),
        "no tombstones: compaction must not fire"
    );
}

/// Deleted == min_live fires; min_live - 1 with live < min_live does not.
#[tokio::test]
async fn trigger_boundary_at_deleted_min_live() {
    // 8 deleted of 12: ratio 0.667 >= 0.5, deleted 8 >= min_live 8 -> fires.
    let (backend, info_store) = churn_backend(CHURN_ID_BASE + 2, None);
    churn(&backend, 12, 8).await;
    backend.trigger_snapshot_check(&info_store);
    assert!(
        backend.compaction_in_flight_for_test(),
        "deleted == min_live must fire"
    );
    wait_compaction_done(&backend).await;

    // 7 deleted of 12: ratio ok but live 5 < 8 and deleted 7 < 8 -> skip.
    let (backend, info_store) = churn_backend(CHURN_ID_BASE + 3, None);
    churn(&backend, 12, 7).await;
    backend.trigger_snapshot_check(&info_store);
    assert!(
        !backend.compaction_in_flight_for_test(),
        "deleted == min_live - 1 with live < min_live must not fire"
    );
}

/// Large tombstone pile with a ratio below the threshold must NOT fire:
/// all three conditions are required; red on the round-1 code.
#[tokio::test]
async fn trigger_low_ratio_large_churn_does_not_fire() {
    let (backend, info_store) = churn_backend(CHURN_ID_BASE + 4, None);
    // 18 deleted of 40: deleted >> min_live 8, but ratio 0.45 < 0.5.
    churn(&backend, 40, 18).await;
    backend.trigger_snapshot_check(&info_store);
    assert!(
        !backend.compaction_in_flight_for_test(),
        "ratio below threshold must veto despite large tombstone pile"
    );
    let a = backend.adapter_arc();
    let hnsw = a.as_hnsw_adapter().unwrap();
    assert_eq!(hnsw.deleted_count(), 18, "tombstones must be untouched");
}

/// Empty graph: the trigger must be a no-op.
#[tokio::test]
async fn trigger_empty_graph_is_noop() {
    let (backend, info_store) = churn_backend(CHURN_ID_BASE + 6, None);
    churn(&backend, 0, 0).await;
    backend.trigger_snapshot_check(&info_store);
    assert!(!backend.compaction_in_flight_for_test());
}

/// Mutual exclusion: while the triggered compaction holds the common
/// reservation (task not yet polled here), `snapshot_now` skips; the
/// manifest appears only after the compaction finishes.
#[tokio::test]
async fn snapshot_now_skips_while_compaction_reserved() {
    let (backend, info_store) = churn_backend(CHURN_ID_BASE + 7, None);
    churn(&backend, 12, 9).await;
    backend.trigger_snapshot_check(&info_store);
    assert!(backend.compaction_in_flight_for_test());
    assert!(backend.snapshot_in_flight_for_test());

    backend.snapshot_now(&info_store).await.unwrap();
    let keyspace = format!("__vec_snap__{}", CHURN_ID_BASE + 7);
    assert!(
        snapshot::read_manifest(&info_store, &keyspace)
            .await
            .is_err(),
        "no manifest while compaction holds the reservation"
    );

    wait_compaction_done(&backend).await;
    assert!(!backend.snapshot_in_flight_for_test());
    snapshot::read_manifest(&info_store, &keyspace)
        .await
        .expect("post-compaction manifest missing");
}

/// Repeated update/delete churn: every round triggers compaction and is
/// checked in place — survivors only, no tombstones, latest vectors, and
/// the physical node count stays bounded (`get_nb_point`, not just the
/// logical live set).
#[tokio::test]
async fn repeated_churn_compacts_to_actual_survivors() {
    let (backend, info_store) = churn_backend(CHURN_ID_BASE + 5, None);
    backend.set_compaction_thresholds_for_test(0.2, 8);
    for round in 0..3u16 {
        for k in 0..12u16 {
            let a = backend.adapter_arc();
            a.upsert(rid(k), &random_vec(3, (round * 31 + k) as u64))
                .await
                .unwrap();
        }
        for k in 0..9u16 {
            let a = backend.adapter_arc();
            a.delete(rid(k)).await.unwrap();
        }

        backend.trigger_snapshot_check(&info_store);
        assert!(backend.compaction_in_flight_for_test(), "round {round}");
        wait_compaction_done(&backend).await;

        let expected: Vec<(RecordId, Vec<f32>)> = (9u16..12u16)
            .map(|k| (rid(k), random_vec(3, (round * 31 + k) as u64)))
            .collect();
        let adapter = backend.adapter_arc();
        let hnsw = adapter.as_hnsw_adapter().unwrap();
        assert_eq!(hnsw.deleted_count(), 0, "round {round}: tombstones gone");
        assert_eq!(
            hnsw.hnsw_load().unwrap().get_nb_point(),
            expected.len(),
            "round {round}: physical node count bounded"
        );
        let live = hnsw.collect_live_vectors();
        assert_eq!(live.len(), expected.len(), "round {round}: survivors only");
        for (r, v) in &expected {
            let found = live.iter().find(|(rid, _)| rid == r);
            assert_eq!(found.map(|(_, lv)| lv), Some(v), "round {round}: rid {r:?}");
        }
    }
}

/// Ratio threshold independent of `min_live`: exactly at the threshold
/// fires, below it does not, and `live == min_live` does not veto.
#[tokio::test]
async fn trigger_ratio_boundary_and_min_live_independence() {
    // 2/12 ~ 0.167 < 0.25: no fire, nothing else vetoing.
    let (b, info) = churn_backend(CHURN_ID_BASE + 8, None);
    b.set_compaction_thresholds_for_test(0.25, 8);
    churn(&b, 12, 2).await;
    b.trigger_snapshot_check(&info);
    assert!(!b.compaction_in_flight_for_test(), "below threshold");

    // 3/12 = 0.25 exactly: fires (>= boundary), live 9 > min_live 8.
    let (b, info) = churn_backend(CHURN_ID_BASE + 9, None);
    b.set_compaction_thresholds_for_test(0.25, 8);
    churn(&b, 12, 3).await;
    b.trigger_snapshot_check(&info);
    assert!(
        b.compaction_in_flight_for_test(),
        "ratio exactly at threshold"
    );
    wait_compaction_done(&b).await;

    // 4/12 ~ 0.333 with live 8 == min_live: still fires — the veto is
    // `live < min_live`, independent of the ratio check.
    let (b, info) = churn_backend(CHURN_ID_BASE + 10, None);
    b.set_compaction_thresholds_for_test(0.25, 8);
    churn(&b, 12, 4).await;
    b.trigger_snapshot_check(&info);
    assert!(
        b.compaction_in_flight_for_test(),
        "live == min_live must not veto"
    );
    wait_compaction_done(&b).await;
}

/// All-deleted recovery: the vendor `file_dump` FAILS on a 0-point graph
/// ("entry point not initialized", vendor hnswio.rs:1337), so the nested
/// post-compaction snapshot errors and the manifest gen must stay UNCHANGED.
/// The compacted target is still physically empty; on reopen the PREVIOUS
/// snapshot (8 rows) replays plus the logged deletes, yielding 8 tombstones
/// (deleted_count = 8) and zero resurrection; later inserts snapshot + open.
#[tokio::test]
async fn all_deleted_compaction_keeps_manifest_and_replays_deletes() {
    const ID: u32 = CHURN_ID_BASE + 11;
    let (backend, info) = churn_backend(ID, None);
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let keyspace = format!("__vec_snap__{ID}");
    churn(&backend, 8, 0).await;
    backend.snapshot_now(&info).await.unwrap();
    let gen0 = snapshot::read_manifest(&info, &keyspace).await.unwrap().gen;

    // Log the deletes, apply them in memory, ack the delta.
    let rids: Vec<RecordId> = (0..8u16).map(rid).collect();
    let idx = backend
        .append_vector_delta(&info, &[], &rids)
        .await
        .unwrap()
        .expect("delete-only delta writes a chunk");
    let adapter = backend.adapter_arc();
    let hnsw = adapter.as_hnsw_adapter().unwrap();
    for r in &rids {
        hnsw.delete(*r).await.unwrap();
    }
    backend.mark_delta_applied(idx);

    backend.trigger_snapshot_check(&info);
    assert!(backend.compaction_in_flight_for_test());
    wait_compaction_done(&backend).await;
    assert!(
        !backend.snapshot_in_flight_for_test(),
        "reservation cleared even though the empty dump failed"
    );
    // Post-cutover adapter: physically empty graph.
    let adapter = backend.adapter_arc();
    let hnsw = adapter.as_hnsw_adapter().unwrap();
    assert_eq!(hnsw.deleted_count(), 0);
    assert_eq!(hnsw.live_count(), 0);
    assert_eq!(
        hnsw.hnsw_load().unwrap().get_nb_point(),
        0,
        "compacted graph must be physically empty"
    );
    let gen1 = snapshot::read_manifest(&info, &keyspace).await.unwrap().gen;
    assert_eq!(gen1, gen0, "empty-graph dump fails: manifest unchanged");

    // Reopen: the PREVIOUS snapshot replays 8 rows, then the logged deletes
    // replay as tombstones — deleted_count 8, no resurrection.
    let (backend2, _i2) = churn_backend(ID, None);
    backend2
        .restore_on_open(Arc::clone(&info), Arc::clone(&data))
        .await
        .unwrap();
    assert_eq!(backend2.rebuild_count(), 0);
    let adapter2 = backend2.adapter_arc();
    let hnsw2 = adapter2.as_hnsw_adapter().unwrap();
    assert_eq!(hnsw2.deleted_count(), 8, "logged deletes replayed");
    assert_eq!(hnsw2.live_count(), 0);
    for r in &rids {
        assert!(!hnsw2.contains_rid(r), "no resurrection of {r:?}");
    }

    // A later insert still snapshots and reopens (non-empty dump succeeds).
    hnsw2.upsert(rid(100), &random_vec(3, 100)).await.unwrap();
    backend2.snapshot_now(&info).await.unwrap();
    let (backend3, _i3) = churn_backend(ID, None);
    backend3.restore_on_open(info, data).await.unwrap();
    assert_eq!(backend3.rebuild_count(), 0);
    let adapter3 = backend3.adapter_arc();
    let hnsw3 = adapter3.as_hnsw_adapter().unwrap();
    assert!(hnsw3.contains_rid(&rid(100)));
    assert_eq!(hnsw3.live_count(), 1);
    for r in &rids {
        assert!(!hnsw3.contains_rid(r), "no resurrection of {r:?}");
    }
}

/// While the snapshot task owns the reservation, the compaction trigger
/// fails its CAS and only loses the flag; the retry then compacts.
#[tokio::test]
async fn snapshot_first_rejects_compaction_then_retries() {
    const ID: u32 = CHURN_ID_BASE + 13;
    let (backend, info) = churn_backend(ID, None);
    churn(&backend, 12, 9).await;
    // Compaction vetoed: live 3 < min_live 100. Snapshot threshold 0: fires.
    backend.set_compaction_thresholds_for_test(0.5, 100);
    backend.set_snapshot_threshold_for_test(0);
    backend.trigger_snapshot_check(&info);
    assert!(
        backend.snapshot_in_flight_for_test(),
        "snapshot owns the reservation"
    );
    assert!(
        !backend.compaction_in_flight_for_test(),
        "compaction vetoed by min_live"
    );
    // Compaction eligible again, but the snapshot holds the reservation.
    backend.set_compaction_thresholds_for_test(0.5, 8);
    backend.trigger_compaction_check(&info);
    assert!(
        backend.snapshot_in_flight_for_test(),
        "snapshot keeps the reservation"
    );
    assert!(
        !backend.compaction_in_flight_for_test(),
        "compaction lost the CAS"
    );
    let snapshot_done = tokio::time::timeout(COMPACTION_HANG, async {
        while backend.snapshot_in_flight_for_test() {
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert!(snapshot_done.is_ok(), "snapshot task hung");
    let keyspace = format!("__vec_snap__{ID}");
    snapshot::read_manifest(&info, &keyspace)
        .await
        .expect("snapshot manifest missing after the snapshot task");

    // Retry: direct trigger after the snapshot cleared the flag.
    backend.trigger_compaction_check(&info);
    assert!(backend.compaction_in_flight_for_test(), "retry fires");
    wait_compaction_done(&backend).await;
    let adapter = backend.adapter_arc();
    let hnsw = adapter.as_hnsw_adapter().unwrap();
    assert_eq!(
        hnsw.hnsw_load().unwrap().get_nb_point(),
        3,
        "compacted graph physically holds only the survivors"
    );
}

/// Pre-first-poll guard regression: dropping the runtime before the spawned
/// compaction task is ever polled must still clear both reservation flags —
/// the guards are built before the spawn, so runtime shutdown runs their
/// Drop. Red on round-1 code, which built the guards inside the task.
#[test]
fn reservation_guards_clear_when_task_never_polled() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let (backend, info) = churn_backend(CHURN_ID_BASE + 12, None);
    rt.block_on(async {
        churn(&backend, 12, 9).await;
        backend.trigger_snapshot_check(&info);
        assert!(backend.compaction_in_flight_for_test());
    });
    drop(rt);
    assert!(!backend.compaction_in_flight_for_test(), "guard cleared");
    assert!(!backend.snapshot_in_flight_for_test(), "guard cleared");
}
