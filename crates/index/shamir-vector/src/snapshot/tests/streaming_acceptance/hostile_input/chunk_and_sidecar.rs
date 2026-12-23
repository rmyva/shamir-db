//! Hostile-input suite, topic: chunk corruption and sidecar field validation
//! through the public load path (all rejections BEFORE the hnsw_rs graph
//! loader is invoked) (ported from the #2132 fuzz lane, task #2214 round 2).
//! Harness in `super::support`.

use shamir_index_core::kind::VectorMetric;

use crate::snapshot::codec::chunk_key;
use crate::snapshot::codec::{encode_manifest, encode_sidecar, manifest_key, sidecar_key};
use crate::snapshot::legacy::decode_sidecar;
use crate::snapshot::manifest::{integrity_bytes, integrity_key};
use crate::snapshot::{
    SnapshotManifest, SnapshotSidecar, HNSW_RS_VERSION, SNAPSHOT_FORMAT_VERSION,
};

use super::support::{
    assert_load_rejects, chunk_with, empty_chunk, manifest_bytes, run_case, sidecar_bytes,
    store_with, valid_entries, valid_vectors, DIM, KS,
};

// ===========================================================================
// Chunk corruption through the public load path
// ===========================================================================

#[tokio::test]
async fn chunk_crc32_mismatch_is_rejected() {
    let mut entries = valid_entries().await;
    entries[2] = (
        chunk_key(KS, 0, "graph", 0),
        chunk_with(0, !crc32fast::hash(&[]), Vec::new()),
    );
    let store = store_with(entries).await;
    assert_load_rejects(
        "chunk_crc_mismatch",
        store,
        "graph chunk 0: crc32 field bitwise-flipped, empty body",
        None,
    )
    .await;
}

#[tokio::test]
async fn chunk_idx_mismatch_is_rejected() {
    let mut entries = valid_entries().await;
    entries[2] = (
        chunk_key(KS, 0, "graph", 0),
        chunk_with(5, crc32fast::hash(&[]), Vec::new()),
    );
    let store = store_with(entries).await;
    assert_load_rejects(
        "chunk_idx_mismatch",
        store,
        "graph chunk stored with idx=5 where loader expects idx=0",
        None,
    )
    .await;
}

#[tokio::test]
async fn chunk_decode_garbage_is_rejected() {
    let mut entries = valid_entries().await;
    entries[2] = (chunk_key(KS, 0, "graph", 0), vec![0xffu8; 64]);
    let store = store_with(entries).await;
    assert_load_rejects(
        "chunk_garbage",
        store,
        "graph chunk 0: 64 bytes of 0xff, not a framed chunk record",
        None,
    )
    .await;
}

// ===========================================================================
// Sidecar field validation through the public load path (all fail BEFORE
// the hnsw_rs graph loader is invoked)
// ===========================================================================

#[tokio::test]
async fn vector_length_mismatch_is_rejected() {
    // load.rs: `sidecar.vectors.iter().any(|(_, v)| v.len() != dim)`.
    // (A literal dim=0 sidecar cannot be produced through the public writer
    // helpers here without hand-editing bytes; the per-vector length arm of
    // the SAME validation check is exercised instead — same source line.)
    let manifest = manifest_bytes();
    let bad_vectors = vec![(0, vec![1.0]), (1, vec![1.0])]; // len != dim=2
    let sidecar = sidecar_bytes(bad_vectors, None, HNSW_RS_VERSION);
    let store = store_with(vec![
        (manifest_key(KS), manifest.clone()),
        (sidecar_key(KS, 0), sidecar.clone()),
        (chunk_key(KS, 0, "graph", 0), empty_chunk()),
        (chunk_key(KS, 0, "data", 0), empty_chunk()),
        (
            integrity_key(KS),
            integrity_bytes(&manifest, &sidecar).to_vec(),
        ),
    ])
    .await;
    assert_load_rejects(
        "vector_len_mismatch",
        store,
        "sidecar vectors of length 1 vs declared dim 2",
        Some(&sidecar),
    )
    .await;
}

#[test]
fn decoder_accepts_valid_sidecar_without_semantic_validation() {
    // Semantic caps (dim/m/max_layer/ef_construction/NaN guards) live ONLY
    // in `load_snapshot_with_intent` (load.rs); `decode_sidecar` performs
    // NO validation. Pinned so hostile rejections are known to come from
    // the load path, not the decoder.
    let sidecar = sidecar_bytes(valid_vectors(), None, HNSW_RS_VERSION);
    run_case("decode_no_validation", None, None, &sidecar, || {
        assert!(decode_sidecar(&sidecar).is_ok());
    });
}

