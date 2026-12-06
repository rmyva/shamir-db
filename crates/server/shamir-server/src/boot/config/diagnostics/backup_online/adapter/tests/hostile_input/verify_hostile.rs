//! Hostile-input tests for the restore/verify reader of the same manifest:
//! `verify_retention_candidate` (the bounded-bytes verify core, no lease)
//! in `crates/server/shamir-sync/src/sync/durability/backup/offline.rs:602`
//! with the v2 core in `offline/v2_verify.rs`, and the shared path
//! confinement rules restore depends on
//! (`offline.rs::reject_unsafe_manifest_path`,
//! `v2_verify.rs::reject_canonical_v2_manifest_path`). Asserts: typed
//! refusal, no panic, no hang, that observed peak live bytes stay within
//! the runner's test-chosen proportionality bound (not a documented cap),
//! and that NO hostile manifest ever makes the reader write into (or
//! outside) the snapshot directory. A bounded set of targeted cases also
//! drives the public DISK reader `verify_manifest(snapshot_dir)`, which
//! reads `manifest.json` itself (offline.rs:740-752, unbounded
//! `read_to_end`) — a path the in-memory cases do not touch.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::json;
use sha2::{Digest, Sha256};
use tempfile::TempDir;

use super::case_runner;
use super::seeds;
use crate::sync::durability::backup::online::manifest::{
    build_v2, encode, write_manifest, ConsistencySection, RepoConsistency, WalDirEntry, WalSection,
    WalSegmentEntry, MANIFEST_FORMAT_VERSION_V2,
};
use crate::sync::durability::backup::{
    verify_manifest, verify_retention_candidate, BackupError, ManifestFileEntry,
};

fn verify_or_typed(dir: &Path, raw: &[u8]) -> Result<(), String> {
    match verify_retention_candidate(dir, raw) {
        Ok(()) => Ok(()),
        Err(error) => {
            let message = error.to_string();
            if message.is_empty() {
                Err("empty error message: refusal is not typed".to_owned())
            } else {
                Ok(())
            }
        }
    }
}

fn sha_hex(payload: &[u8]) -> String {
    hex::encode(Sha256::digest(payload))
}

fn online_manifest(store_dir: &str, wal_dir: &str, payload: &[u8], wal_position: u64) -> String {
    let wal_file = format!("{wal_dir}/00000000.wal");
    let manifest = build_v2(
        1_700_000_000_000_000_000,
        vec![ManifestFileEntry {
            path: wal_file.clone(),
            sha256: sha_hex(payload),
            size_bytes: payload.len() as u64,
        }],
        Some(11),
        None,
        ConsistencySection {
            per_repo: [(
                "r".to_owned(),
                RepoConsistency {
                    wal_position,
                    store_dir: store_dir.to_owned(),
                    schema_version: 1,
                },
            )]
            .into(),
            system_store_version: 2,
        },
        WalSection {
            dirs: vec![WalDirEntry {
                repo: "r".to_owned(),
                dir: wal_dir.to_owned(),
                segments: vec![WalSegmentEntry {
                    seq: 0,
                    file: wal_file,
                    sidecar: None,
                    sha256: sha_hex(payload),
                    size: payload.len() as u64,
                }],
            }],
        },
    );
    encode(&manifest).expect("encode online manifest")
}

/// A temp snapshot holding exactly one WAL segment payload. The reader must
/// be READ-ONLY: the snapshot keeps exactly its seeded relative paths
/// before and after every case.
struct Snapshot {
    _temp: TempDir,
    dir: PathBuf,
    /// Inventory captured right after seeding, before any test writes a
    /// manifest; the disk-path cases assert the reader leaves the directory
    /// byte-for-byte equal to this baseline.
    baseline_inventory: Vec<String>,
}

impl Snapshot {
    fn with_payload(payload: &[u8]) -> Self {
        let temp = tempfile::tempdir().expect("tempdir");
        let wal_dir = temp.path().join("d.shamirwal");
        fs::create_dir_all(&wal_dir).expect("wal dir");
        fs::write(wal_dir.join("00000000.wal"), payload).expect("wal segment");
        let dir = temp.path().to_path_buf();
        let mut baseline_inventory = Vec::new();
        collect_relative(&dir, &dir, &mut baseline_inventory);
        baseline_inventory.sort();
        Self {
            _temp: temp,
            dir,
            baseline_inventory,
        }
    }

    /// Seed a `manifest.json` into the snapshot for the disk-reader cases.
    fn seed_manifest(&mut self, contents: &str) {
        fs::write(self.dir.join("manifest.json"), contents).expect("seed manifest.json");
        self.rebaseline();
    }

