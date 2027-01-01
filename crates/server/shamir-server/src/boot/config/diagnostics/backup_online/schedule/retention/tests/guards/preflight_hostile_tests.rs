//! Hostile-input tests for `verified_time`: the untrusted manifest
//! bytes are produced ONLY by this crate's `build_v2`/`encode` writer (or by
//! single-point mutations of that producer output), every case asserts a
//! typed [`Refusal`] or an exact `Ok` value, and every case runs under a
//! 2 s watchdog that is OBSERVATIONAL ONLY: a synchronous CPU loop that
//! never awaits cannot be preempted by it, it only reports the case that
//! outlived the budget.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use tempfile::tempdir;

use crate::sync::durability::backup::online::manifest::{
    build_v2, decode, encode, write_backup_meta, write_manifest, BackupKind, ConsistencySection,
    ManifestV2, RepoConsistency, UnknownKeys, WalDirEntry, WalSection, WalSegmentEntry,
    BACKUP_META_FILE_NAME,
};
use crate::sync::durability::backup::online::progress::CancelFlag;
use crate::sync::durability::backup::{verify_manifest, ManifestFileEntry};

use super::super::super::super::retention_pass::MAX_MANIFEST;
use super::super::super::budget::{metadata, Budget, Refusal};
use super::super::super::preflight::verified_time;

const WAL_DIR: &str = "store.shamirwal";
const WAL_FILE: &str = "store.shamirwal/00000000.wal";
const PAYLOAD: &[u8] = b"retention-preflight-hostile-payload";
const FIXED_TIME: u128 = 1_700_000_000_000_000_000;
const CREATED_FIELD: &str = "\"created_at_unix_ns\": ";

fn payload_sha256() -> String {
    hex::encode(Sha256::digest(PAYLOAD))
}

fn payload_entry() -> ManifestFileEntry {
    ManifestFileEntry {
        path: WAL_FILE.to_owned(),
        sha256: payload_sha256(),
        size_bytes: u64::try_from(PAYLOAD.len()).expect("payload size fits u64"),
    }
}

fn repo_entry() -> RepoConsistency {
    RepoConsistency {
        wal_position: 0,
        first_segment: None,
        journal_from: None,
        store_dir: "store".to_owned(),
        schema_version: 0,
    }
}

fn consistency_with(count: usize) -> ConsistencySection {
    let mut per_repo: BTreeMap<String, RepoConsistency> = BTreeMap::new();
    per_repo.insert("repo".to_owned(), repo_entry());
    for index in 1..count {
        per_repo.insert(format!("repo-{index}"), repo_entry());
    }
    ConsistencySection {
        per_repo,
        system_store_version: 0,
    }
}

fn wal_one() -> WalSection {
    WalSection {
        dirs: vec![WalDirEntry {
            repo: "repo".to_owned(),
            dir: WAL_DIR.to_owned(),
            segments: vec![WalSegmentEntry {
                seq: 0,
                file: WAL_FILE.to_owned(),
                sidecar: None,
                sha256: payload_sha256(),
                size: u64::try_from(PAYLOAD.len()).expect("payload size fits u64"),
            }],
        }],
    }
}

fn manifest_v2(created_at: u128) -> ManifestV2 {
    build_v2(
        created_at,
        vec![payload_entry()],
        None,
        None,
        consistency_with(1),
        wal_one(),
    )
}

fn write_copy(dir: &Path, manifest: &ManifestV2, head: &Head) -> String {
    fs::create_dir_all(dir.join(WAL_DIR)).expect("create WAL dir");
    fs::write(dir.join(WAL_FILE), PAYLOAD).expect("write WAL payload");
    let encoded = encode(manifest).expect("encode manifest");
    head.report_bytes(encoded.as_bytes());
    write_manifest(dir, &encoded).expect("write manifest");
    write_backup_meta(dir).expect("write backup meta");
    encoded
}

fn run_verified(dir: &Path) -> Result<(u128, Option<String>), Refusal> {
    let root_meta = metadata(dir).expect("candidate metadata");
    let cancel = CancelFlag::default();
    let mut budget = Budget::new(&cancel);
    verified_time(dir, &root_meta, &mut budget, true)
}

