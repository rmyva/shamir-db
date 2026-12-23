//! Seed producers: every hostile-input byte string originates from this
//! crate's real writers (`append_delta`, `dump_snapshot_with_gen`, the codec's
//! record encoders) and is read back through the crate's real readers. No
//! hand-typed byte encodings.

#![cfg(test)]

use crate::adapter::VectorAdapter;
use crate::hnsw_adapter::{HnswAdapter, HnswConfig};
use crate::snapshot::codec::{
    chunk_key, decode_chunk_record, encode_chunk_record, encode_sidecar, manifest_key, sidecar_key,
    ChunkHeader,
};
use crate::snapshot::legacy::{decode_manifest, decode_sidecar};
use crate::snapshot::manifest::integrity_key;
use crate::snapshot::{
    dump_snapshot_with_gen, DeltaOp, SnapshotError, SnapshotManifest, SnapshotSidecar,
};
use bytes::Bytes;
use futures::StreamExt;
use shamir_index_core::kind::VectorMetric;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{KvOp, RecordKey, Store};
use shamir_types::types::record_id::RecordId;
use std::sync::Arc;

pub(super) const KEYSPACE_DELTA: &str = "delta_hostile";
pub(super) const KEYSPACE_SNAP: &str = "snap_hostile";
const DIM: usize = 2;
const VECTOR_COUNT: usize = 4;

pub(super) fn rid(n: u8) -> RecordId {
    let mut bytes = [0; 16];
    bytes[15] = n;
    RecordId(bytes)
}

/// The canonical delta seed: three real ops (two dim-2 upserts, one delete).
pub(super) fn seed_ops() -> Vec<DeltaOp> {
    vec![
        DeltaOp::Upsert(rid(1), vec![1.0, 2.0]),
        DeltaOp::Upsert(rid(2), vec![3.5, -4.25]),
        DeltaOp::Delete(rid(1)),
    ]
}

/// Decode through the production delta-chunk decoder (`load.rs`
/// `decode_delta_chunk`, the `SVD1` framed postcard record).
pub(super) fn decode_delta(bytes: &[u8]) -> Result<Vec<DeltaOp>, SnapshotError> {
    crate::snapshot::decode_delta_chunk_for_test(bytes)
}

pub(super) fn ops_equal(expected: &[DeltaOp], actual: &[DeltaOp]) -> bool {
    expected.len() == actual.len()
        && expected.iter().zip(actual).all(|(e, a)| match (e, a) {
            (DeltaOp::Upsert(er, ev), DeltaOp::Upsert(ar, av)) => er == ar && ev == av,
            (DeltaOp::Delete(er), DeltaOp::Delete(ar)) => er == ar,
            _ => false,
        })
}

/// A ONE-op delta seed. Every declared-length varint in it is followed only by
/// that op's own payload, so an inflated count cannot consume a later field:
/// the decoder must hit end-of-input, not reinterpret a shifted stream.
pub(super) async fn single_op_delta_seed() -> (RecordKey, Vec<u8>, Vec<DeltaOp>) {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let ops = vec![DeltaOp::Upsert(rid(5), vec![1.5, -2.5])];
    crate::snapshot::append_delta(&store, KEYSPACE_DELTA, 0, &ops)
        .await
        .unwrap();
    let bytes = delta_chunk_bytes(&store, KEYSPACE_DELTA, 0)
        .await
        .expect("delta seed chunk missing");
    let key = delta_keys(&store, KEYSPACE_DELTA)
        .await
        .into_iter()
        .next()
        .expect("delta seed key missing");
    (key, bytes, ops)
}

/// Write the seed chunk with the real writer (`append_delta`) and read the
/// stored record back through the production prefix scan.
pub(super) async fn delta_chunk_seed() -> (RecordKey, Vec<u8>) {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    crate::snapshot::append_delta(&store, KEYSPACE_DELTA, 0, &seed_ops())
        .await
        .unwrap();
    let bytes = delta_chunk_bytes(&store, KEYSPACE_DELTA, 0)
        .await
        .expect("delta seed chunk missing");
    let key = delta_keys(&store, KEYSPACE_DELTA)
        .await
        .into_iter()
        .next()
        .expect("delta seed key missing");
    (key, bytes)
}

