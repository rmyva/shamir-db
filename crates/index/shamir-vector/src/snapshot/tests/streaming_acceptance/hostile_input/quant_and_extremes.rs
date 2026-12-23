//! Hostile-input suite, topic: zero/NaN/Inf vector bodies, quantizer
//! extremes, and writer-derived dimension/section-length extremes through
//! the full load path (ported from the #2132 fuzz lane, task #2214 round 2).
//! The former `manifest_chunk_count_u32_max` case is covered by
//! `delta_reload_hostile::snapshot_mutation_tests` (integrity-present and
//! no-integrity variants) and is not duplicated here. Harness in
//! `super::support`.

use shamir_index_core::kind::VectorMetric;

use crate::quant::quant_meta::QuantMeta;
use crate::snapshot::codec::{
    chunk_key, encode_quant_meta, encode_sidecar, manifest_key, sidecar_key, QUANT_METHOD_SQ8,
};
use crate::snapshot::legacy::decode_sidecar;
use crate::snapshot::load_snapshot;
use crate::snapshot::manifest::{integrity_bytes, integrity_key};
use crate::snapshot::{SnapshotSidecar, HNSW_RS_VERSION, SNAPSHOT_FORMAT_VERSION};

use super::support::{
    assert_load_rejects, empty_chunk, manifest_bytes, quant_manifest_bytes, quantized_entries,
    run_case, sidecar_bytes, store_with, ASYNC_CASE_TIMEOUT, DIM, KS,
};

// ===========================================================================
// Zero / NaN / Inf vector bodies: the nonfinite input itself is the asserted
// condition — no unrelated quantizer/manifest mismatch is mixed in.
// ===========================================================================

/// Decoder-level fact, directly asserted: `decode_sidecar` performs NO
/// validation, so zero, NaN and ±Inf bodies round-trip through the writer
/// AND the decoder. This pins where a nonfinite guard would have to live.
#[test]
fn decoder_accepts_zero_and_nonfinite_vector_bodies() {
    for (label, bodies) in [
        ("zeros", vec![(0, vec![0.0f32, 0.0]), (1, vec![0.0, 0.0])]),
        ("nan", vec![(0, vec![f32::NAN, 2.0]), (1, vec![3.0, 4.0])]),
        (
            "pos_inf",
            vec![(0, vec![f32::INFINITY, 2.0]), (1, vec![3.0, 4.0])],
        ),
        (
            "neg_inf",
            vec![(0, vec![f32::NEG_INFINITY, 2.0]), (1, vec![3.0, 4.0])],
        ),
    ] {
        let sidecar = sidecar_bytes(bodies, None, HNSW_RS_VERSION);
        run_case(
            &format!("decode_nonfinite_{label}"),
            None,
            None,
            &sidecar,
            || {
                let decoded = decode_sidecar(&sidecar)
                    .unwrap_or_else(|e| panic!("decoder rejected {label} bodies: {e:?}"));
                let (_, first) = &decoded.vectors[0];
                match label {
                    "zeros" => assert!(first.iter().all(|v| *v == 0.0)),
                    "nan" => assert!(first[0].is_nan()),
                    _ => assert!(first[0].is_infinite()),
                }
            },
        );
    }
    eprintln!("decode_nonfinite probe: 4 cases (zeros/nan/+inf/-inf), all decoded");
}

/// Direct typed-refusal probe on the QuantMeta validator itself: nonfinite
/// (and negative-scale) parameters and extreme/zero dimensions must be
/// rejected BY NAME before any snapshot load is attempted. `min_sq_sum`
/// recomputation never runs because `try_to_quantizer` refuses first.
#[test]
fn quant_meta_extremes_are_typed_rejections() {
    let ok = |dim: usize, mins: Vec<f32>, scales: Vec<f32>| QuantMeta {
        method: QUANT_METHOD_SQ8.to_string(),
        dim,
        mins,
        scales,
    };
    let expected = DIM as usize;
    // Extreme dimension (usize::MAX on the u64 wire field).
    let m = ok(usize::MAX, vec![0.0], vec![0.0]);
    assert_eq!(
        m.try_to_quantizer(expected).err(),
        Some("invalid quantizer dimensions")
    );
    // Zero dimension.
    let m = ok(0, Vec::new(), Vec::new());
    assert_eq!(
        m.try_to_quantizer(expected).err(),
        Some("invalid quantizer dimensions")
    );
    // Array length != declared dimension.
    let m = ok(1, vec![0.0; 2], vec![0.0]);
    assert_eq!(
        m.try_to_quantizer(expected).err(),
        Some("invalid quantizer dimensions")
    );
    // Nonfinite mins / scales, and a negative scale.
    let m = ok(expected, vec![f32::NAN, 0.0], vec![0.0, 0.0]);
    assert_eq!(
        m.try_to_quantizer(expected).err(),
        Some("invalid quantizer parameters")
    );
    let m = ok(expected, vec![0.0, 0.0], vec![f32::INFINITY, 0.0]);
    assert_eq!(
        m.try_to_quantizer(expected).err(),
        Some("invalid quantizer parameters")
    );
    let m = ok(expected, vec![0.0, 0.0], vec![-1.0, 0.0]);
    assert_eq!(
        m.try_to_quantizer(expected).err(),
        Some("invalid quantizer parameters")
    );
    eprintln!("quant_meta_extremes: 6 direct typed-rejection cases");
}

