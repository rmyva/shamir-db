//! Hostile-input tests for the persisted snapshot reload path
//! (`load.rs load_snapshot_with_intent`): graph/data wire fields rewritten by
//! PARSING the real writer output (`graph_wire.rs`), re-crc'd at chunk and
//! sidecar level so the mutation reaches the vendored `hnsw_rs` loader
//! (read-only for this lane; see `vendor/hnsw_rs/src/hnswio.rs`). Generic
//! envelope/manifest/sidecar/chunk mutations belong to the sibling
//! `hostile_input` lane and are not duplicated here; only the reload-specific
//! sidecar bounds and the chunk-count walk are kept.
//!
//! A declared count or length is never trusted for an allocation, and the
//! loader never ends the process: both are checked with extreme values.

#![cfg(test)]

use super::super::allocation_counter::LargestWindow;
use super::graph_wire::{poke_i32, poke_u32, poke_u8, poke_usize, GraphWire};
use super::seed::{clear_integrity, install_section_mutation, snapshot_seed, KEYSPACE_SNAP};
use super::watchdog::{hex_head, run_case};
use crate::adapter::VectorAdapter;
use crate::hnsw_adapter::HnswAdapter;
use crate::snapshot::codec::{encode_manifest, encode_sidecar, manifest_key, sidecar_key};
use crate::snapshot::{
    load_snapshot, read_manifest, SnapshotError, SnapshotManifest, SnapshotSidecar,
};
use shamir_storage::types::Store;
use std::sync::Arc;

/// Refusing walks must not allocate proportionally to a declared count.
const MAX_REFUSAL_ALLOCATION: usize = 8 << 20;

async fn load_result(
    case: &str,
    input: &[u8],
    store: &Arc<dyn Store>,
) -> Result<HnswAdapter, SnapshotError> {
    run_case(case, input, load_snapshot(store, KEYSPACE_SNAP)).await
}

/// Every outcome must be the exact typed refusal; an `Ok` (silent acceptance)
/// or any other error kind fails the test with case + hex diagnostics.
fn expect_corrupt(outcome: Result<HnswAdapter, SnapshotError>, case: &str, input: &[u8]) {
    match outcome {
        Err(SnapshotError::Corrupt(_)) => {}
        Err(other) => panic!(
            "typed Corrupt refusal expected: case={case} got {other} input={}",
            hex_head(input)
        ),
        Ok(_) => panic!(
            "mutation silently accepted: case={case} input={}",
            hex_head(input)
        ),
    }
}

#[tokio::test]
async fn snapshot_seed_control_loads_decoded_values() {
    let seed = snapshot_seed().await;
    let adapter = load_snapshot(&seed.store, KEYSPACE_SNAP)
        .await
        .expect("accepted seed control must load");
    assert_eq!(
        adapter.len(),
        seed.vector_count,
        "accepted seed control: loaded index must expose exactly the seed vectors"
    );
    let manifest = read_manifest(&seed.store, KEYSPACE_SNAP)
        .await
        .expect("seed manifest must read");
    assert_eq!(manifest.gen, seed.manifest.gen);
    assert_eq!(manifest.graph_chunks, seed.manifest.graph_chunks);
    assert_eq!(manifest.data_chunks, seed.manifest.data_chunks);
}

/// Closure rewriting one reload-relevant sidecar bound field.
type SidecarMutator = Box<dyn FnOnce(&mut SnapshotSidecar)>;

/// Reload-specific sidecar bounds (load.rs:122-134: dim>0, max_layer<=16,
/// per-vector dim match). After each typed refusal the published manifest
/// must be unchanged.
#[tokio::test]
async fn snapshot_sidecar_bound_fields_refuse_state_preserved() {
    let mutations: Vec<(&'static str, SidecarMutator)> = vec![
        ("dim-zero", Box::new(|s| s.dim = 0)),
        ("dim-above", Box::new(|s| s.dim += 1)),
        ("max-layer-17", Box::new(|s| s.max_layer = 17)),
    ];
    for (label, mutate) in mutations {
        let seed = snapshot_seed().await;
        clear_integrity(&seed.store).await;
        let mut hostile_sidecar = seed.sidecar.clone();
        mutate(&mut hostile_sidecar);
        let bytes = encode_sidecar(&hostile_sidecar).expect("sidecar record encodes");
        seed.store
            .set(
                sidecar_key(KEYSPACE_SNAP, seed.manifest.gen),
                bytes.clone().into(),
            )
            .await
            .unwrap();
        let case = format!("sidecar:{label}");
        let outcome = load_result(&case, &bytes, &seed.store).await;
        expect_corrupt(outcome, &case, &bytes);
        let manifest = read_manifest(&seed.store, KEYSPACE_SNAP)
            .await
            .expect("manifest must stay readable after a refusal");
        assert_eq!(
            manifest.gen, seed.manifest.gen,
            "refusal must not alter published state: case={case}"
        );
    }
}