#[tokio::test]
async fn max_layer_over_cap_is_rejected() {
    // load.rs cap: `max_layer > 16`. Reach it via the writer seed: rebuild a
    // sidecar with max_layer=17 through the writer struct (never hand-edit
    // serialized bytes).
    let sidecar = encode_sidecar(&SnapshotSidecar {
        format_version: SNAPSHOT_FORMAT_VERSION,
        dim: DIM,
        metric: VectorMetric::L2,
        ef_search: 16,
        m: 16,
        max_layer: 17, // over the `max_layer > 16` cap
        ef_construction: 64,
        next_id: 0,
        rid_map: Vec::new(),
        rid_to_internal: Vec::new(),
        tombstones: Vec::new(),
        vectors: Vec::new(),
        hnsw_rs_version: HNSW_RS_VERSION.to_string(),
        quantization: None,
        vectors_u8: Vec::new(),
        sections_crc32: 0,
        graph_len: 0,
        data_len: 0,
    })
    .expect("sidecar record encodes");
    let manifest = manifest_bytes();
    let store = store_with(vec![
        (manifest_key(KS), manifest.clone()),
        (sidecar_key(KS, 0), sidecar.clone()),
        (chunk_key(KS, 0, "graph", 0), empty_chunk()),
        (chunk_key(KS, 0, "data", 0), empty_chunk()),
        (
            integrity_key(KS),
            integrity_bytes(&manifest, &sidecar).to_vec(),
        ),
    ])
    .await;
    assert_load_rejects(
        "max_layer_over_cap",
        store,
        "sidecar max_layer=17 over the load-path cap of 16",
        Some(&sidecar),
    )
    .await;
}

/// Quantizer present in the sidecar but the manifest declares NO quantized
/// sections (count mismatch).
#[tokio::test]
async fn quantizer_manifest_mismatch_is_rejected() {
    let manifest = manifest_bytes(); // qgraph_chunks == 0
    let sidecar = sidecar_bytes(Vec::new(), Some(vec![0xffu8; 16]), HNSW_RS_VERSION);
    let store = store_with(vec![
        (manifest_key(KS), manifest.clone()),
        (sidecar_key(KS, 0), sidecar.clone()),
        (chunk_key(KS, 0, "graph", 0), empty_chunk()),
        (chunk_key(KS, 0, "data", 0), empty_chunk()),
        (
            integrity_key(KS),
            integrity_bytes(&manifest, &sidecar).to_vec(),
        ),
    ])
    .await;
    assert_load_rejects(
        "quantizer_manifest_mismatch",
        store,
        "quantizer blob present but manifest declares no quantized sections",
        Some(&sidecar),
    )
    .await;
}

/// Orphan quantized sections declared without a quantizer blob.
#[tokio::test]
async fn orphan_quantized_sections_are_rejected() {
    let manifest = encode_manifest(&SnapshotManifest {
        format_version: SNAPSHOT_FORMAT_VERSION,
        gen: 0,
        graph_chunks: 1,
        data_chunks: 1,
        qgraph_chunks: 1,
        qdata_chunks: 1,
        basename: "shamir".to_string(),
        qbasename: "shamirq".to_string(),
        delta_applied_upto: 0,
    })
    .expect("manifest record encodes");
    let sidecar = sidecar_bytes(Vec::new(), None, HNSW_RS_VERSION);
    let store = store_with(vec![
        (manifest_key(KS), manifest.clone()),
        (sidecar_key(KS, 0), sidecar.clone()),
        (chunk_key(KS, 0, "graph", 0), empty_chunk()),
        (chunk_key(KS, 0, "data", 0), empty_chunk()),
        (
            integrity_key(KS),
            integrity_bytes(&manifest, &sidecar).to_vec(),
        ),
    ])
    .await;
    assert_load_rejects(
        "orphan_quant_sections",
        store,
        "manifest declares quantized sections, sidecar has no quantizer blob",
        Some(&sidecar),
    )
    .await;
}