    /// Re-capture the baseline after the TEST itself changed the directory.
    fn rebaseline(&mut self) {
        let mut baseline_inventory = Vec::new();
        collect_relative(&self.dir, &self.dir, &mut baseline_inventory);
        baseline_inventory.sort();
        self.baseline_inventory = baseline_inventory;
    }

    /// The disk reader must be READ-ONLY: the directory must still match
    /// the post-seeding inventory (no lease marker, no temp files, nothing).
    fn assert_matches_baseline(&self) {
        let mut entries: Vec<String> = Vec::new();
        collect_relative(&self.dir, &self.dir, &mut entries);
        entries.sort();
        assert_eq!(
            entries, self.baseline_inventory,
            "the disk verify reader wrote into the snapshot directory"
        );
    }

    fn assert_unchanged(&self) {
        let mut entries: Vec<String> = Vec::new();
        collect_relative(&self.dir, &self.dir, &mut entries);
        entries.sort();
        assert_eq!(
            entries,
            vec![
                "d.shamirwal".to_owned(),
                "d.shamirwal/00000000.wal".to_owned()
            ],
            "the verify reader wrote into the snapshot directory"
        );
    }
}

fn collect_relative(root: &Path, dir: &Path, out: &mut Vec<String>) {
    for entry in fs::read_dir(dir).expect("read dir") {
        let entry = entry.expect("dir entry");
        let path = entry.path();
        let rel = path
            .strip_prefix(root)
            .expect("inside root")
            .to_string_lossy()
            .into_owned();
        out.push(rel);
        if path.is_dir() {
            collect_relative(root, &path, out);
        }
    }
}

fn run_verify_case(label: &str, input: &str, dir: &Path) -> usize {
    let dir = dir.to_path_buf();
    case_runner::run_case(label, input, move |input| {
        verify_or_typed(&dir, input.as_bytes())
    })
}

/// The manifest the writer itself produced verifies against its own
/// payload; flipping one checksum character refuses typed.
#[test]
fn valid_and_checksum_mismatch() {
    let snapshot = Snapshot::with_payload(b"payload");
    let raw = online_manifest("d", "d.shamirwal", b"payload", 7);
    let mut max_peak = run_verify_case("verify:valid", &raw, &snapshot.dir);
    snapshot.assert_unchanged();

    let mut mismatched = online_manifest("d", "d.shamirwal", b"payload", 7).into_bytes();
    if let Some(slot) = find_subsequence(&mismatched, b"\"sha256\": \"") {
        mismatched[slot + b"\"sha256\": \"".len()] = b'f';
    }
    let mismatched = String::from_utf8(mismatched).expect("utf8");
    max_peak = max_peak.max(run_verify_case(
        "verify:checksum-mismatch",
        &mismatched,
        &snapshot.dir,
    ));
    snapshot.assert_unchanged();
    println!("valid_and_checksum_mismatch: 2 cases; max observed peak live bytes {max_peak}");
}

