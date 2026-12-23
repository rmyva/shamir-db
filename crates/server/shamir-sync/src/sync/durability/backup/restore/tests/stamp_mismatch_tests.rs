//! A v2 ONLINE manifest whose `format_epoch` disagrees with the snapshot's
//! copied `format.stamp` ([`RestoreError::ManifestVerification`] wrapping
//! [`BackupError::ManifestStampEpochMismatch`]) is refused as corrupt BEFORE
//! any stage sibling is created, leaving the existing `data_dir` untouched.
//! The caller-supplied probe is bypassed for online snapshots (production
//! uses a read-only target guard), so the legacy callable here must panic if
//! ever invoked. Pure file APIs, no store and no runtime.

use std::fs;
use std::path::Path;

use serde_json::Value;
use tempfile::TempDir;

use crate::format_stamp::{write_stamp, FormatStamp, CURRENT_FORMAT_EPOCH};
use crate::sync::durability::backup::offline::{
    verify_manifest, BackupError, Manifest, MANIFEST_FORMAT_VERSION,
};
use crate::sync::durability::backup::online::copy_engine::hash_file;
use crate::sync::durability::backup::online::manifest::{self, ConsistencySection, WalSection};
use crate::sync::durability::backup::restore::{restore_with_probe, RestoreError};

/// Verify-valid online snapshot whose manifest epoch deliberately differs
/// from the stamp epoch (stamp at the current epoch, manifest one ahead).
fn build_mismatched_online_snapshot(snapshot: &Path) -> u64 {
    fs::create_dir_all(snapshot).expect("snapshot dir");
    write_stamp(
        snapshot,
        &FormatStamp::with_epoch(
            CURRENT_FORMAT_EPOCH,
            "stamp-mismatch-test",
            1_700_000_000_000,
        ),
    )
    .expect("write stamp");
    fs::write(snapshot.join("snapshot.bin"), b"online-copy-marker").expect("write marker");

    let files = ["format.stamp", "snapshot.bin"]
        .into_iter()
        .map(|name| {
            let path = snapshot.join(name);
            let (sha256, size_bytes) = hash_file(&path).expect("hash");
            crate::sync::durability::backup::ManifestFileEntry {
                path: name.to_string(),
                sha256,
                size_bytes,
            }
        })
        .collect::<Vec<_>>();

    let manifest_epoch = CURRENT_FORMAT_EPOCH + 1;
    let built = manifest::build_v2(
        1,
        files,
        Some(manifest_epoch),
        Some("stamp-mismatch-test".to_string()),
        ConsistencySection {
            per_repo: std::collections::BTreeMap::new(),
            system_store_version: 0,
        },
        WalSection { dirs: Vec::new() },
    );
    manifest::write_manifest(
        snapshot,
        &manifest::encode(&built).expect("encode manifest"),
    )
    .expect("write manifest");
    manifest::write_backup_meta(snapshot).expect("write backup meta");
    manifest_epoch
}

#[test]
fn online_stamp_epoch_mismatch_refused_before_stage_probe_unused_target_untouched() {
    let root = TempDir::new().expect("temp root");
    let snapshot = root.path().join("snapshot");
    let data_dir = root.path().join("data_dir");
    fs::create_dir_all(&data_dir).expect("data dir");
    const TARGET_BYTES: &[u8] = b"pre-restore-live-marker";
    fs::write(data_dir.join("live.bin"), TARGET_BYTES).expect("write target marker");

    let manifest_epoch = build_mismatched_online_snapshot(&snapshot);

    // Production online restore bypasses the caller's probe (read-only target
    // guard); under force=false the legacy callable must never be invoked.
    let error = restore_with_probe(&snapshot, &data_dir, false, |_| {
        panic!("legacy probe must be bypassed for a v2 online snapshot");
    })
    .expect_err("stamp/manifest epoch mismatch must refuse the restore");

    match error {
        RestoreError::ManifestVerification(BackupError::ManifestStampEpochMismatch {
            manifest_epoch: found,
            stamp_epoch,
        }) => {
            assert_eq!(found, manifest_epoch, "manifest epoch reported");
            assert_eq!(stamp_epoch, CURRENT_FORMAT_EPOCH, "stamp epoch reported");
        }
        other => panic!("expected ManifestStampEpochMismatch, got: {other:?}"),
    }

    // data_dir byte-identical; refusal decided before staging, so the parent
    // holds exactly the two fixture directories (no .restore_tmp_/.pre_restore_backup_).
    assert_eq!(
        fs::read(data_dir.join("live.bin")).expect("read target marker"),
        TARGET_BYTES,
        "existing data_dir contents must be untouched"
    );
    assert_eq!(
        fs::read_dir(root.path()).expect("read parent").count(),
        2,
        "no stage or backup sibling may be created"
    );
}

