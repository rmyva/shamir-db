//! Control-file link refusal regressions (round-3 finding 2, CI only).
//!
//! The snapshot reader opens control leaves (`manifest.json`,
//! `format.stamp`) through the no-follow `open_plain_snapshot_file`, so a
//! SYMLINK at a control name is refused instead of followed. Each test
//! below points the control link at an EXTERNAL, fully VALID target: with
//! the old symlink-following implementation the reader would open the
//! valid target, ACCEPT it, and the restore would proceed — so every
//! assertion here fails under that mutant and passes only via the
//! no-follow refusal. Plain-file positive controls prove the pipeline
//! accepts the same content when it is a regular file. Cross-platform:
//! symlink creation uses the per-OS helper below; on Windows an
//! unprivileged process cannot create symlinks (os error 1314,
//! ERROR_PRIVILEGE_NOT_HELD) and the affected test skips itself with an
//! explicit reason — never a silent pass; any other link-creation error
//! fails the test.

use std::cell::Cell;
use std::fs;
use std::io;
#[cfg(unix)]
use std::os::unix::fs::symlink;
#[cfg(windows)]
use std::os::windows::fs::symlink_file;
use std::path::Path;

use serde_json::Value;
use tempfile::TempDir;

use super::super::classify::{classify_snapshot_kind, SnapshotKind};
use crate::format_stamp::{
    inspect, restore_snapshot_gate, write_stamp, EpochPolicy, FormatStamp, StampState,
    CURRENT_FORMAT_EPOCH,
};
use crate::sync::durability::backup::offline::{
    verify_manifest, Manifest, ManifestFileEntry, MANIFEST_FORMAT_VERSION,
};
use crate::sync::durability::backup::online::copy_engine::hash_file;
use crate::sync::durability::backup::online::manifest as online_manifest;
use crate::sync::durability::backup::restore::{restore_impl, RestoreError};

/// Create a file symlink on the current platform.
fn create_file_symlink(target: &Path, link: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        symlink_file(target, link)
    }
    #[cfg(unix)]
    {
        symlink(target, link)
    }
}

/// Create the link, or explicitly skip the calling test on Windows without
/// symlink privileges (os error 1314, ERROR_PRIVILEGE_NOT_HELD). ANY other
/// error fails the test. Returns false only for the documented skip.
fn create_file_symlink_or_skip(test_name: &str, target: &Path, link: &Path) -> bool {
    match create_file_symlink(target, link) {
        Ok(()) => true,
        Err(error) if error.raw_os_error() == Some(1314) => {
            eprintln!(
                "SKIPPED test `{test_name}`: creating symlink {link:?} -> {target:?} failed \
                 with ERROR_PRIVILEGE_NOT_HELD (os error 1314); Windows unprivileged runs \
                 cannot create symlinks, so this no-follow regression cannot execute here: \
                 {error}"
            );
            false
        }
        Err(error) => {
            panic!("failed to create symlink {link:?} -> {target:?} in test `{test_name}`: {error}")
        }
    }
}

/// Minimal VALID v1 offline snapshot: one payload file, manifest listing
/// exactly that file (verify refuses any unmanifested file).
fn build_v1_snapshot(snapshot: &Path) {
    fs::create_dir_all(snapshot).expect("snapshot dir");
    fs::write(snapshot.join("payload"), b"ok").expect("write payload");
    let (sha256, size_bytes) = hash_file(&snapshot.join("payload")).expect("hash payload");
    let bytes = serde_json::to_vec(&Manifest {
        format_version: 1,
        created_at_unix_ns: 1,
        files: vec![ManifestFileEntry {
            path: "payload".into(),
            sha256,
            size_bytes,
        }],
    })
    .expect("encode manifest");
    fs::write(snapshot.join("manifest.json"), bytes).expect("write manifest");
}

/// Plain VALID stamp (via the real codec writer) inside `dir`.
fn write_valid_plain_stamp(dir: &Path) {
    write_stamp(
        dir,
        &FormatStamp::with_epoch(
            CURRENT_FORMAT_EPOCH,
            "control-file-tests",
            1_700_000_000_000,
        ),
    )
    .expect("write plain valid stamp");
}