/// Every stored delta-chunk key under `keyspace`, in scan (numeric) order.
pub(super) async fn delta_keys(store: &Arc<dyn Store>, keyspace: &str) -> Vec<RecordKey> {
    let prefix = Bytes::from(format!("{keyspace}.delta."));
    let mut stream = store.scan_prefix_stream(prefix, 64);
    let mut out = Vec::new();
    while let Some(item) = stream.next().await {
        for (key, _) in item.expect("delta scan error") {
            out.push(key);
        }
    }
    out
}

/// Stored bytes of delta chunk `idx`, read back through the production scan.
pub(super) async fn delta_chunk_bytes(
    store: &Arc<dyn Store>,
    keyspace: &str,
    idx: u64,
) -> Option<Vec<u8>> {
    let suffix = format!("{idx:010}");
    let prefix = Bytes::from(format!("{keyspace}.delta."));
    let mut stream = store.scan_prefix_stream(prefix, 64);
    while let Some(item) = stream.next().await {
        for (key, value) in item.expect("delta scan error") {
            if key.as_ref().ends_with(suffix.as_bytes()) {
                return Some(value.to_vec());
            }
        }
    }
    None
}

/// Wire offsets inside the persisted delta chunk, derived from the ENCODER's
/// own output (postcard widths of the seed payload and of its first op), never
/// from hand-computed layout constants. Every offset is proven against the
/// real stored bytes before it may be mutated.
///
/// Postcard varints drive these widths, so the derivation asks the encoder for
/// each width instead of assuming one byte per field.
pub(super) struct DeltaOffsets {
    /// Offset of the `Vec<DeltaOp>` element-count varint.
    pub(super) seq_len: usize,
    /// Offset of the first op's enum-variant tag varint.
    pub(super) first_tag: usize,
    /// Offset of the first op's `Vec<f32>` length varint.
    pub(super) first_vec_len: usize,
}

/// Width of the postcard varint the encoder emits for `value`.
fn varint_width(value: u64) -> usize {
    postcard::to_allocvec(&value).expect("u64 encodes").len()
}

pub(super) fn delta_offsets(envelope: &[u8], ops: &[DeltaOp]) -> DeltaOffsets {
    // `[magic: 4]` then the payload, whose first field is the op count.
    let seq_len = crate::snapshot::codec::RECORD_MAGIC_LEN;
    let count_width = varint_width(ops.len() as u64);
    let first_tag = seq_len + count_width;
    let first_op = postcard::to_allocvec(&ops[0]).expect("seed first op must encode");
    // The op ends with its `Vec<f32>`: DIM f32 values preceded by the length.
    let first_vec_len =
        first_tag + first_op.len() - varint_width(DIM as u64) - DIM * std::mem::size_of::<f32>();
    assert_eq!(
        count_width, 1,
        "the seed's op count must stay a one-byte varint for these mutations"
    );
    assert!(
        envelope[seq_len] == ops.len() as u8,
        "derived seq-len offset does not match the encoder's real output"
    );
    assert!(
        envelope[first_tag] == 0,
        "derived tag offset must land on the first `Upsert` variant tag"
    );
    assert!(
        envelope[first_vec_len] == DIM as u8,
        "derived vec-len offset must land on the first op's dim-2 vector length"
    );
    DeltaOffsets {
        seq_len,
        first_tag,
        first_vec_len,
    }
}

/// A small real snapshot written by the crate's dump path: four vectors, at
/// least one graph chunk, plus a delta chunk appended on top of it.
pub(super) struct SnapshotSeed {
    pub(super) store: Arc<dyn Store>,
    pub(super) manifest: SnapshotManifest,
    pub(super) sidecar: SnapshotSidecar,
    /// Concatenated `.hnsw.graph` section bytes, reassembled from the
    /// writer's chunk stream.
    pub(super) graph_bytes: Vec<u8>,
    /// Concatenated `.hnsw.data` section bytes.
    pub(super) data_bytes: Vec<u8>,
    pub(super) vector_count: usize,
}