/// An inflated declared chunk count with the integrity companion PRESENT is
/// refused by the metadata integrity check itself (typed, before any chunk
/// walk); with it removed the chunk walk must refuse at the first missing
/// chunk inside the watchdog, without proportional allocation.
#[tokio::test]
async fn snapshot_manifest_inflated_chunk_count_refuses_without_proportional_allocation() {
    let seed = snapshot_seed().await;
    let inflated = SnapshotManifest {
        graph_chunks: u32::MAX,
        ..seed.manifest.clone()
    };
    let bytes = encode_manifest(&inflated).expect("manifest record encodes");
    seed.store
        .set(manifest_key(KEYSPACE_SNAP), bytes.clone().into())
        .await
        .unwrap();
    let case = "manifest-graph-chunks:u32max-integrity";
    let outcome = load_result(case, &bytes, &seed.store).await;
    expect_corrupt(outcome, case, &bytes);
    let seed = snapshot_seed().await;
    clear_integrity(&seed.store).await;
    let inflated = SnapshotManifest {
        graph_chunks: u32::MAX,
        ..seed.manifest.clone()
    };
    let bytes = encode_manifest(&inflated).expect("manifest record encodes");
    seed.store
        .set(manifest_key(KEYSPACE_SNAP), bytes.clone().into())
        .await
        .unwrap();
    let window = LargestWindow::start();
    let case = "manifest-graph-chunks:u32max-no-integrity";
    let outcome = load_result(case, &bytes, &seed.store).await;
    let largest = window.finish();
    expect_corrupt(outcome, case, &bytes);
    assert!(
        largest < MAX_REFUSAL_ALLOCATION,
        "reload allocated proportionally to a declared count: largest={largest} case={case}"
    );
}

/// Declared counts and lengths of the two section files, inflated: a typed
/// refusal without an allocation of the declared size.
#[tokio::test]
async fn snapshot_inflated_counts_refuse_without_proportional_allocation() {
    type Offset = fn(&GraphWire) -> usize;
    let graph_fields: [(&str, Offset); 3] = [
        ("dimension", |wire| wire.dimension),
        ("layer0-nbpoints", |wire| wire.layer0_nb_points),
        ("neighbor-count", |wire| wire.neighbor_count),
    ];
    for value in [1 << 20, u32::MAX as usize, usize::MAX] {
        for (field, offset) in graph_fields {
            let seed = snapshot_seed().await;
            let wire = GraphWire::parse(&seed.graph_bytes, &seed.data_bytes);
            let mut graph = wire.graph.clone();
            poke_usize(&mut graph, offset(&wire), value);
            install_section_mutation(&seed, &graph, &wire.data).await;
            refuse_within_budget(&format!("graph:{field}-{value}"), &graph, &seed.store).await;
        }
        let seed = snapshot_seed().await;
        let wire = GraphWire::parse(&seed.graph_bytes, &seed.data_bytes);
        let mut data = wire.data.clone();
        poke_usize(&mut data, wire.data_len, value);
        install_section_mutation(&seed, &wire.graph, &data).await;
        refuse_within_budget(&format!("data:record-len-{value}"), &data, &seed.store).await;
    }
}

async fn refuse_within_budget(case: &str, input: &[u8], store: &Arc<dyn Store>) {
    let window = LargestWindow::start();
    let outcome = load_result(case, input, store).await;
    let largest = window.finish();
    expect_corrupt(outcome, case, input);
    assert!(
        largest < MAX_REFUSAL_ALLOCATION,
        "allocated by a declared count: largest={largest} case={case}"
    );
}