/// Kills the mutant that makes the stamp reader FOLLOW the `format.stamp`
/// symlink: the link points at an external file carrying a VALID, decodable
/// stamp (written by the real codec writer), so a following implementation
/// classifies [`StampState::Valid`] and the restore stamp gate accepts —
/// only the no-follow refusal (the link itself is opened, not its target)
/// yields `Corrupt` and a refused gate. The plain-file positive control
/// proves the gate-level path (`restore_snapshot_gate`, NOT the full
/// restore: v1 verify independently refuses an unmanifested stamp, which
/// would blur which gate refused) accepts the identical stamp as a regular
/// file.
#[test]
fn format_stamp_symlink_to_valid_external_stamp_is_corrupt_and_gate_refuses() {
    let root = TempDir::new().expect("temp root");
    let snapshot = root.path().join("snapshot");
    fs::create_dir(&snapshot).expect("snapshot dir");

    // Plain-file positive controls: valid plain stamp inspects Valid and
    // passes the restore stamp gate.
    write_valid_plain_stamp(&snapshot);
    assert!(
        matches!(inspect(&snapshot), StampState::Valid(_)),
        "a plain valid stamp must inspect as Valid"
    );
    restore_snapshot_gate(&snapshot, &EpochPolicy::compiled())
        .expect("a plain valid stamp must pass the restore stamp gate");

    // The case under test: the SAME valid stamp bytes, external, behind a
    // symlink named format.stamp.
    let external = root.path().join("external.stamp");
    fs::rename(snapshot.join("format.stamp"), &external).expect("move stamp out of snapshot");
    if !create_file_symlink_or_skip(
        "format_stamp_symlink_to_valid_external_stamp_is_corrupt_and_gate_refuses",
        &external,
        &snapshot.join("format.stamp"),
    ) {
        return;
    }

    assert!(
        matches!(inspect(&snapshot), StampState::Corrupt { .. }),
        "mutant: a following stamp reader accepts the external valid stamp \
         through the format.stamp link; the no-follow reader must classify \
         the link itself as Corrupt, not Valid"
    );
    assert!(
        restore_snapshot_gate(&snapshot, &EpochPolicy::compiled()).is_err(),
        "mutant: the restore stamp gate follows the format.stamp link and \
         accepts the external valid stamp"
    );
}