/// Garbage quantizer blob with CONSISTENT quantized declarations: must fail
/// at QuantMeta decode, before any graph loader runs.
#[tokio::test]
async fn garbage_quantizer_blob_is_rejected() {
    let manifest = encode_manifest(&SnapshotManifest {
        format_version: SNAPSHOT_FORMAT_VERSION,
        gen: 0,
        graph_chunks: 1,
        data_chunks: 1,
        qgraph_chunks: 1,
        qdata_chunks: 1,
        basename: "shamir".to_string(),
        qbasename: "shamirq".to_string(),
        delta_applied_upto: 0,
    })
    .expect("manifest record encodes");
    let sidecar = sidecar_bytes(Vec::new(), Some(vec![0xffu8; 32]), HNSW_RS_VERSION);
    let store = store_with(vec![
        (manifest_key(KS), manifest.clone()),
        (sidecar_key(KS, 0), sidecar.clone()),
        (chunk_key(KS, 0, "graph", 0), empty_chunk()),
        (chunk_key(KS, 0, "data", 0), empty_chunk()),
        (chunk_key(KS, 0, "qgraph", 0), empty_chunk()),
        (chunk_key(KS, 0, "qdata", 0), empty_chunk()),
        (
            integrity_key(KS),
            integrity_bytes(&manifest, &sidecar).to_vec(),
        ),
    ])
    .await;
    assert_load_rejects(
        "quantizer_blob_garbage",
        store,
        "quantizer blob: 32 bytes of 0xff, not a framed quantizer record",
        Some(&sidecar),
    )
    .await;
}

/// Reserved basename (`CON`) through the public load path.
#[tokio::test]
async fn reserved_basename_is_rejected() {
    let manifest = encode_manifest(&SnapshotManifest {
        format_version: SNAPSHOT_FORMAT_VERSION,
        gen: 0,
        graph_chunks: 1,
        data_chunks: 1,
        qgraph_chunks: 0,
        qdata_chunks: 0,
        basename: "CON".to_string(),
        qbasename: String::new(),
        delta_applied_upto: 0,
    })
    .expect("manifest record encodes");
    let sidecar = sidecar_bytes(Vec::new(), None, HNSW_RS_VERSION);
    let store = store_with(vec![
        (manifest_key(KS), manifest.clone()),
        (sidecar_key(KS, 0), sidecar.clone()),
        (chunk_key(KS, 0, "graph", 0), empty_chunk()),
        (chunk_key(KS, 0, "data", 0), empty_chunk()),
        (
            integrity_key(KS),
            integrity_bytes(&manifest, &sidecar).to_vec(),
        ),
    ])
    .await;
    assert_load_rejects(
        "reserved_basename",
        store,
        "manifest basename is the Windows reserved name CON",
        Some(&manifest),
    )
    .await;
}

/// Path-traversal basename (`..\evil`) through the public load path.
#[tokio::test]
async fn traversal_basename_is_rejected() {
    let manifest = encode_manifest(&SnapshotManifest {
        format_version: SNAPSHOT_FORMAT_VERSION,
        gen: 0,
        graph_chunks: 1,
        data_chunks: 1,
        qgraph_chunks: 0,
        qdata_chunks: 0,
        basename: "..\\evil".to_string(),
        qbasename: String::new(),
        delta_applied_upto: 0,
    })
    .expect("manifest record encodes");
    let sidecar = sidecar_bytes(Vec::new(), None, HNSW_RS_VERSION);
    let store = store_with(vec![
        (manifest_key(KS), manifest.clone()),
        (sidecar_key(KS, 0), sidecar.clone()),
        (chunk_key(KS, 0, "graph", 0), empty_chunk()),
        (chunk_key(KS, 0, "data", 0), empty_chunk()),
        (
            integrity_key(KS),
            integrity_bytes(&manifest, &sidecar).to_vec(),
        ),
    ])
    .await;
    assert_load_rejects(
        "traversal_basename",
        store,
        "manifest basename contains a path-traversal component",
        Some(&manifest),
    )
    .await;
}

/// Foreign `hnsw_rs` version stamped by the writer seed: the loader MUST
/// refuse before handing bytes to `HnswIo` (whose parser panics on unknown
/// formats — load.rs guards this with an explicit version comparison).
#[tokio::test]
async fn foreign_hnsw_rs_version_is_rejected_before_graph_load() {
    let manifest = manifest_bytes();
    let sidecar = sidecar_bytes(valid_vectors(), None, "0.3.4");
    let store = store_with(vec![
        (manifest_key(KS), manifest.clone()),
        (sidecar_key(KS, 0), sidecar.clone()),
        (chunk_key(KS, 0, "graph", 0), empty_chunk()),
        (chunk_key(KS, 0, "data", 0), empty_chunk()),
        (
            integrity_key(KS),
            integrity_bytes(&manifest, &sidecar).to_vec(),
        ),
    ])
    .await;
    assert_load_rejects(
        "hnsw_rs_version_foreign",
        store,
        "sidecar stamps hnsw_rs version 0.3.4, loader requires 0.3.5",
        Some(&sidecar),
    )
    .await;
}