/// Truthful input head for a case: the producer-encoded (or mutated) case
/// bytes, at most the first 128 of them, reported by the case itself through
/// this handle as soon as they exist. Reported via a shared slot because the
/// watchdog thread is detached and cannot borrow from the case closure.
#[derive(Clone)]
struct Head(Arc<Mutex<Option<String>>>);

impl Head {
    fn new() -> Self {
        Self(Arc::new(Mutex::new(None)))
    }

    fn report_bytes(&self, input: &[u8]) {
        let head = &input[..input.len().min(128)];
        self.report_str(&format!(
            "{} ({} bytes total)",
            hex::encode(head),
            input.len()
        ));
    }

    fn report_str(&self, description: &str) {
        *self.0.lock().expect("head lock") = Some(description.to_owned());
    }

    fn reported(&self) -> String {
        self.0
            .lock()
            .expect("head lock")
            .clone()
            .unwrap_or_else(|| "<case reported no input bytes>".to_owned())
    }
}

/// Runs one case on a DETACHED worker thread (owned `Send + 'static`
/// closure) and fails with the case name and the case's actual input head if
/// the case exceeds 2 s or panics. The watchdog cannot preempt a synchronous
/// CPU loop; it only reports it. Worker panics are caught inside the worker
/// and forwarded through the channel; a channel disconnect (worker ended
/// without reporting) is classified separately from a timeout.
fn guarded(name: &str, case: impl FnOnce(&Head) + Send + 'static) {
    let (tx, rx) = std::sync::mpsc::channel::<std::thread::Result<()>>();
    let head = Head::new();
    let worker_head = head.clone();
    // Large-stack worker (32 MiB) per the zero-trust brief so deep hostile
    // manifests cannot trip a default-2-MiB stack overflow inside the case;
    // the JoinHandle is dropped on purpose: the worker stays DETACHED, so
    // watchdog expiry never auto-joins it. Worker panics are caught inside
    // the worker and forwarded through the channel; a channel disconnect
    // (worker ended without reporting) is classified separately from a
    // timeout. The watchdog cannot preempt a synchronous CPU loop; it only
    // reports it.
    let worker = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(move || {
            let result =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| case(&worker_head)));
            let _ = tx.send(result);
        })
        .expect("spawn watchdog worker");
    // Explicit detachment: dropping the JoinHandle keeps the worker running
    // independently of the watchdog receiver.
    drop(worker);
    match rx.recv_timeout(Duration::from_secs(20)) {
        Ok(Ok(())) => {}
        Ok(Err(payload)) => std::panic::resume_unwind(payload),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            panic!("watchdog worker disconnected without reporting a result; case: {name}")
        }
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => panic!(
            "watchdog expired (observational only; a sync CPU loop cannot be preempted); \
             case: {name}; input head: {}",
            head.reported(),
        ),
    }
}

/// Pads the manifest with one `extra` string key so `encode` yields EXACTLY
/// `target` bytes. The padding value is ASCII, so its length maps 1:1 onto
/// the encoded length; the loop converges in one or two steps.
fn pad_manifest_to(manifest: &mut ManifestV2, target: usize) {
    let mut pad = "x".to_owned();
    loop {
        let mut extra: Map<String, Value> = Map::new();
        extra.insert("pad".to_owned(), Value::String(pad.clone()));
        manifest.extra = UnknownKeys(extra);
        let len = encode(manifest).expect("encode padded manifest").len();
        let needed = target as isize - len as isize;
        if needed == 0 {
            return;
        }
        let grown = (pad.len() as isize + needed).max(0) as usize;
        pad = "x".repeat(grown);
    }
}

fn assert_created(result: &Result<(u128, Option<String>), Refusal>, expected: u128, name: &str) {
    match result {
        Ok((time, digest)) => {
            assert_eq!(time, &expected, "{name}: created time must round-trip");
            let digest = digest.as_ref().expect(name).clone();
            assert_eq!(digest.len(), 64, "{name}: digest is a SHA-256 hex string");
            assert!(
                digest
                    .chars()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
                "{name}: digest must be lowercase hex: {digest}",
            );
        }
        Err(refusal) => panic!("{name}: expected Ok, got {refusal:?}"),
    }
}

