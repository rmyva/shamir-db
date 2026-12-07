//! Seed producers: every hostile-input byte string originates from this
//! crate's real writers (`append_delta`, `dump_snapshot_with_gen`) and is
//! read back through the crate's real readers. No hand-typed byte encodings.

#![cfg(test)]

use crate::adapter::VectorAdapter;
use crate::hnsw_adapter::{HnswAdapter, HnswConfig};
use crate::snapshot::codec::{chunk_key, manifest_key, sidecar_key, ChunkHeader};
use crate::snapshot::manifest::integrity_key;
use crate::snapshot::{dump_snapshot_with_gen, DeltaOp, SnapshotManifest, SnapshotSidecar};
use bytes::Bytes;
use futures::StreamExt;
use shamir_index_core::kind::VectorMetric;
use shamir_index_core::meta_envelope::{MetaEnvelope, MetaError};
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

/// Decode through the production delta-chunk decoder
/// (`load.rs:581 decode_delta_chunk` wraps exactly this `MetaEnvelope::open`).
pub(super) fn decode_delta(bytes: &[u8]) -> Result<Vec<DeltaOp>, MetaError> {
    MetaEnvelope::<Vec<DeltaOp>>::open(bytes)
}

pub(super) fn ops_equal(expected: &[DeltaOp], actual: &[DeltaOp]) -> bool {
    expected.len() == actual.len()
        && expected.iter().zip(actual).all(|(e, a)| match (e, a) {
            (DeltaOp::Upsert(er, ev), DeltaOp::Upsert(ar, av)) => er == ar && ev == av,
            (DeltaOp::Delete(er), DeltaOp::Delete(ar)) => er == ar,
            _ => false,
        })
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

/// Wire offsets inside the persisted delta chunk, derived by PARSING the
/// encoder's own output (`bincode::serialize` of the seed payload and of its
/// first op), never by hand-computed layout arithmetic. Every offset is
/// proven against the real stored bytes before it may be mutated.
pub(super) struct DeltaOffsets {
    /// Offset of the bincode `Vec<DeltaOp>` sequence length (u64 LE).
    pub(super) seq_len: usize,
    /// Offset of the first op's bincode enum variant tag (u32 LE).
    pub(super) first_tag: usize,
    /// Offset of the first op's `Vec<f32>` length (u64 LE).
    pub(super) first_vec_len: usize,
}

pub(super) fn delta_offsets(envelope: &[u8], ops: &[DeltaOp]) -> DeltaOffsets {
    let payload_len = bincode::serialize(ops)
        .expect("seed payload must encode")
        .len();
    let first_len = bincode::serialize(&ops[0])
        .expect("seed first op must encode")
        .len();
    let seq_len = envelope.len() - payload_len;
    let first_tag = seq_len + 8;
    // The op ends with its `Vec<f32>`: DIM f32 values preceded by the u64 length.
    let first_vec_len = seq_len + 8 + first_len - 8 - 4 * DIM;
    let read_u64 = |off: usize| {
        u64::from_le_bytes(envelope[off..off + 8].try_into().expect("in-bounds window"))
    };
    let read_u32 = |off: usize| {
        u32::from_le_bytes(envelope[off..off + 4].try_into().expect("in-bounds window"))
    };
    assert!(
        read_u64(seq_len) == ops.len() as u64,
        "derived seq-len offset does not match the encoder's real output"
    );
    assert!(
        read_u32(first_tag) == 0,
        "derived tag offset must land on the first `Upsert` variant tag"
    );
    assert!(
        read_u64(first_vec_len) == DIM as u64,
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
    let items: Vec<(RecordId, Vec<f32>)> = (0..VECTOR_COUNT as u8)
        .map(|i| (rid(i), vec![f32::from(i), f32::from(i) * 0.5]))
        .collect();
    adapter.upsert_batch(&items).await.unwrap();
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
    let manifest: SnapshotManifest =
        MetaEnvelope::<SnapshotManifest>::open(&manifest_bytes).unwrap();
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
    let sidecar: SnapshotSidecar = MetaEnvelope::<SnapshotSidecar>::open(&sidecar_bytes).unwrap();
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
        let header: ChunkHeader = bincode::deserialize(&record).unwrap();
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
    let header = |bytes: &[u8]| ChunkHeader {
        idx: 0,
        crc32: crc32fast::hash(bytes),
        bytes: bytes.to_vec(),
    };
    seed.store
        .set(
            chunk_key(KEYSPACE_SNAP, seed.manifest.gen, "graph", 0),
            Bytes::from(bincode::serialize(&header(graph)).unwrap()),
        )
        .await
        .unwrap();
    seed.store
        .set(
            chunk_key(KEYSPACE_SNAP, seed.manifest.gen, "data", 0),
            Bytes::from(bincode::serialize(&header(data)).unwrap()),
        )
        .await
        .unwrap();
    let mut hostile_sidecar = seed.sidecar.clone();
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(graph);
    hasher.update(data);
    hostile_sidecar.sections_crc32 = hasher.finalize();
    let bytes = MetaEnvelope::new(hostile_sidecar).encode().unwrap();
    seed.store
        .set(
            sidecar_key(KEYSPACE_SNAP, seed.manifest.gen),
            Bytes::from(bytes),
        )
        .await
        .unwrap();
}