/// A description that promises fewer or more coordinates than a record holds.
#[tokio::test]
async fn snapshot_description_dimension_mismatch_refuses_as_corrupt() {
    for dimension in [0, 1, 3] {
        let seed = snapshot_seed().await;
        let wire = GraphWire::parse(&seed.graph_bytes, &seed.data_bytes);
        let mut graph = wire.graph.clone();
        poke_usize(&mut graph, wire.dimension, dimension);
        install_section_mutation(&seed, &graph, &wire.data).await;
        let case = format!("graph:dimension-{dimension}");
        let outcome = load_result(&case, &graph, &seed.store).await;
        expect_corrupt(outcome, &case, &graph);
    }
}

/// A sidecar and a graph, each consistent in itself, of different dimensions.
#[tokio::test]
async fn snapshot_graph_of_another_dimension_refuses_as_corrupt() {
    let seed = snapshot_seed().await;
    clear_integrity(&seed.store).await;
    let mut sidecar = seed.sidecar.clone();
    sidecar.dim += 1;
    for (_, vector) in &mut sidecar.vectors {
        vector.push(0.0);
    }
    let bytes = encode_sidecar(&sidecar).expect("sidecar record encodes");
    seed.store
        .set(
            sidecar_key(KEYSPACE_SNAP, seed.manifest.gen),
            bytes.clone().into(),
        )
        .await
        .unwrap();
    let case = "sidecar:dimension-of-another-graph";
    let outcome = load_result(case, &bytes, &seed.store).await;
    expect_corrupt(outcome, case, &bytes);
}

/// Mutated neighbour layer id: the vendored loader indexes
/// `points_by_layer[n.p_id.0]` with bytes of the file; the panic must be
/// caught by `catch_unwind` in `load.rs` and surface as
/// a typed `Corrupt` refusal, never a test-process crash.
#[tokio::test]
async fn snapshot_neighbor_layer_id_mutation_refuses_as_corrupt() {
    let seed = snapshot_seed().await;
    let wire = GraphWire::parse(&seed.graph_bytes, &seed.data_bytes);
    let mut graph = wire.graph.clone();
    poke_u8(&mut graph, wire.neighbor_layer, 255);
    install_section_mutation(&seed, &graph, &wire.data).await;
    let case = "graph:neighbor-layer-255";
    let outcome = load_result(case, &graph, &seed.store).await;
    expect_corrupt(outcome, case, &graph);
}

/// Mutated neighbour rank (i32::MAX): out-of-range index into
/// `points_by_layer[..][rank]`, same catch_unwind -> typed Corrupt contract.
#[tokio::test]
async fn snapshot_neighbor_rank_mutation_refuses_as_corrupt() {
    let seed = snapshot_seed().await;
    let wire = GraphWire::parse(&seed.graph_bytes, &seed.data_bytes);
    let mut graph = wire.graph.clone();
    poke_i32(&mut graph, wire.neighbor_rank, i32::MAX);
    install_section_mutation(&seed, &graph, &wire.data).await;
    let case = "graph:neighbor-rank-max";
    let outcome = load_result(case, &graph, &seed.store).await;
    expect_corrupt(outcome, case, &graph);
}

/// Mutated data-record magic.
#[tokio::test]
async fn snapshot_data_magic_mutation_refuses_as_corrupt() {
    let seed = snapshot_seed().await;
    let wire = GraphWire::parse(&seed.graph_bytes, &seed.data_bytes);
    let mut data = wire.data.clone();
    poke_u32(&mut data, wire.data_magic, 0);
    install_section_mutation(&seed, &wire.graph, &data).await;
    let case = "data:magic-zeroed";
    let outcome = load_result(case, &data, &seed.store).await;
    expect_corrupt(outcome, case, &data);
}

/// Mutated data-record origin id: graph and data must agree.
#[tokio::test]
async fn snapshot_data_origin_mismatch_refuses_as_corrupt() {
    let seed = snapshot_seed().await;
    let wire = GraphWire::parse(&seed.graph_bytes, &seed.data_bytes);
    let mut data = wire.data.clone();
    poke_usize(&mut data, wire.data_origin, u64::MAX as usize);
    install_section_mutation(&seed, &wire.graph, &data).await;
    let case = "data:origin-mismatch";
    let outcome = load_result(case, &data, &seed.store).await;
    expect_corrupt(outcome, case, &data);
}