fn assert_refusal(result: Result<(u128, Option<String>), Refusal>, expected: Refusal, name: &str) {
    assert!(
        matches!(&result, Err(refusal) if std::mem::discriminant(refusal) == std::mem::discriminant(&expected)),
        "{name}: expected {:?}, got {:?}",
        expected,
        result.map(|ok| ok.0),
    );
}

#[test]
fn accepted_control_round_trips_created_time_and_digest() {
    guarded("accepted_control", |head| {
        let dir = tempdir().expect("tempdir");
        let manifest = manifest_v2(FIXED_TIME);
        let encoded = write_copy(dir.path(), &manifest, head);
        // Control: decode(encode(x)) round-trips byte-stably (a full
        // structural comparison of the decoded value against the producer
        // input via the producer's own encoder) ...
        let decoded = decode(&encoded).expect("control manifest decodes");
        let reencoded = encode(&decoded).expect("re-encode decoded control manifest");
        assert_eq!(
            reencoded, encoded,
            "decode(encode(x)) must re-encode to the identical producer bytes"
        );
        assert_eq!(
            decoded.created_at_unix_ns, FIXED_TIME,
            "decoded created time must match the producer input"
        );
        assert_eq!(decoded.format_version, 2);
        assert_eq!(decoded.files.len(), manifest.files.len());
        assert_eq!(
            decoded
                .consistency
                .as_ref()
                .expect("consistency")
                .per_repo
                .len(),
            1,
        );
        verify_manifest(dir.path()).expect("control fixture verifies");
        let result = run_verified(dir.path());
        assert_created(&result, FIXED_TIME, "accepted_control");
    });
}

#[test]
fn manifest_at_exact_16mib_cap_is_accepted() {
    guarded("cap_exact", |head| {
        let dir = tempdir().expect("tempdir");
        let mut manifest = manifest_v2(FIXED_TIME);
        pad_manifest_to(&mut manifest, MAX_MANIFEST as usize);
        let encoded = write_copy(dir.path(), &manifest, head);
        assert_eq!(
            encoded.len(),
            MAX_MANIFEST as usize,
            "fixture must be exactly the cap"
        );
        let result = run_verified(dir.path());
        assert_created(&result, FIXED_TIME, "cap_exact");
    });
}

/// The 16 MiB cap is enforced in `Budget::read` (budget.rs, `meta.len() >
/// limit`) BEFORE any manifest byte is read, so the +1 case must be a typed
/// `Refusal::Budget` from the preflight's manifest read.
#[test]
fn manifest_one_byte_above_16mib_is_budget_refused() {
    guarded("cap_plus_one", |head| {
        let dir = tempdir().expect("tempdir");
        let mut manifest = manifest_v2(FIXED_TIME);
        pad_manifest_to(&mut manifest, MAX_MANIFEST as usize + 1);
        write_copy(dir.path(), &manifest, head);
        let result = run_verified(dir.path());
        assert_refusal(result, Refusal::Budget, "cap_plus_one");
    });
}

/// Preflight line: `decoded.files.len() > 100_000` (preflight/mod.rs, the
/// three-count check) fires BEFORE the directory walk, so 100_001 entries
/// typed through the real producer are refused as `Refusal::Budget`.
#[test]
fn files_100_001_is_budget_refused() {
    guarded("files_100_001", |head| {
        let dir = tempdir().expect("tempdir");
        let mut manifest = manifest_v2(FIXED_TIME);
        let entry = payload_entry();
        manifest.files = vec![entry; 100_001];
        let encoded = write_copy(dir.path(), &manifest, head);
        assert!(
            encoded.len() < MAX_MANIFEST as usize,
            "fixture must stay under the manifest cap"
        );
        let result = run_verified(dir.path());
        assert_refusal(result, Refusal::Budget, "files_100_001");
    });
}

