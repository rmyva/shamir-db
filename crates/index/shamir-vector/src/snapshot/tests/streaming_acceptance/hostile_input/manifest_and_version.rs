//! Hostile-input suite, topic: manifest-level corruption through the public
//! read path, plus the record frame generation and the inner layout version
//! (ported from the #2132 fuzz lane, task #2214 round 2).
//! Harness in `super::support`.

use crate::snapshot::codec::{
    encode, manifest_key, sidecar_key, RecordKind, RECORD_FORMAT_GENERATION,
};
use crate::snapshot::legacy::decode_manifest;
use crate::snapshot::manifest::{integrity_bytes, integrity_key};
use crate::snapshot::{SnapshotError, SnapshotManifest, HNSW_RS_VERSION, SNAPSHOT_FORMAT_VERSION};

use super::support::{
    assert_read_manifest_rejects, manifest_bytes, manifest_with_version, run_case, sidecar_bytes,
    store_with, valid_vectors, KS,
};

// ===========================================================================
// Manifest-level corruption through the public read path
// ===========================================================================

#[tokio::test]
async fn missing_manifest_is_not_found() {
    let store = store_with(Vec::new()).await;
    assert_read_manifest_rejects(
        "missing_manifest",
        store,
        "store has no manifest record",
        None,
    )
    .await;
}

/// Manifest points at gen 0 but the sidecar lives under gen 1.
#[tokio::test]
async fn sidecar_generation_mismatch_is_rejected() {
    let manifest = manifest_bytes();
    let sidecar = sidecar_bytes(valid_vectors(), None, HNSW_RS_VERSION);
    let store = store_with(vec![
        (manifest_key(KS), manifest.clone()),
        (sidecar_key(KS, 1), sidecar.clone()),
        (
            integrity_key(KS),
            integrity_bytes(&manifest, &sidecar).to_vec(),
        ),
    ])
    .await;
    assert_read_manifest_rejects(
        "sidecar_gen_mismatch",
        store,
        "manifest gen 0 vs sidecar stored under gen 1",
        Some(&sidecar),
    )
    .await;
}

/// Integrity companion computed over DIFFERENT bytes than the stored pair.
#[tokio::test]
async fn integrity_checksum_mismatch_is_rejected() {
    let manifest = manifest_bytes();
    let sidecar = sidecar_bytes(valid_vectors(), None, HNSW_RS_VERSION);
    let other_sidecar = sidecar_bytes(Vec::new(), None, HNSW_RS_VERSION);
    let store = store_with(vec![
        (manifest_key(KS), manifest.clone()),
        (sidecar_key(KS, 0), sidecar.clone()),
        (
            integrity_key(KS),
            integrity_bytes(&manifest, &other_sidecar).to_vec(),
        ),
    ])
    .await;
    assert_read_manifest_rejects(
        "integrity_mismatch",
        store,
        "integrity crc computed over a different sidecar body",
        Some(&sidecar),
    )
    .await;
}

/// The removed v1 FIELD LAYOUT (shortened manifest) sealed in the CURRENT
/// frame under the CURRENT inner version: a shortened payload cannot satisfy
/// the current struct, so a version-spoofed legacy body is never accepted.
#[test]
fn legacy_shaped_manifest_with_current_inner_version_is_rejected() {
    #[derive(serde::Serialize, serde::Deserialize)]
    struct LegacyManifestShape {
        format_version: u16,
        gen: u32,
        graph_chunks: u32,
        data_chunks: u32,
        basename: String,
        delta_applied_upto: u64,
    }
    let spoofed = encode(
        RecordKind::MANIFEST,
        &LegacyManifestShape {
            format_version: SNAPSHOT_FORMAT_VERSION, // CURRENT inner version
            gen: 0,
            graph_chunks: 1,
            data_chunks: 1,
            basename: "shamir".to_string(),
            delta_applied_upto: 0,
        },
    )
    .expect("legacy-shaped record encodes");
    run_case("legacy_shape_current_version", None, None, &spoofed, || {
        let outcome = decode_manifest(&spoofed);
        assert!(
            outcome.is_err(),
            "legacy-shaped manifest carrying inner version {} was ACCEPTED",
            SNAPSHOT_FORMAT_VERSION
        );
    });
}

// ===========================================================================
// Record frame generation and inner layout version
// ===========================================================================

#[test]
fn record_frame_generation_and_layout_version_matrix() {
    // A payload claiming the REMOVED inner layout (v2) inside a current frame:
    // typed VersionMismatch, before any payload field past the version.
    let removed_layout = manifest_with_version(2);
    run_case(
        "removed_inner_version",
        None,
        None,
        &removed_layout,
        || match decode_manifest(&removed_layout) {
            Err(SnapshotError::VersionMismatch(_)) => {}
            Err(other) => {
                panic!("removed layout version 2 gave {other:?}, expected VersionMismatch")
            }
            Ok(_) => panic!("removed layout version 2 was ACCEPTED by decode_manifest"),
        },
    );
    // Future inner version: typed VersionMismatch.
    let future = manifest_with_version(99);
    run_case(
        "future_inner_version",
        None,
        None,
        &future,
        || match decode_manifest(&future) {
            Err(SnapshotError::VersionMismatch(_)) => {}
            Err(other) => panic!("format_version 99 gave {other:?}, expected VersionMismatch"),
            Ok(_) => panic!("format_version 99 manifest was ACCEPTED by decode_manifest"),
        },
    );
    // Future RECORD generation (the fourth magic byte): typed VersionMismatch,
    // while a mutated kind byte or a mutated magic prefix is corruption.
    let current = encode(RecordKind::MANIFEST, &manifest_as_written()).expect("manifest encodes");
    let mut future_generation = current.to_vec();
    future_generation[3] = RECORD_FORMAT_GENERATION + 1;
    run_case(
        "future_record_generation",
        None,
        None,
        &future_generation,
        || match decode_manifest(&future_generation) {
            Err(SnapshotError::VersionMismatch(_)) => {}
            Err(other) => {
                panic!("future record generation gave {other:?}, expected VersionMismatch")
            }
            Ok(_) => panic!("future record generation was ACCEPTED by decode_manifest"),
        },
    );
    let mut wrong_kind = current.to_vec();
    wrong_kind[2] = b'S';
    let mut bad_magic = current.to_vec();
    bad_magic[0] ^= 1;
    for (case, hostile) in [("wrong_kind", wrong_kind), ("bad_magic", bad_magic)] {
        run_case(case, Some(2), None, &hostile, || {
            match decode_manifest(&hostile) {
                Err(SnapshotError::Corrupt(_)) => {}
                Err(other) => panic!("{case} gave {other:?}, expected Corrupt"),
                Ok(_) => panic!("{case} was ACCEPTED by decode_manifest"),
            }
        });
    }
    // The unmutated control still decodes, so every refusal above is caused by
    // the mutation and not by a broken seed.
    run_case("control", None, None, &current, || {
        assert!(decode_manifest(&current).is_ok());
    });
}

fn manifest_as_written() -> SnapshotManifest {
    SnapshotManifest {
        format_version: SNAPSHOT_FORMAT_VERSION,
        gen: 0,
        graph_chunks: 1,
        data_chunks: 1,
        qgraph_chunks: 0,
        qdata_chunks: 0,
        basename: "shamir".to_string(),
        qbasename: String::new(),
        delta_applied_upto: 0,
    }
}
