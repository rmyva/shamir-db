//! Removed-format refusal and inner-layout dispatch for the snapshot metadata.
//!
//! Owner decision (`docs/dev-artifacts/design/bincode-to-postcard.md` section
//! 3.1): every bincode durable decoder is removed, including the snapshot v1/v2
//! layouts. Alpha has no in-place upgrade path, so an old record must be
//! REFUSED with a typed error — never mis-decoded — and the operator is told to
//! export from the previous release and import into this one.
//!
//! The old fixtures below are the OLD FRAMING, not hand-typed whole payloads:
//! every pre-postcard snapshot record began with the bincode `MetaEnvelope`
//! header `[magic "SDB2"][version u16 LE][written_at_nanos u64 LE]`, and every
//! pre-postcard chunk record with
//! `[idx u32 LE][crc32 u32 LE][body_len u64 LE][body]`. The refusal is decided
//! by that framing, before any payload byte is interpreted, so the payload
//! bytes after it are irrelevant by construction.

use super::{decode_manifest, decode_sidecar};
use crate::adapter::VectorAdapter;
use crate::hnsw_adapter::{HnswAdapter, HnswConfig};
use crate::snapshot::codec::{
    decode_chunk_record, decode_quant_meta, encode_chunk_record, RecordKind,
    CHUNK_RECORD_MAX_BYTES, RECORD_FORMAT_GENERATION,
};
use crate::snapshot::load::decode_delta_chunk_for_test;
use crate::snapshot::manifest::{integrity_bytes, integrity_key};
use crate::snapshot::SnapshotError;
use crate::snapshot::{dump_snapshot, load_snapshot, SnapshotManifest};
use shamir_index_core::kind::VectorMetric;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_types::types::record_id::RecordId;
use std::sync::Arc;

/// The removed bincode `MetaEnvelope` header: `[magic "SDB2"][version 1 u16
/// LE][written_at_nanos u64 LE]`, the first 14 bytes of every pre-postcard
/// snapshot record.
const LEGACY_ENVELOPE_HEADER: &[u8] = b"SDB2\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00";

/// A record in the removed framing: the real old header plus a fixed
/// bincode-shaped body (the v2 manifest's fixint prefix). The header alone
/// decides the refusal.
fn legacy_envelope() -> Vec<u8> {
    let mut record = LEGACY_ENVELOPE_HEADER.to_vec();
    // format_version u16 LE = 2, gen u32 LE = 0, graph/data/qgraph/qdata u32 LE.
    record.extend_from_slice(&[2, 0]);
    record.extend_from_slice(&[0u8; 16]);
    record.extend_from_slice(b"shamir\x00\x00\x00\x00\x00\x00\x00\x00");
    record
}

/// A record in the removed bincode chunk framing, crc-consistent so the
/// classifier recognizes it as an old chunk rather than as garbage.
fn legacy_chunk_record(idx: u32, body: &[u8]) -> Vec<u8> {
    let mut record = idx.to_le_bytes().to_vec();
    record.extend_from_slice(&crc32fast::hash(body).to_le_bytes());
    record.extend_from_slice(&(body.len() as u64).to_le_bytes());
    record.extend_from_slice(body);
    record
}

#[test]
fn legacy_manifest_and_sidecar_are_refused_as_old_format() {
    let record = legacy_envelope();
    for (label, outcome) in [
        ("manifest", decode_manifest(&record).err()),
        ("sidecar", decode_sidecar(&record).err()),
    ] {
        match outcome {
            Some(SnapshotError::UnsupportedOldFormat(message)) => assert!(
                message.contains("SDB2"),
                "{label}: the refusal must name the removed bincode magic, got {message}"
            ),
            other => panic!("{label}: expected UnsupportedOldFormat, got {other:?}"),
        }
    }
}

#[test]
fn legacy_chunk_and_quantizer_records_are_refused_as_old_format() {
    let body = b"graph-or-quantizer-body";
    let chunk = legacy_chunk_record(0, body);
    match decode_chunk_record(&chunk) {
        Err(SnapshotError::UnsupportedOldFormat(message)) => assert!(
            message.contains("bincode"),
            "chunk: the refusal must name the removed framing, got {message}"
        ),
        Err(other) => panic!("chunk: expected UnsupportedOldFormat, got {other:?}"),
        Ok(_) => panic!("chunk: an old bincode chunk record was ACCEPTED"),
    }
    for (label, outcome) in [
        ("quantizer", decode_quant_meta(&legacy_envelope()).err()),
        (
            "delta",
            decode_delta_chunk_for_test(&legacy_envelope()).err(),
        ),
    ] {
        match outcome {
            Some(SnapshotError::UnsupportedOldFormat(_)) => {}
            other => panic!("{label}: expected UnsupportedOldFormat, got {other:?}"),
        }
    }
}