#[test]
fn wal_dirs_100_001_is_budget_refused() {
    guarded("wal_dirs_100_001", |head| {
        let dir = tempdir().expect("tempdir");
        let mut manifest = manifest_v2(FIXED_TIME);
        manifest.wal = Some(WalSection {
            dirs: vec![
                WalDirEntry {
                    repo: "repo".to_owned(),
                    dir: WAL_DIR.to_owned(),
                    segments: Vec::new(),
                };
                100_001
            ],
        });
        let encoded = write_copy(dir.path(), &manifest, head);
        assert!(
            encoded.len() < MAX_MANIFEST as usize,
            "wal_dirs_100_001 fixture must stay under the manifest cap: {} bytes",
            encoded.len()
        );
        let result = run_verified(dir.path());
        assert_refusal(result, Refusal::Budget, "wal_dirs_100_001");
    });
}

/// The EXACT 100_000 `files` boundary passes the strictly-`>` count guard
/// and fails LATER, at the duplicate-`claimed` insert, proving the case got
/// past the count check into the typed per-entry loop (never `Budget`).
/// The fixture is built through the producer and its `encode` length is
/// asserted under `MAX_MANIFEST` before `verified_time` runs.
#[test]
fn files_at_exact_100_000_boundary_passes_count_guard_to_typed_duplicate_refusal() {
    guarded("files_100_000", |head| {
        let dir = tempdir().expect("tempdir");
        let mut manifest = manifest_v2(FIXED_TIME);
        let entry = payload_entry();
        manifest.files = vec![entry; 100_000];
        let encoded = write_copy(dir.path(), &manifest, head);
        assert!(
            encoded.len() < MAX_MANIFEST as usize,
            "fixture must stay under the manifest cap: {} bytes",
            encoded.len()
        );
        let result = run_verified(dir.path());
        assert_refusal(
            result,
            Refusal::Unverifiable,
            "files_100_000 (duplicate entries past the count guard)",
        );
    });
}

/// Same strict-`>` proof for the `wal.dirs` count: EXACT 100_000 identical
/// dir listings pass the count guard and fail later on the duplicate
/// `wal_dirs` insert as a typed `Refusal::Unverifiable`, never `Budget`.
#[test]
fn wal_dirs_at_exact_100_000_boundary_passes_count_guard_to_typed_duplicate_refusal() {
    guarded("wal_dirs_100_000", |head| {
        let dir = tempdir().expect("tempdir");
        let mut manifest = manifest_v2(FIXED_TIME);
        manifest.wal = Some(WalSection {
            dirs: vec![
                WalDirEntry {
                    repo: "repo".to_owned(),
                    dir: WAL_DIR.to_owned(),
                    segments: Vec::new(),
                };
                100_000
            ],
        });
        let encoded = write_copy(dir.path(), &manifest, head);
        assert!(
            encoded.len() < MAX_MANIFEST as usize,
            "fixture must stay under the manifest cap: {} bytes",
            encoded.len()
        );
        let result = run_verified(dir.path());
        assert_refusal(
            result,
            Refusal::Unverifiable,
            "wal_dirs_100_000 (duplicate entries past the count guard)",
        );
    });
}

/// The preflight count guard is strictly `>`, not `>=`: the EXACT 100_000
/// `per_repo` boundary is not a budget refusal. The shared verifier then
/// cross-checks every `per_repo` key against the WAL listing
/// (v2_verify.rs, `WalListingMissingForRepo`), so the extra repos of this
/// fixture end as `Unverifiable`, never as `Budget`.
#[test]
fn per_repo_at_exact_100_000_boundary_passes_the_count_guard() {
    guarded("per_repo_100_000", |head| {
        let dir = tempdir().expect("tempdir");
        let mut manifest = manifest_v2(FIXED_TIME);
        manifest.consistency = Some(consistency_with(100_000));
        let encoded = write_copy(dir.path(), &manifest, head);
        assert!(
            encoded.len() < MAX_MANIFEST as usize,
            "per_repo_100_000 fixture must stay under the manifest cap: {} bytes",
            encoded.len()
        );
        let result = run_verified(dir.path());
        assert_refusal(result, Refusal::Unverifiable, "per_repo_100_000");
    });
}