pub(super) async fn snapshot_seed() -> SnapshotSeed {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let adapter = HnswAdapter::new(DIM as u32, VectorMetric::L2, HnswConfig::default());
    // One insert at a time: a batch goes through rayon `parallel_insert`, so
    // the graph (and whether the first point has a neighbour) is racy.
    for i in 0..VECTOR_COUNT as u8 {
        adapter
            .upsert(rid(i), &[f32::from(i), f32::from(i) * 0.5])
            .await
            .unwrap();
    }
    dump_snapshot_with_gen(&adapter, &store, KEYSPACE_SNAP, 0)
        .await
        .unwrap();
    crate::snapshot::append_delta(
        &store,
        KEYSPACE_SNAP,
        0,
        &[DeltaOp::Upsert(rid(9), vec![7.0, 8.0])],
    )
    .await
    .unwrap();
    let manifest_bytes = store
        .get(manifest_key(KEYSPACE_SNAP))
        .await
        .unwrap()
        .to_vec();
    let manifest: SnapshotManifest = decode_manifest(&manifest_bytes).unwrap();
    assert!(
        manifest.graph_chunks >= 1 && manifest.data_chunks >= 1,
        "seed must carry graph and data chunks"
    );
    let graph_bytes = read_section(&store, &manifest, "graph").await;
    let data_bytes = read_section(&store, &manifest, "data").await;
    let sidecar_bytes = store
        .get(sidecar_key(KEYSPACE_SNAP, manifest.gen))
        .await
        .unwrap()
        .to_vec();
    let sidecar: SnapshotSidecar = decode_sidecar(&sidecar_bytes).unwrap();
    SnapshotSeed {
        store,
        manifest,
        sidecar,
        graph_bytes,
        data_bytes,
        vector_count: VECTOR_COUNT,
    }
}

async fn read_section(
    store: &Arc<dyn Store>,
    manifest: &SnapshotManifest,
    section: &str,
) -> Vec<u8> {
    let count = if section == "graph" {
        manifest.graph_chunks
    } else {
        manifest.data_chunks
    };
    let mut bytes = Vec::new();
    for idx in 0..count {
        let record = store
            .get(chunk_key(
                KEYSPACE_SNAP,
                manifest.gen,
                section,
                idx as usize,
            ))
            .await
            .unwrap();
        let header = decode_chunk_record(&record).unwrap();
        assert_eq!(header.idx, idx, "seed chunk order must be dense");
        bytes.extend_from_slice(&header.bytes);
    }
    bytes
}

/// Remove the integrity companion so sidecar-level refusals are reachable
/// (otherwise `verify_integrity` refuses every metadata mutation first).
pub(super) async fn clear_integrity(store: &Arc<dyn Store>) {
    store
        .transact(vec![KvOp::Remove(integrity_key(KEYSPACE_SNAP))])
        .await
        .unwrap();
}

/// Install a hostile (length-preserving) mutation of the graph/data sections
/// as if written by the real writer: re-crc'd chunk headers and a re-crc'd
/// sidecar (`sections_crc32` covers graph-then-data), integrity companion
/// removed, so the mutation reaches the vendored `hnsw_rs` loader.
pub(super) async fn install_section_mutation(seed: &SnapshotSeed, graph: &[u8], data: &[u8]) {
    assert_eq!(
        graph.len(),
        seed.graph_bytes.len(),
        "graph mutation must be length-preserving (sidecar.graph_len pins the section)"
    );
    assert_eq!(
        data.len(),
        seed.data_bytes.len(),
        "data mutation must be length-preserving (sidecar.data_len pins the section)"
    );
    assert_eq!(
        seed.manifest.graph_chunks, 1,
        "seed writer must emit a single graph chunk for the mutated section to be coherently re-crc'd"
    );
    assert_eq!(
        seed.manifest.data_chunks, 1,
        "seed writer must emit a single data chunk for the mutated section to be coherently re-crc'd"
    );
    clear_integrity(&seed.store).await;
    let section_record = |bytes: &[u8]| {
        encode_chunk_record(&ChunkHeader {
            idx: 0,
            crc32: crc32fast::hash(bytes),
            bytes: bytes.to_vec(),
        })
        .expect("chunk record encodes")
    };
    seed.store
        .set(
            chunk_key(KEYSPACE_SNAP, seed.manifest.gen, "graph", 0),
            section_record(graph),
        )
        .await
        .unwrap();
    seed.store
        .set(
            chunk_key(KEYSPACE_SNAP, seed.manifest.gen, "data", 0),
            section_record(data),
        )
        .await
        .unwrap();
    let mut hostile_sidecar = seed.sidecar.clone();
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(graph);
    hasher.update(data);
    hostile_sidecar.sections_crc32 = hasher.finalize();
    let bytes = encode_sidecar(&hostile_sidecar).expect("sidecar record encodes");
    seed.store
        .set(
            sidecar_key(KEYSPACE_SNAP, seed.manifest.gen),
            Bytes::from(bytes),
        )
        .await
        .unwrap();
}