/// Kills the mutant that makes the restore control-file reader FOLLOW the
/// `manifest.json` symlink. The external manifest the link points at is the
/// byte-identical VALID, COMPLETE manifest, so a following implementation
/// classifies, verifies, gates and copies cleanly and the restore SUCCEEDS
/// (the probe seam runs) — only the no-follow refusal at the classifier
/// (`classify_snapshot_kind`, before any probe/`before_copy` seam runs)
/// makes the assertions below pass.
///
/// MUTANT ISOLATION: the classifier's refusal is its OWN typed variant
/// ([`RestoreError::ControlFileNotRegular`], manifest-relative path only),
/// distinct from the verifier's `ManifestVerification` of the same shape —
/// so this test FAILS when ONLY the classifier's no-follow open is
/// reverted (a following classifier lets the restore proceed or fails
/// later at a different variant), and the verifier's own no-follow
/// refusal cannot masquerade as a pass here. Positive controls: the plain
/// manifest verifies, and the identical plain snapshot restores fully.
#[test]
fn manifest_symlink_to_valid_external_manifest_refused_by_restore() {
    let root = TempDir::new().expect("temp root");

    // Verify positive control + plain RESTORE positive control: the same
    // content as a plain regular file verifies AND restores successfully.
    let plain = root.path().join("plain_snapshot");
    build_v1_snapshot(&plain);
    verify_manifest(&plain).expect("a plain complete manifest must verify");
    let plain_target = root.path().join("plain_target");
    fs::create_dir(&plain_target).expect("plain target dir");
    let plain_probe_ran = Cell::new(false);
    restore_impl(
        &plain,
        &plain_target,
        false,
        |_data_dir| {
            plain_probe_ran.set(true);
            Ok(())
        },
        || {},
    )
    .expect("a plain unchanged snapshot must restore successfully");
    assert!(
        plain_probe_ran.get(),
        "the plain control restore must run its probe"
    );

    // The case under test: manifest.json is a symlink to the external,
    // byte-identical, VALID manifest.
    let snapshot = root.path().join("snapshot");
    build_v1_snapshot(&snapshot);
    let external = root.path().join("external.json");
    fs::copy(snapshot.join("manifest.json"), &external).expect("copy manifest out");
    fs::remove_file(snapshot.join("manifest.json")).expect("remove plain manifest");
    if !create_file_symlink_or_skip(
        "manifest_symlink_to_valid_external_manifest_refused_by_restore",
        &external,
        &snapshot.join("manifest.json"),
    ) {
        return;
    }

    // The no-follow verify refuses the link too (kept: the verifier opens
    // through the same no-open-follow mechanism).
    assert!(
        verify_manifest(&snapshot).is_err(),
        "mutant: verify follows the external manifest symlink"
    );

    // Restore refusal, ISOLATED to the classifier stage by TYPE: the
    // classifier's no-follow open refusal is its own variant. If only the
    // classifier's no-follow open is reverted, this assertion fails (the
    // restore either succeeds or refuses with a different variant).
    let target = root.path().join("target");
    fs::create_dir(&target).expect("target dir");
    let probe_ran = Cell::new(false);
    let before_copy_ran = Cell::new(false);
    let error = restore_impl(
        &snapshot,
        &target,
        false,
        |_data_dir| {
            probe_ran.set(true);
            Ok(())
        },
        || before_copy_ran.set(true),
    )
    .expect_err("restore must refuse a manifest.json symlink");

    assert!(
        matches!(
            error,
            RestoreError::ControlFileNotRegular { ref path }
                if path == "manifest.json"
        ),
        "mutant: the CLASSIFIER's no-follow open was reverted or its typed \
         refusal demoted to the verifier's ManifestVerification; expected \
         ControlFileNotRegular {{ path: \"manifest.json\" }}, got: {error:?}"
    );
    assert!(
        !probe_ran.get() && !before_copy_ran.get(),
        "mutant: a following implementation verifies the identical external \
         manifest, passes the stamp gate and REACHES the probe/copy seams; \
         the refusal must come from the classifier BEFORE any seam runs"
    );
}

/// Kills the mutant that makes the restore stamp gate FOLLOW a
/// `format.stamp` symlink the manifest does not list: the link points at an
/// EXTERNAL VALID stamp, so a following gate accepts it and the snapshot
/// sails through the gate — only the no-follow read refuses. Gate-level
/// (`restore_snapshot_gate`) isolation: v1 verify independently refuses an
/// unmanifested stamp file, so a full restore cannot attribute the refusal
/// to the stamp gate. Positive control: the same snapshot with a PLAIN
/// valid stamp passes the gate.
#[test]
fn unlisted_format_stamp_symlink_refused_by_stamp_gate_but_plain_stamp_passes() {
    let root = TempDir::new().expect("temp root");
    let snapshot = root.path().join("snapshot");
    build_v1_snapshot(&snapshot);

    // Positive control: plain valid stamp, same snapshot, gate passes.
    write_valid_plain_stamp(&snapshot);
    restore_snapshot_gate(&snapshot, &EpochPolicy::compiled())
        .expect("a plain valid stamp must pass the restore stamp gate");

    // The case under test: the stamp moves out and comes back as a symlink
    // to the external VALID stamp; the manifest still lists only payload
    // files.
    let external = root.path().join("external.stamp");
    fs::rename(snapshot.join("format.stamp"), &external).expect("move stamp out of snapshot");
    if !create_file_symlink_or_skip(
        "unlisted_format_stamp_symlink_refused_by_stamp_gate_but_plain_stamp_passes",
        &external,
        &snapshot.join("format.stamp"),
    ) {
        return;
    }

    assert!(
        restore_snapshot_gate(&snapshot, &EpochPolicy::compiled()).is_err(),
        "mutant: the restore stamp gate follows the unlisted format.stamp \
         link and accepts the external valid stamp"
    );
}