/// A legacy-framed record must NOT be mistaken for a corrupt new one, and a
/// new-format record must still decode: the two directions of the same check.
#[test]
fn new_format_records_still_decode_next_to_legacy_refusals() {
    let header = crate::snapshot::codec::ChunkHeader {
        idx: 0,
        crc32: crc32fast::hash(&[]),
        bytes: Vec::new(),
    };
    let current = encode_chunk_record(&header).expect("chunk record encodes");
    assert_eq!(decode_chunk_record(&current).unwrap().idx, 0);
    assert!(matches!(
        decode_chunk_record(&legacy_chunk_record(0, &[])),
        Err(SnapshotError::UnsupportedOldFormat(_))
    ));
    // The decode budget is enforced before any payload byte is decoded.
    let oversize = vec![0u8; CHUNK_RECORD_MAX_BYTES + 1];
    assert!(matches!(
        decode_chunk_record(&oversize),
        Err(SnapshotError::Corrupt(_))
    ));
}

/// End to end: a keyspace holding a legacy snapshot is refused by the loader
/// with the typed old-format error (the backend then rebuilds from the data
/// store), and nothing is decoded out of the old bytes.
#[tokio::test]
async fn legacy_snapshot_in_the_store_is_refused_by_the_loader() {
    let store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let keyspace = "legacy.refusal";
    let adapter = HnswAdapter::new(2, VectorMetric::L2, HnswConfig::default());
    adapter
        .upsert(RecordId([1; 16]), &[1.0, 0.0])
        .await
        .unwrap();
    dump_snapshot(&adapter, &store, keyspace).await.unwrap();

    let manifest_key = crate::snapshot::codec::manifest_key(keyspace);
    let current_manifest = store.get(manifest_key.clone()).await.unwrap();
    let legacy = legacy_envelope();
    store
        .set(manifest_key, bytes::Bytes::from(legacy.clone()))
        .await
        .unwrap();
    // The record is the old framing, byte for byte, so the mutation provably
    // changed the MANIFEST and nothing else.
    let decoded_new = crate::snapshot::legacy::decode_manifest(&current_manifest).unwrap();
    let sidecar_key = crate::snapshot::codec::sidecar_key(keyspace, decoded_new.gen);
    store
        .set(sidecar_key, bytes::Bytes::from(legacy_envelope()))
        .await
        .unwrap();
    store
        .set(
            integrity_key(keyspace),
            integrity_bytes(&legacy, &legacy_envelope()),
        )
        .await
        .unwrap();

    for (label, error) in [
        (
            "read_manifest",
            crate::snapshot::read_manifest(&store, keyspace).await.err(),
        ),
        ("load_snapshot", load_snapshot(&store, keyspace).await.err()),
    ] {
        match error {
            Some(SnapshotError::UnsupportedOldFormat(_)) => {}
            other => panic!("{label}: expected UnsupportedOldFormat, got {other:?}"),
        }
    }
    // A dump over the legacy metadata replaces it (old vector snapshots are
    // rebuilt rather than preserved): the writer must not refuse to publish.
    dump_snapshot(&adapter, &store, keyspace).await.unwrap();
    let manifest: SnapshotManifest = crate::snapshot::read_manifest(&store, keyspace)
        .await
        .expect("the replacement manifest reads back");
    assert_eq!(
        manifest.format_version,
        crate::snapshot::SNAPSHOT_FORMAT_VERSION
    );
    assert_eq!(manifest.gen, 0);
}

/// The frame generation is a separate version from the payload layout: the
/// generation byte is refused as a VERSION problem, a mutated kind byte and a
/// mutated magic prefix as corruption.
#[test]
fn frame_generation_is_refused_separately_from_a_corrupt_magic() {
    let record = legacy_envelope();
    assert!(matches!(
        decode_manifest(&record[..3]),
        Err(SnapshotError::Corrupt(_))
    ));
    // A current record whose generation byte moved forward is a version
    // problem, not corruption.
    let manifest = SnapshotManifest {
        format_version: crate::snapshot::SNAPSHOT_FORMAT_VERSION,
        gen: 0,
        graph_chunks: 1,
        data_chunks: 1,
        qgraph_chunks: 0,
        qdata_chunks: 0,
        basename: "shamir".to_string(),
        qbasename: String::new(),
        delta_applied_upto: 0,
    };
    let mut current = crate::snapshot::codec::encode(RecordKind::MANIFEST, &manifest)
        .expect("manifest record encodes")
        .to_vec();
    current[3] = RECORD_FORMAT_GENERATION + 1;
    assert!(matches!(
        decode_manifest(&current),
        Err(SnapshotError::VersionMismatch(_))
    ));
}