/// P1 regression (R2a 3b-2 review): a TRUNCATED (unparseable) manifest that
/// still sits in an online-looking snapshot must refuse via the fallible
/// classifier BEFORE any probe callback — previously it silently classified
/// as offline and the legacy server probe (which mutates the target on
/// refusal) ran against a corrupt source. The legacy callable here panics,
/// proving it is never invoked; the existing `data_dir` stays byte-identical
/// and no stage/backup sibling is created.
#[test]
fn truncated_manifest_refuses_before_legacy_probe_target_untouched() {
    let root = TempDir::new().expect("temp root");
    let snapshot = root.path().join("snapshot");
    let data_dir = root.path().join("data_dir");
    fs::create_dir_all(&snapshot).expect("snapshot dir");
    fs::create_dir_all(&data_dir).expect("data dir");
    const TARGET_BYTES: &[u8] = b"pre-restore-live-marker";
    fs::write(data_dir.join("live.bin"), TARGET_BYTES).expect("write target marker");

    // A v2 online manifest cut off mid-JSON: identifiable in spirit, but
    // unparseable, hence unclassifiable — must refuse fail-closed.
    fs::write(
        snapshot.join("manifest.json"),
        "{\"format_version\":2,\"kind\":\"online\",\"created_at_unix_ns\":1",
    )
    .expect("write truncated manifest");

    let error = restore_with_probe(&snapshot, &data_dir, false, |_| {
        panic!("legacy probe must never run for an unclassifiable manifest");
    })
    .expect_err("truncated manifest must refuse the restore");

    match error {
        RestoreError::ManifestVerification(BackupError::ManifestInvalid(_)) => {}
        other => panic!("expected ManifestVerification(ManifestInvalid), got: {other:?}"),
    }

    assert_eq!(
        fs::read(data_dir.join("live.bin")).expect("read target marker"),
        TARGET_BYTES,
        "existing data_dir contents must be untouched"
    );
    assert_eq!(
        fs::read_dir(root.path()).expect("read parent").count(),
        2,
        "no stage or backup sibling may be created"
    );
}

// ---------------------------------------------------------------------------
// Hostile-input parity tests for the v1 fallback of the manifest verifier
// (`verify_manifest_raw`, task #2152 port). `verify_manifest_raw` dispatches
// v2 bytes to the v2 verifier and everything else to its own serde v1
// fallback; the same damage applied to a crate-produced v1 manifest and a
// crate-produced v2 manifest must refuse with the same typed class.
// ---------------------------------------------------------------------------

/// The v1 manifest seed, encoded by the crate's own serde encoder.
fn parity_v1_seed() -> Vec<u8> {
    serde_json::to_vec(&Manifest {
        format_version: MANIFEST_FORMAT_VERSION,
        created_at_unix_ns: 1,
        files: Vec::new(),
    })
    .expect("v1 seed encode cannot fail")
}

/// The v2 ONLINE manifest seed, encoded by the crate's own v2 writer.
fn parity_v2_seed() -> Vec<u8> {
    let built = manifest::build_v2(
        1,
        Vec::new(),
        None,
        None,
        manifest::ConsistencySection {
            per_repo: std::collections::BTreeMap::new(),
            system_store_version: 0,
        },
        manifest::WalSection { dirs: Vec::new() },
    );
    manifest::encode(&built)
        .expect("v2 seed encode cannot fail")
        .into_bytes()
}

/// Verify a snapshot dir holding exactly `raw` as its manifest.
fn verify_bytes(raw: &[u8]) -> Result<u64, BackupError> {
    let root = TempDir::new().expect("temp dir");
    let snapshot = root.path().join("snapshot");
    fs::create_dir(&snapshot).expect("snapshot dir");
    fs::write(snapshot.join("manifest.json"), raw).expect("write manifest");
    verify_manifest(&snapshot).map(|report| report.files_checked)
}

/// The parity oracle expects only the malformed-manifest refusal class;
/// deliberately avoid exhaustively classifying unrelated variants.
fn is_manifest_invalid<T>(outcome: &Result<T, BackupError>) -> bool {
    matches!(outcome, Err(BackupError::ManifestInvalid(_)))
}

/// Apply the same damage operation to one manifest's bytes.
fn damage(name: &str, raw: &[u8]) -> Vec<u8> {
    match name {
        "empty" => Vec::new(),
        "truncate_quarter" => raw[..raw.len() / 4].to_vec(),
        "truncate_half" => raw[..raw.len() / 2].to_vec(),
        // Cut the last NON-whitespace byte: a v2 manifest ends with a
        // newline, and dropping only that newline leaves valid JSON.
        "truncate_all_but_one" => {
            let end = raw
                .iter()
                .rposition(|byte| !byte.is_ascii_whitespace())
                .unwrap_or(0);
            raw[..end].to_vec()
        }
        "mid_replacement_00" => {
            let mut damaged = raw.to_vec();
            damaged[raw.len() / 2] = 0x00;
            damaged
        }
        "trailing_garbage" => {
            let mut damaged = raw.to_vec();
            damaged.extend(serde_json::to_vec(&7u32).expect("trailing scalar encode"));
            damaged
        }
        other => panic!("unknown damage `{other}`"),
    }
}