// ---------------------------------------------------------------------------
// Hostile-input tests for the raw-manifest header classifier
// (`classify_snapshot_kind`, task #2152 port). Every seed comes from the
// crate's own encoders; every mutated or random input must yield a typed
// outcome matching an independent oracle that re-implements the documented
// classification rule, and the manifest bytes on disk must be unchanged
// after every refusal (no observable state change).
// ---------------------------------------------------------------------------

/// The v1 manifest seed, encoded by the crate's own serde encoder.
fn hostile_v1_seed() -> Vec<u8> {
    serde_json::to_vec(&Manifest {
        format_version: MANIFEST_FORMAT_VERSION,
        created_at_unix_ns: 1,
        files: Vec::new(),
    })
    .expect("v1 seed encode cannot fail")
}

/// The v2 ONLINE manifest seed, encoded by the crate's own v2 writer.
fn hostile_v2_seed() -> Vec<u8> {
    let built = online_manifest::build_v2(
        1,
        Vec::new(),
        None,
        None,
        online_manifest::ConsistencySection {
            per_repo: std::collections::BTreeMap::new(),
            system_store_version: 0,
        },
        online_manifest::WalSection { dirs: Vec::new() },
    );
    online_manifest::encode(&built)
        .expect("v2 seed encode cannot fail")
        .into_bytes()
}

/// Independent expected outcome of the classifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExpectedHeaderClass {
    Legacy,
    Online,
    Refusal,
}

/// Oracle re-implementing the documented classification rule over the raw
/// bytes: UTF-8 + JSON decode, a numeric `format_version` must be present,
/// v1 classifies legacy, v2 with a known or ABSENT `kind` classifies that
/// kind, everything else is refused.
fn header_oracle(raw: &[u8]) -> ExpectedHeaderClass {
    let text = match std::str::from_utf8(raw) {
        Ok(text) => text,
        Err(_) => return ExpectedHeaderClass::Refusal,
    };
    let value: Value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(_) => return ExpectedHeaderClass::Refusal,
    };
    let version = match value.get("format_version").and_then(Value::as_u64) {
        Some(version) => version,
        None => return ExpectedHeaderClass::Refusal,
    };
    if version == 1 {
        return ExpectedHeaderClass::Legacy;
    }
    if version == online_manifest::MANIFEST_FORMAT_VERSION_V2 as u64 {
        return match value.get("kind") {
            Some(Value::String(kind)) if kind == "online" => ExpectedHeaderClass::Online,
            Some(Value::String(kind)) if kind == "offline" => ExpectedHeaderClass::Legacy,
            None => ExpectedHeaderClass::Legacy,
            _ => ExpectedHeaderClass::Refusal,
        };
    }
    ExpectedHeaderClass::Refusal
}

/// Write `raw` as `manifest.json` in a fresh snapshot dir, run the
/// classifier, and assert the observed typed outcome matches the oracle
/// and the manifest bytes on disk are byte-identical afterwards.
fn classify_and_check(name: &str, raw: &[u8]) {
    let root = TempDir::new().expect("temp dir");
    let snapshot = root.path().join("snapshot");
    fs::create_dir(&snapshot).expect("snapshot dir");
    fs::write(snapshot.join("manifest.json"), raw).expect("write manifest");
    let observed = classify_snapshot_kind(&snapshot);
    let expected = header_oracle(raw);
    match (observed, expected) {
        (Ok(SnapshotKind::Legacy), ExpectedHeaderClass::Legacy)
        | (Ok(SnapshotKind::Online), ExpectedHeaderClass::Online)
        | (Err(RestoreError::ManifestVerification(_)), ExpectedHeaderClass::Refusal) => {}
        (observed, expected) => panic!(
            "classifier/oracle mismatch in case `{name}`: observed {observed:?}, expected {expected:?}"
        ),
    }
    let on_disk = fs::read(snapshot.join("manifest.json")).expect("manifest still readable");
    assert_eq!(
        on_disk, raw,
        "manifest bytes changed after classification in `{name}`"
    );
}