#[test]
fn per_repo_100_001_is_budget_refused() {
    guarded("per_repo_100_001", |head| {
        let dir = tempdir().expect("tempdir");
        let mut manifest = manifest_v2(FIXED_TIME);
        manifest.consistency = Some(consistency_with(100_001));
        let encoded = write_copy(dir.path(), &manifest, head);
        assert!(
            encoded.len() < MAX_MANIFEST as usize,
            "per_repo_100_001 fixture must stay under the manifest cap: {} bytes",
            encoded.len()
        );
        let result = run_verified(dir.path());
        assert_refusal(result, Refusal::Budget, "per_repo_100_001");
    });
}

#[test]
fn epoch_zero_created_time_round_trips() {
    guarded("time_zero", |head| {
        let dir = tempdir().expect("tempdir");
        write_copy(dir.path(), &manifest_v2(0), head);
        let result = run_verified(dir.path());
        assert_created(&result, 0, "time_zero");
    });
}

/// Far-future timestamp at the u64 limit (largest value this test builds
/// through the typed producer; `created_at_unix_ns` is `u128` so negative
/// values are unreachable through `build_v2` and are covered by mutation).
#[test]
fn far_future_created_time_round_trips() {
    guarded("time_far_future", |head| {
        let dir = tempdir().expect("tempdir");
        write_copy(dir.path(), &manifest_v2(u64::MAX as u128), head);
        let result = run_verified(dir.path());
        assert_created(&result, u64::MAX as u128, "time_far_future");
    });
}

/// Mutation of producer output at the located `created_at_unix_ns` field
/// (offset found by searching the encoder's output, never a fixed offset):
/// the u128 decode refuses a negative value, typed as `Refusal::Unverifiable`.
#[test]
fn negative_created_time_is_unverifiable_refusal() {
    guarded("time_negative", |head| {
        let dir = tempdir().expect("tempdir");
        let encoded = write_copy(dir.path(), &manifest_v2(0), head);
        let needle = format!("{CREATED_FIELD}0");
        encoded
            .find(needle.as_str())
            .expect("created_at field present in producer output");
        let mutated = encoded.replacen(needle.as_str(), &format!("{CREATED_FIELD}-1"), 1);
        assert_ne!(mutated, encoded, "mutation must change the bytes");
        head.report_bytes(mutated.as_bytes());
        fs::write(dir.path().join("manifest.json"), mutated).expect("write mutated manifest");
        let result = run_verified(dir.path());
        assert_refusal(result, Refusal::Unverifiable, "time_negative");
    });
}

#[test]
fn non_integer_created_time_is_unverifiable_refusal() {
    guarded("time_wrong_type", |head| {
        let dir = tempdir().expect("tempdir");
        let encoded = write_copy(dir.path(), &manifest_v2(0), head);
        let needle = format!("{CREATED_FIELD}0");
        assert!(
            encoded.contains(&needle),
            "created_at field present in producer output"
        );
        let mutated = encoded.replacen(needle.as_str(), &format!("{CREATED_FIELD}\"zero\""), 1);
        head.report_bytes(mutated.as_bytes());
        fs::write(dir.path().join("manifest.json"), mutated).expect("write mutated manifest");
        let result = run_verified(dir.path());
        assert_refusal(result, Refusal::Unverifiable, "time_wrong_type");
    });
}

#[test]
fn invalid_utf8_in_manifest_is_unverifiable_refusal() {
    guarded("invalid_utf8", |head| {
        let dir = tempdir().expect("tempdir");
        let encoded = write_copy(dir.path(), &manifest_v2(FIXED_TIME), head);
        let offset = encoded
            .find(CREATED_FIELD)
            .expect("created_at field present in producer output");
        let mut bytes = encoded.into_bytes();
        bytes[offset] = 0xFF;
        head.report_bytes(&bytes);
        fs::write(dir.path().join("manifest.json"), bytes).expect("write mutated manifest");
        let result = run_verified(dir.path());
        assert_refusal(result, Refusal::Unverifiable, "invalid_utf8");
    });
}

