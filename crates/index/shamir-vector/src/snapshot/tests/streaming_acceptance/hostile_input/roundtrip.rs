//! Hostile-input suite, topic: round-trips on writer-generated valid seeds
//! (ported from the #2132 fuzz lane, task #2214 round 2). Shared harness
//! lives in `super::support`.

use crate::snapshot::codec::decode_chunk_record;
use crate::snapshot::legacy::{decode_manifest, decode_sidecar};
use crate::snapshot::{read_manifest, HNSW_RS_VERSION, SNAPSHOT_FORMAT_VERSION};

use super::support::{
    empty_chunk, manifest_bytes, run_case, sidecar_bytes, store_with, valid_entries, valid_vectors,
    DIM, KS,
};

#[test]
fn writer_seeds_round_trip_through_decoders() {
    let manifest = manifest_bytes();
    let sidecar = sidecar_bytes(valid_vectors(), None, HNSW_RS_VERSION);
    let chunk = empty_chunk();

    run_case("roundtrip_manifest", None, None, &manifest, || {
        let decoded = decode_manifest(&manifest).unwrap();
        assert_eq!(decoded.format_version, SNAPSHOT_FORMAT_VERSION);
        assert_eq!(decoded.gen, 0);
        assert_eq!(decoded.graph_chunks, 1);
        assert_eq!(decoded.data_chunks, 1);
        assert_eq!(decoded.basename, "shamir");
        assert_eq!(decoded.delta_applied_upto, 0);
    });
    run_case("roundtrip_sidecar", None, None, &sidecar, || {
        let decoded = decode_sidecar(&sidecar).unwrap();
        assert_eq!(decoded.dim, DIM);
        assert_eq!(decoded.vectors.len(), 2);
        assert!(decoded.quantization.is_none());
    });
    run_case("roundtrip_chunk", None, None, &chunk, || {
        let header = decode_chunk_record(&chunk).unwrap();
        assert_eq!(header.idx, 0);
        assert_eq!(header.crc32, crc32fast::hash(&[]));
        assert_eq!(header.bytes, Vec::<u8>::new());
    });
}

#[tokio::test]
async fn valid_store_read_manifest_round_trips() {
    let store = store_with(valid_entries().await).await;
    let manifest = read_manifest(&store, KS).await.unwrap();
    assert_eq!(manifest.gen, 0);
    assert_eq!(manifest.graph_chunks, 1);
    assert_eq!(manifest.basename, "shamir");
}

/// Current-vs-legacy loader tolerance: a snapshot WITHOUT an integrity
/// companion still reads (legacy path), per `read_metadata`'s NotFound arm.
#[tokio::test]
async fn missing_integrity_record_is_legacy_tolerated() {
    let entries: Vec<_> = valid_entries()
        .await
        .into_iter()
        .enumerate()
        .filter(|(index, _)| *index != 4) // index 4 = the integrity record
        .map(|(_, entry)| entry)
        .collect();
    let store = store_with(entries).await;
    let manifest = read_manifest(&store, KS).await.unwrap();
    assert_eq!(manifest.gen, 0);
}