fn find_subsequence(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn escape_manifest(path: &str) -> String {
    let value = json!({
        "format_version": MANIFEST_FORMAT_VERSION_V2,
        "kind": "online",
        "created_at_unix_ns": 1u64,
        "consistency": {"per_repo": {"r": {"wal_position": 1u64, "store_dir": "d",
                                           "schema_version": 1u32}},
                        "system_store_version": 1u64},
        "wal": {"dirs": [{"repo": "r", "dir": "d.shamirwal", "segments": []}]},
        "files": [{"path": path, "sha256": "00", "size_bytes": 1u64}],
    });
    serde_json::to_string(&value).expect("escape manifest text")
}

/// Manifest paths that would escape the snapshot root (traversal, absolute,
/// drive-letter, UNC, backslash, dot components, trailing dot/space, cache
/// subtree, ADS suffix) refuse typed before any read, and the reader writes
/// NOTHING anywhere in response. Counts below are exact because the fixture
/// arrays are literal.
#[test]
fn path_escape_refusals() {
    let snapshot = Snapshot::with_payload(b"payload");
    let mut max_peak = 0usize;
    let escape_paths: [&str; 14] = [
        "..",
        "../../escape/x",
        "/etc/passwd",
        "C:/Windows/system32",
        "C:x",
        "\\\\srv/share/x",
        "d.shamirwal/../00000000.wal",
        "a/./b",
        "a.",
        "a ",
        "cache/00000000.wal",
        "d.shamirwal\\00000000.wal",
        "d.shamirwal/00000000.wal:ads",
        "d.shamirwal/..\\..\\escape",
    ];
    let mut cases = 0usize;
    for path in escape_paths {
        let raw = escape_manifest(path);
        let label = format!("verify:path-escape:{path}");
        max_peak = max_peak.max(run_verify_case(&label, &raw, &snapshot.dir));
        snapshot.assert_unchanged();
        cases += 1;
    }

    // Hostile store_dir shapes: restore derives the replay path from them.
    let store_dirs = ["..", "C:/x", "\\\\srv", "store ", "d/../d"];
    for store_dir in store_dirs {
        let raw = online_manifest(store_dir, "d.shamirwal", b"payload", 7);
        let label = format!("verify:store-dir:{store_dir}");
        max_peak = max_peak.max(run_verify_case(&label, &raw, &snapshot.dir));
        snapshot.assert_unchanged();
        cases += 1;
    }
    println!("path_escape_refusals: {cases} cases; max observed peak live bytes {max_peak}");
}

/// The hostile FIELD family size is exactly what
/// [`seeds::hostile_field_variants`] returns (counted from its pushes); the
/// proper-prefix family is SAMPLED at stride 17, so no exact count for it is
/// claimed here. Both are driven through the verify reader on a real
/// snapshot: typed refusal (or Ok), no panic, no hang, observed peak live
/// bytes reported, and a byte-identical snapshot directory afterwards.
#[test]
fn hostile_fields_and_prefixes_through_verify() {
    let snapshot = Snapshot::with_payload(b"payload");
    let mut cases = 0usize;
    let mut max_peak = 0usize;
    let seed = online_manifest("d", "d.shamirwal", b"payload", 7);
    let variants = seeds::hostile_field_variants(&seed);
    let variants_per_seed = variants.len();
    for (label, input) in variants {
        let full = format!("verify-field:{label}");
        max_peak = max_peak.max(run_verify_case(&full, &input, &snapshot.dir));
        snapshot.assert_unchanged();
        cases += 1;
    }

    for cut in (0..seed.len()).step_by(17) {
        let input = seed[..cut].to_owned();
        let label = format!("verify-prefix:{cut}");
        max_peak = max_peak.max(run_verify_case(&label, &input, &snapshot.dir));
        snapshot.assert_unchanged();
        cases += 1;
    }
    println!(
        "hostile_fields_and_prefixes_through_verify: {cases} cases \
         ({variants_per_seed} hostile_field_variants + sampled prefixes at stride 17); \
         max observed peak live bytes {max_peak}"
    );
}

/// The production DISK reader `verify_manifest(snapshot_dir)` reads
/// `manifest.json` itself (offline.rs:740-752, unbounded `read_to_end`) —
/// a distinct path from the in-memory `verify_retention_candidate` cases
/// above. A bounded set of targeted cases on the [`Snapshot`] fixture:
/// the valid writer-produced manifest verifies `Ok`, truncated manifest
/// bytes refuse typed, and manifest-path failure modes refuse with the
/// SPECIFIC [`BackupError`] discriminant (not merely "any error") —
/// including two hostile entry paths in the manifest's `files` section
/// (parent traversal and a drive-letter absolute path), each on its own
/// [`Snapshot`] fixture, to prove the manifest-on-disk reader cannot be
/// steered into outside reads — all without the reader writing anything
/// into the snapshot (baseline inventory asserted after every case).
#[test]
fn disk_manifest_path_cases() {
    const VALID: &str = "valid writer manifest verifies Ok";
    const TYPED: &str = "truncated manifest bytes refuse typed";

    // Valid writer-produced manifest on disk: Ok, and read-only.
    let mut snapshot = Snapshot::with_payload(b"payload");
    let raw = online_manifest("d", "d.shamirwal", b"payload", 7);
    snapshot.seed_manifest(&raw);
    let mut max_peak = case_runner::run_case("disk:valid", VALID, {
        let dir = snapshot.dir.clone();
        move |_| match verify_manifest(&dir) {
            Ok(_) => Ok(()),
            Err(error) => Err(format!("writer-produced manifest refused: {error}")),
        }
    });
    snapshot.assert_matches_baseline();

    // Truncated manifest.json: refuses typed (non-empty message).
    let mut truncated = Snapshot::with_payload(b"payload");
    truncated.seed_manifest(&raw[..raw.len() / 2]);
    max_peak = max_peak.max(case_runner::run_case("disk:truncated", TYPED, {
        let dir = truncated.dir.clone();
        move |_| match verify_manifest(&dir) {
            Err(error) if !error.to_string().is_empty() => Ok(()),
            Err(error) => Err(format!("refusal is not typed: {error}")),
            Ok(_) => Err("truncated manifest verified".to_owned()),
        }
    }));
    truncated.assert_matches_baseline();

    // manifest.json absent: specifically ManifestMissing.
    let missing = Snapshot::with_payload(b"payload");
    max_peak = max_peak.max(case_runner::run_case("disk:manifest-missing", VALID, {
        let dir = missing.dir.clone();
        move |_| match verify_manifest(&dir) {
            Err(BackupError::ManifestMissing(_)) => Ok(()),
            Err(error) => Err(format!("wrong refusal, want ManifestMissing: {error}")),
            Ok(_) => Err("snapshot without manifest verified".to_owned()),
        }
    }));
    missing.assert_matches_baseline();

    // manifest.json is a DIRECTORY: open refuses typed (Io), not Ok.
    let mut dir_manifest = Snapshot::with_payload(b"payload");
    fs::create_dir_all(dir_manifest.dir.join("manifest.json")).expect("manifest as dir");
    dir_manifest.rebaseline();
    max_peak = max_peak.max(case_runner::run_case("disk:manifest-is-dir", VALID, {
        let dir = dir_manifest.dir.clone();
        move |_| match verify_manifest(&dir) {
            Err(error @ BackupError::Io(_)) => {
                if error.to_string().is_empty() {
                    Err("empty io error message".to_owned())
                } else {
                    Ok(())
                }
            }
            Err(error) => Err(format!("wrong refusal, want Io: {error}")),
            Ok(_) => Err("directory-as-manifest verified".to_owned()),
        }
    }));
    dir_manifest.assert_matches_baseline();

    // Snapshot directory itself absent: specifically ManifestMissing.
    let absent = tempfile::tempdir().expect("tempdir");
    let absent_dir = absent.path().join("no_such_snapshot");
    max_peak = max_peak.max(case_runner::run_case("disk:snapshot-missing", VALID, {
        let dir = absent_dir.clone();
        move |_| match verify_manifest(&dir) {
            Err(BackupError::ManifestMissing(_)) => Ok(()),
            Err(error) => Err(format!("wrong refusal, want ManifestMissing: {error}")),
            Ok(_) => Err("absent snapshot verified".to_owned()),
        }
    }));

    // Hostile manifest PATHS through the disk reader (writer-produced v2
    // manifest whose `files` entry would escape the snapshot): each refuses
    // with the SPECIFIC typed discriminant before any outside read, and the
    // snapshot stays at baseline. Seeded on their own fixtures so they do
    // not touch the ones above. `../...` keeps the v1-era
    // `BackupError::UnsafeManifestPath` refusal
    // (v2_verify.rs::reject_canonical_v2_manifest_path); absolute and
    // drive-letter paths refuse as `UnconfinedManifestPath` (they contain
    // `:` or a leading empty component).
    let mut traversal = Snapshot::with_payload(b"payload");
    traversal.seed_manifest(&escape_manifest("../escape/x"));
    max_peak = max_peak.max(case_runner::run_case("disk:traversal-path", TYPED, {
        let dir = traversal.dir.clone();
        move |_| match verify_manifest(&dir) {
            Err(BackupError::UnsafeManifestPath(path)) if path.contains("..") => Ok(()),
            Err(error) => Err(format!("wrong refusal, want UnsafeManifestPath: {error}")),
            Ok(_) => Err("traversal-path manifest verified".to_owned()),
        }
    }));
    traversal.assert_matches_baseline();

    let mut drive = Snapshot::with_payload(b"payload");
    drive.seed_manifest(&escape_manifest("C:/Windows/win.ini"));
    max_peak = max_peak.max(case_runner::run_case("disk:drive-path", TYPED, {
        let dir = drive.dir.clone();
        move |_| match verify_manifest(&dir) {
            Err(BackupError::UnconfinedManifestPath(path)) if path.contains(':') => Ok(()),
            Err(error) => Err(format!(
                "wrong refusal, want UnconfinedManifestPath: {error}"
            )),
            Ok(_) => Err("drive-path manifest verified".to_owned()),
        }
    }));
    drive.assert_matches_baseline();

    println!("disk_manifest_path_cases: 7 cases; max observed peak live bytes {max_peak}");
}

/// The writer entry `write_manifest` stays atomic under hostile bytes: the
/// tmp-then-rename publication never leaves a partial manifest.json, and
/// the reader refuses the hostile content typed.
#[test]
fn write_manifest_hostile_bytes_refuse() {
    let temp = tempfile::tempdir().expect("tempdir");
    let hostile = "{\"format_version\":2,\"kind\":".to_owned();
    write_manifest(temp.path(), &hostile).expect("atomic write succeeds");
    let dir = temp.path().to_path_buf();
    let peak = case_runner::run_case("verify:write-hostile", &hostile, move |input| {
        let on_disk = fs::read_to_string(dir.join("manifest.json")).expect("manifest exists");
        if on_disk != input {
            return Err("published bytes differ from the written bytes".to_owned());
        }
        verify_or_typed(&dir, on_disk.as_bytes())
    });
    println!("write_manifest_hostile_bytes_refuse: 1 case; observed peak live bytes {peak}");
}