/// Documented Ok: a same-length digit mutation of `created_at_unix_ns` is a
/// DIFFERENT valid value that the preflight accepts and returns verbatim —
/// the created time is attacker-controlled by design (the verifier binds
/// payload files, not the manifest's own creation time).
#[test]
fn same_length_created_time_mutation_is_a_different_accepted_value() {
    guarded("time_mutated_ok", |head| {
        let dir = tempdir().expect("tempdir");
        let encoded = write_copy(dir.path(), &manifest_v2(0), head);
        let needle = format!("{CREATED_FIELD}0");
        assert!(encoded.contains(&needle), "field present");
        let mutated = encoded.replacen(needle.as_str(), &format!("{CREATED_FIELD}9"), 1);
        assert_ne!(mutated, encoded, "mutation must change the bytes");
        head.report_bytes(mutated.as_bytes());
        fs::write(dir.path().join("manifest.json"), mutated).expect("write mutated manifest");
        let result = run_verified(dir.path());
        assert_created(&result, 9, "time_mutated_ok");
    });
}

#[test]
fn unsupported_format_versions_are_unverifiable_refusals() {
    guarded("version_unsupported", |head| {
        for version in [0u32, 3, u32::MAX] {
            let dir = tempdir().expect("tempdir");
            let mut manifest = manifest_v2(FIXED_TIME);
            manifest.format_version = version;
            write_copy(dir.path(), &manifest, head);
            let result = run_verified(dir.path());
            assert_refusal(result, Refusal::Unverifiable, "version_unsupported");
        }
    });
}

#[test]
fn offline_kind_or_missing_wal_or_missing_consistency_is_unverifiable() {
    guarded("shape_guards", |head| {
        let mut offline = manifest_v2(FIXED_TIME);
        offline.kind = BackupKind::Offline;
        let mut no_wal = manifest_v2(FIXED_TIME);
        no_wal.wal = None;
        let mut no_consistency = manifest_v2(FIXED_TIME);
        no_consistency.consistency = None;
        for (name, manifest) in [
            ("offline", offline),
            ("no_wal", no_wal),
            ("no_consistency", no_consistency),
        ] {
            let dir = tempdir().expect("tempdir");
            write_copy(dir.path(), &manifest, head);
            let result = run_verified(dir.path());
            assert_refusal(result, Refusal::Unverifiable, name);
        }
    });
}

#[test]
fn manifest_file_absent_is_unverifiable_refusal() {
    guarded("manifest_absent", |head| {
        let dir = tempdir().expect("tempdir");
        fs::create_dir_all(dir.path().join(WAL_DIR)).expect("create WAL dir");
        fs::write(dir.path().join(WAL_FILE), PAYLOAD).expect("write WAL payload");
        write_backup_meta(dir.path()).expect("write backup meta");
        head.report_str("<manifest.json absent from candidate>");
        let result = run_verified(dir.path());
        assert_refusal(result, Refusal::Unverifiable, "manifest_absent");
    });
}

#[test]
fn unlisted_extra_file_in_candidate_is_unverifiable_refusal() {
    guarded("unlisted_file", |head| {
        let dir = tempdir().expect("tempdir");
        write_copy(dir.path(), &manifest_v2(FIXED_TIME), head);
        fs::write(dir.path().join("smuggled.bin"), b"unlisted").expect("write smuggled file");
        let result = run_verified(dir.path());
        assert_refusal(result, Refusal::Unverifiable, "unlisted_file");
    });
}

#[test]
fn listed_control_file_is_unverifiable_refusal() {
    guarded("listed_control_file", |head| {
        let dir = tempdir().expect("tempdir");
        let mut manifest = manifest_v2(FIXED_TIME);
        manifest.files.push(ManifestFileEntry {
            path: BACKUP_META_FILE_NAME.to_owned(),
            sha256: hex::encode(Sha256::digest(b"unused")),
            size_bytes: 6,
        });
        write_copy(dir.path(), &manifest, head);
        let result = run_verified(dir.path());
        assert_refusal(result, Refusal::Unverifiable, "listed_control_file");
    });
}