/// Deterministic xorshift64* byte strings (std only; the fixed seed keeps
/// every case reproducible).
fn hostile_random_inputs(seed: u64, count: usize, max_len: usize) -> Vec<Vec<u8>> {
    let mut state = (seed ^ 0x9E37_79B9_7F4A_7C15) | 1;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state.wrapping_mul(0x2545_F491_4F6C_DD1D)
    };
    (0..count)
        .map(|_| {
            let len = (next() as usize) % (max_len + 1);
            (0..len).map(|_| next() as u8).collect()
        })
        .collect()
}

/// Accepted-seed control: decode(encode(x)) == x on the crate's own
/// encoders, and the classifier accepts both seeds with the right kind.
#[test]
fn hostile_accepted_seeds_roundtrip_and_classify() {
    let v1 = hostile_v1_seed();
    let decoded: Manifest = serde_json::from_slice(&v1).expect("v1 decode");
    let reencoded = serde_json::to_vec(&decoded).expect("v1 re-encode");
    assert_eq!(reencoded, v1, "v1 serde roundtrip must be byte-stable");
    assert_eq!(
        header_oracle(&v1),
        ExpectedHeaderClass::Legacy,
        "v1 seed classifies legacy"
    );
    classify_and_check("v1_seed", &v1);

    let v2_raw = online_manifest::encode(
        &online_manifest::decode(&String::from_utf8(hostile_v2_seed()).expect("v2 seed is utf-8"))
            .expect("v2 decode"),
    )
    .expect("v2 re-encode");
    let v2 = v2_raw.into_bytes();
    assert!(
        v2.ends_with(b"\n"),
        "the crate's v2 writer appends a trailing newline"
    );
    assert_eq!(
        header_oracle(&v2),
        ExpectedHeaderClass::Online,
        "v2 seed classifies online"
    );
    classify_and_check("v2_seed", &v2);
}