/// Undamaged accepted control: the crate-produced v1 manifest verifies,
/// reporting exactly zero checked files (the empty snapshot).
#[test]
fn parity_undamaged_v1_verifies() {
    let checked = verify_bytes(&parity_v1_seed()).expect("undamaged v1 must verify");
    assert_eq!(checked, 0, "an empty v1 snapshot checks zero files");
}

/// Same-damage typed error-class parity between the v1 and v2 manifest
/// formats, each seed produced by the crate's own encoder. Every damage in
/// the matrix breaks the JSON parse itself, so both formats land in the v1
/// fallback path (the version peek fails) and must refuse
/// `ManifestInvalid` — the same typed class.
#[test]
fn parity_same_damage_same_typed_class() {
    let damages = [
        "empty",
        "truncate_quarter",
        "truncate_half",
        "truncate_all_but_one",
        "mid_replacement_00",
        "trailing_garbage",
    ];
    for damage_name in damages {
        let v1 = damage(damage_name, &parity_v1_seed());
        let v2 = damage(damage_name, &parity_v2_seed());
        let v1_outcome = verify_bytes(&v1);
        let v2_outcome = verify_bytes(&v2);
        assert!(
            is_manifest_invalid(&v1_outcome) && is_manifest_invalid(&v2_outcome),
            "damage `{damage_name}` must refuse ManifestInvalid in BOTH formats \
             (v1: {v1_outcome:?}, v2: {v2_outcome:?})"
        );
    }
}

/// Parsed-field mutation: both actual encoder seeds keep their format
/// version while `files` is given a wrong type; both must be
/// `ManifestInvalid` (the v2 seed still dispatches to the v2 verifier,
/// whose decode error maps to the same class).
#[test]
fn parity_files_wrong_type_refuses_both_formats() {
    let seeds = [("v1", parity_v1_seed()), ("v2", parity_v2_seed())];
    for (seed_name, raw) in seeds {
        let mut parsed: Value = serde_json::from_slice(&raw).expect("seed parses");
        parsed
            .as_object_mut()
            .expect("seed is an object")
            .insert(String::from("files"), Value::String(String::from("bad")));
        let mutated = serde_json::to_vec(&parsed).expect("re-encode cannot fail");
        let outcome = verify_bytes(&mutated);
        assert!(
            is_manifest_invalid(&outcome),
            "{seed_name} files-wrong-type must be ManifestInvalid: {outcome:?}"
        );
    }
}

/// The unsupported-version refusal keeps its OWN typed class in the v1
/// fallback (`UnsupportedManifestFormatVersion`, not `ManifestInvalid`).
#[test]
fn parity_unsupported_version_keeps_typed_class() {
    let mut parsed: Value = serde_json::from_slice(&parity_v1_seed()).expect("v1 seed parses");
    parsed
        .as_object_mut()
        .expect("v1 seed is an object")
        .insert(String::from("format_version"), Value::from(u32::MAX as u64));
    let mutated = serde_json::to_vec(&parsed).expect("re-encode cannot fail");
    match verify_bytes(&mutated) {
        Err(BackupError::UnsupportedManifestFormatVersion { found, expected }) => {
            assert_eq!(found, u32::MAX);
            assert_eq!(expected, MANIFEST_FORMAT_VERSION);
        }
        outcome => panic!(
            "u32::MAX format_version must refuse UnsupportedManifestFormatVersion: {outcome:?}"
        ),
    }
}

/// State after a refusal: the snapshot directory on disk is unchanged
/// (same single file, same bytes) after the v1 fallback refuses a
/// corrupted v1 manifest.
#[test]
fn parity_state_unchanged_after_refusal() {
    let mut damaged = parity_v1_seed();
    damaged[0] = damaged[0].wrapping_add(1);
    let root = TempDir::new().expect("temp dir");
    let snapshot = root.path().join("snapshot");
    fs::create_dir(&snapshot).expect("snapshot dir");
    fs::write(snapshot.join("manifest.json"), &damaged).expect("write manifest");
    let outcome = verify_manifest(&snapshot);
    assert!(
        is_manifest_invalid(&outcome),
        "a corrupted v1 manifest must refuse ManifestInvalid: {outcome:?}"
    );
    let entries: Vec<_> = fs::read_dir(&snapshot)
        .expect("read snapshot dir")
        .map(|entry| entry.expect("dir entry").file_name())
        .collect();
    assert_eq!(entries.len(), 1, "refusal must not write into the snapshot");
    let on_disk = fs::read(snapshot.join("manifest.json")).expect("read back");
    assert_eq!(on_disk, damaged, "manifest bytes unchanged after refusal");
}