/// Writer-derived QuantMeta hostile values through the FULL load path: a
/// quantizer-consistent store whose `quantization` blob is a framed
/// `QuantMeta` with an extreme dimension — must fail with a typed error
/// before any graph load runs.
#[tokio::test]
async fn quant_meta_extreme_dim_is_rejected_before_graph_load() {
    let quant = encode_quant_meta(&QuantMeta {
        method: QUANT_METHOD_SQ8.to_string(),
        dim: usize::MAX,
        mins: vec![0.0],
        scales: vec![0.0],
    })
    .expect("quantizer metadata record encodes");
    let manifest = quant_manifest_bytes();
    let sidecar = sidecar_bytes(Vec::new(), Some(quant), HNSW_RS_VERSION);
    let store = store_with(quantized_entries(&manifest, &sidecar)).await;
    assert_load_rejects(
        "quant_meta_dim_usize_max",
        store,
        "framed QuantMeta with dim=usize::MAX against sidecar dim 2",
        Some(&sidecar),
    )
    .await;
}

/// Same path, nonfinite QuantMeta arrays: the nonfinite input itself is the
/// asserted condition (the store is otherwise fully consistent).
#[tokio::test]
async fn quant_meta_nonfinite_params_are_rejected_before_graph_load() {
    let quant = encode_quant_meta(&QuantMeta {
        method: QUANT_METHOD_SQ8.to_string(),
        dim: DIM as usize,
        mins: vec![f32::NAN, 0.0],
        scales: vec![0.0, 0.0],
    })
    .expect("quantizer metadata record encodes");
    let manifest = quant_manifest_bytes();
    let sidecar = sidecar_bytes(Vec::new(), Some(quant), HNSW_RS_VERSION);
    let store = store_with(quantized_entries(&manifest, &sidecar)).await;
    assert_load_rejects(
        "quant_meta_nan_mins",
        store,
        "framed QuantMeta with NaN in mins, consistent quantized manifest",
        Some(&sidecar),
    )
    .await;
}

/// This consistent sidecar reaches the finite-body gate before the deliberately
/// empty graph sections can be passed to the graph loader.
#[tokio::test]
async fn nan_vector_bodies_are_rejected_before_graph_load() {
    let nan_vectors = vec![(0, vec![f32::NAN, 2.0]), (1, vec![3.0, 4.0])];
    let manifest = manifest_bytes();
    let sidecar = sidecar_bytes(nan_vectors, None, HNSW_RS_VERSION);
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
    let mut handle = tokio::spawn(async move { load_snapshot(&store, KS).await });
    match tokio::time::timeout(ASYNC_CASE_TIMEOUT, &mut handle).await {
        Ok(Ok(Err(crate::snapshot::SnapshotError::Corrupt(message)))) => {
            assert_eq!(message, "non-finite vector body");
        }
        Ok(Ok(Err(error))) => panic!("unexpected snapshot refusal: {error:?}"),
        Ok(Ok(Ok(_))) => panic!("NaN vector body was accepted"),
        Ok(Err(join)) => panic!("snapshot load task failed: {join}"),
        Err(_) => {
            handle.abort();
            panic!("snapshot load timed out after {ASYNC_CASE_TIMEOUT:?}");
        }
    }
}

/// Writer-derived dimension extreme: `dim = u32::MAX` stamped by the writer
/// — the per-vector length check (`v.len() != dim`) must reject it with a
/// typed error before the graph loader runs.
#[tokio::test]
async fn dimension_u32_max_is_rejected_by_length_validation() {
    let manifest = manifest_bytes();
    let sidecar = encode_sidecar(&SnapshotSidecar {
        format_version: SNAPSHOT_FORMAT_VERSION,
        dim: u32::MAX,
        metric: VectorMetric::L2,
        ef_search: 16,
        m: 16,
        max_layer: 4,
        ef_construction: 64,
        next_id: 0,
        rid_map: Vec::new(),
        rid_to_internal: Vec::new(),
        tombstones: Vec::new(),
        vectors: vec![(0, vec![1.0, 2.0])], // length 2 != dim u32::MAX
        hnsw_rs_version: HNSW_RS_VERSION.to_string(),
        quantization: None,
        vectors_u8: Vec::new(),
        sections_crc32: 0,
        graph_len: 0,
        data_len: 0,
    })
    .expect("sidecar record encodes");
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
        "dim_u32_max",
        store,
        "sidecar dim=u32::MAX with one length-2 vector",
        Some(&sidecar),
    )
    .await;
}

/// Writer-derived section-length extreme: the sidecar DECLARES
/// `graph_len = u64::MAX` while the streamed section is empty —
/// `verify_section_len` must produce a typed error.
#[tokio::test]
async fn declared_section_len_u64_max_is_rejected() {
    let manifest = manifest_bytes();
    let sidecar = encode_sidecar(&SnapshotSidecar {
        format_version: SNAPSHOT_FORMAT_VERSION,
        dim: DIM,
        metric: VectorMetric::L2,
        ef_search: 16,
        m: 16,
        max_layer: 4,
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
        graph_len: u64::MAX,
        data_len: 0,
    })
    .expect("sidecar record encodes");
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
        "graph_len_u64_max",
        store,
        "sidecar declares graph_len=u64::MAX, streamed section is empty",
        Some(&sidecar),
    )
    .await;
}