/// Typed refusals for non-manifest inputs: not JSON, not UTF-8, a JSON
/// scalar, an array, nesting far beyond the decoder's recursion bound,
/// and right-keyed objects with wrong-typed values.
#[test]
fn hostile_non_manifest_inputs_refuse_typed() {
    let deep = format!("{}1{}", "[".repeat(5_000), "]".repeat(5_000));
    let cases = [
        ("not_json", b"manifest.json: definitely not json".to_vec()),
        ("invalid_utf8", vec![0xFF, 0xFE, b'{', b'}']),
        ("json_scalar", b"1".to_vec()),
        ("json_array", b"[1, 2, 3]".to_vec()),
        ("deep_nesting_5000", deep.into_bytes()),
        ("version_as_string", br#"{"format_version": "1"}"#.to_vec()),
        ("version_missing", br#"{"created_at_unix_ns": 1}"#.to_vec()),
        ("version_null", br#"{"format_version": null}"#.to_vec()),
    ];
    for (name, raw) in cases {
        classify_and_check(name, &raw);
    }
}

/// Header mutations rewritten by PARSING the real JSON object: the
/// format_version and kind fields are edited as parsed values and
/// re-serialized; every outcome must equal the independent oracle.
#[test]
fn hostile_parsed_field_mutations_match_oracle() {
    let mutations: Vec<(&str, Value)> = vec![
        ("version_u32_max", Value::from(u32::MAX as u64)),
        ("version_zero", Value::from(0u64)),
        ("version_three", Value::from(3u64)),
        ("version_negative", Value::from(-1i64)),
        ("version_float", Value::from(1.5f64)),
        ("version_string", Value::from("1")),
        ("version_null", Value::Null),
        ("kind_online", Value::from("online")),
        ("kind_offline", Value::from("offline")),
        ("kind_unknown", Value::from("weird")),
        ("kind_number", Value::from(42u64)),
        ("kind_null", Value::Null),
        ("kind_object", serde_json::json!({})),
    ];
    let seeds = [("v1", hostile_v1_seed()), ("v2", hostile_v2_seed())];
    for (seed_name, raw) in seeds {
        let mut parsed: Value = serde_json::from_slice(&raw).expect("seed parses");
        let is_v2 = seed_name == "v2";
        for (mutation_name, replacement) in &mutations {
            // v1 classification ignores `kind`; only v2 headers carry it.
            let touches_kind = mutation_name.starts_with("kind_");
            if !is_v2 && touches_kind {
                continue;
            }
            let field = if touches_kind {
                "kind"
            } else {
                "format_version"
            };
            let old = parsed.clone();
            parsed
                .as_object_mut()
                .expect("seed is an object")
                .insert(field.to_string(), replacement.clone());
            let mutated = serde_json::to_vec(&parsed).expect("re-encode cannot fail");
            classify_and_check(&format!("{seed_name}/{mutation_name}"), &mutated);
            parsed = old;
        }
        // Removing the `kind` field entirely (v2 only).
        if is_v2 {
            parsed
                .as_object_mut()
                .expect("object")
                .remove("kind")
                .expect("kind was present");
            let mutated = serde_json::to_vec(&parsed).expect("re-encode");
            classify_and_check("v2/kind_removed", &mutated);
        }
    }
}

/// The EMPTY prefix plus every proper prefix of both seeds, and a
/// single-byte replacement by 00/ff/7f/80 at EVERY offset (both seeds are
/// far below 512 bytes, so no stride skipping applies). Every outcome
/// must equal the independent oracle.
#[test]
fn hostile_prefix_and_replacement_matrices_match_oracle() {
    let seeds = [("v1", hostile_v1_seed()), ("v2", hostile_v2_seed())];
    for (seed_name, raw) in seeds {
        for (index, prefix) in (0..raw.len()).map(|end| raw[..end].to_vec()).enumerate() {
            classify_and_check(&format!("{seed_name}/prefix/{index}"), &prefix);
        }
        for (offset, original) in raw.iter().enumerate() {
            for replacement in [0x00u8, 0xFF, 0x7F, 0x80] {
                if replacement == *original {
                    continue;
                }
                let mut mutated = raw.clone();
                mutated[offset] = replacement;
                classify_and_check(
                    &format!("{seed_name}/replace/{offset}/0x{replacement:02x}"),
                    &mutated,
                );
            }
        }
    }
}

/// N deterministic xorshift byte strings (fixed seed): every outcome is
/// typed and matches the oracle.
#[test]
fn hostile_random_inputs_match_oracle() {
    for (index, input) in hostile_random_inputs(0x2152_F00D, 64, 96)
        .into_iter()
        .enumerate()
    {
        classify_and_check(&format!("random/{index}"), &input);
    }
}

/// Size invariance: a whitespace-padded manifest classifies identically to
/// the unpadded one, and a huge non-JSON manifest refuses typed.
///
/// FINDING for the owner (task #2152, documented, not invented):
/// `classify_snapshot_kind` has NO read cap — it reads the whole manifest
/// into memory (`read_to_string`). The allocation shape of that unbounded
/// read cannot be probed here (the crate's counting test allocator is
/// private to the format_stamp test subtree), so only the behavioral
/// invariance and the typed refusal of an oversized non-JSON file are
/// pinned; capping the read is the owner's call.
#[test]
fn hostile_size_invariance_and_large_non_json_refusal() {
    let padded = {
        let mut padded = hostile_v1_seed();
        padded.resize(padded.len() + 64 * 1024, b'\n');
        padded
    };
    assert_eq!(
        header_oracle(&padded),
        ExpectedHeaderClass::Legacy,
        "a whitespace-padded v1 manifest classifies like the seed"
    );
    classify_and_check("v1_padded_64k_whitespace", &padded);

    let big = vec![b'a'; 8 * 1024 * 1024];
    classify_and_check("8_mib_non_json", &big);
}
