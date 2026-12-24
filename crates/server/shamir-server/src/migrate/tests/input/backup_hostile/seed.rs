//! Real-seed fixture and shared hostile-input harness for backup-gate tests.
//!
//! Seeds come only from the crate's own producer `crate::backup::backup`
//! (re-export of the shamir-sync offline backup writer). Mutation cases run
//! `assess_backup` on a watchdog worker thread with a 30-second budget; a CPU
//! loop that never awaits cannot be preempted by it, only detected.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tempfile::TempDir;

use crate::backup::{BackupError, Manifest, ManifestVerifyReport};
use crate::migrate::backup_gate::{assess_backup, BackupEvidence};
use crate::sync::durability::backup::online::manifest::BackupKind;
use shamir_sync::format_stamp::FormatStamp;

use super::super::super::support::{fresh_backup, older_data_dir, read_stamp, temp};

pub const WATCHDOG: Duration = Duration::from_secs(30);

pub struct GateFixture {
    pub _root: TempDir,
    pub live: PathBuf,
    pub backup: PathBuf,
    pub stamp: FormatStamp,
    pub manifest_path: PathBuf,
    pub manifest_bytes: Vec<u8>,
    pub seed_manifest: Manifest,
}

/// Produce a real pre-migration backup of a real fixture data directory and
/// capture the manifest bytes and decoded value the producer wrote.
pub fn gate_fixture() -> GateFixture {
    let root = temp();
    let live = root.path().join("data");
    older_data_dir(&live);
    let backup = fresh_backup(&live, &root.path().join("backups"));
    let stamp = read_stamp(&live);
    let manifest_path = backup.join(crate::backup::MANIFEST_FILE_NAME);
    let manifest_bytes = fs::read(&manifest_path).expect("read producer manifest");
    let seed_manifest: Manifest =
        serde_json::from_slice(&manifest_bytes).expect("decode producer manifest");
    GateFixture {
        _root: root,
        live,
        backup,
        stamp,
        manifest_path,
        manifest_bytes,
        seed_manifest,
    }
}

/// Test-owned snapshot verifier: production calls `verify` FIRST
/// (backup_gate.rs:35), so manifest-byte mutations must bypass the real
/// verifier (it would refuse on the manifest checksum before
/// `assess_backup`'s own decode at backup_gate.rs:45 could run).
pub fn permissive_verify(_snapshot_dir: &Path) -> Result<ManifestVerifyReport, BackupError> {
    Ok(ManifestVerifyReport {
        files_checked: 2,
        total_bytes: 0,
        kind: BackupKind::Offline,
        format_epoch: None,
        binary_version: None,
        consistency: None,
    })
}

/// Write `manifest_bytes` as the backup manifest and run `assess_backup`
/// under the watchdog. The error text must name the failing case.
pub fn assess_with_manifest(
    case: &str,
    fixture: &GateFixture,
    manifest_bytes: &[u8],
) -> Result<BackupEvidence, String> {
    fs::write(&fixture.manifest_path, manifest_bytes).expect("write mutated manifest");
    let live = fixture.live.clone();
    let backup = fixture.backup.clone();
    let stamp = fixture.stamp.clone();
    let case = case.to_owned();
    let head = hex_head(manifest_bytes);
    // Detached worker on the brief's 32 MiB stack so deep hostile manifests
    // cannot trip a default-2-MiB stack overflow inside the case. The
    // JoinHandle is dropped on purpose (DETACHED: watchdog expiry never
    // auto-joins); a worker panic is caught inside and delivered through the
    // channel instead of being silently lost, and a disconnected channel is
    // distinguishable from a watchdog timeout.
    let (tx, rx) =
        std::sync::mpsc::channel::<std::thread::Result<Result<BackupEvidence, String>>>();
    let worker = std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(move || {
            let attempt = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                assess_backup(&live, &backup, Some(&stamp), 24, None, permissive_verify)
            }));
            let _ = tx.send(attempt);
        })
        .expect("spawn watchdog worker");
    // Explicit detachment: dropping the JoinHandle keeps the worker running
    // independently of the watchdog receiver.
    drop(worker);
    match rx.recv_timeout(WATCHDOG) {
        Ok(Ok(result)) => result,
        Ok(Err(payload)) => std::panic::resume_unwind(payload),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => panic!(
            "watchdog worker disconnected without reporting a result; case {case}; input head {head}"
        ),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => panic!(
            "watchdog: case {case} exceeded 30s (a CPU loop that never awaits cannot be preempted); input head {head}"
        ),
    }
}

/// Assert an `assess_backup` refusal happened AFTER its own manifest decode
/// (backup_gate.rs:45): either the decode refused, or the decode succeeded
/// and a later stage refused. Verify-stage or manifest-read failures never
/// appear here because `permissive_verify` always accepts.
pub fn assert_reached_decode(case: &str, error: &str) {
    let decode_reached = error.starts_with("decode ")
        || error.contains("manifest timestamp")
        || error.contains("freshness")
        || error.contains("format.stamp")
        || error.contains("stamp")
        || error.contains("cover")
        || error.contains("user data")
        || error.contains("overflows");
    assert!(
        decode_reached,
        "case {case} was refused before assess_backup's own manifest decode: {error}"
    );
}

/// Decoded-value equality: JSON `Value` comparison of the mutated bytes
/// against the producer seed bytes.
pub fn decodes_equal_to_seed(fixture: &GateFixture, bytes: &[u8]) -> bool {
    let decoded: serde_json::Value =
        serde_json::from_slice(bytes).expect("assess accepted bytes must decode");
    let seed: serde_json::Value =
        serde_json::from_slice(&fixture.manifest_bytes).expect("producer manifest must decode");
    decoded == seed
}

/// Shared stability oracle for every ACCEPTED mutated manifest: the bytes
/// must decode as a `serde_json::Value`, and decode -> serialize -> re-decode
/// must be a fixed point (decoded values equal). The failure names the case
/// and reports the hex head (at most 128 bytes) of the accepted bytes.
pub fn assert_accepted_manifest_is_decode_stable(case: &str, bytes: &[u8]) {
    let decoded: serde_json::Value = serde_json::from_slice(bytes).unwrap_or_else(|error| {
        panic!(
            "case {case}: assess accepted bytes that do not decode as JSON: {error}; \
             hex head {}",
            hex_head(bytes)
        )
    });
    let reencoded = serde_json::to_vec(&decoded)
        .unwrap_or_else(|error| panic!("case {case}: re-serialize failed: {error}"));
    let redecoded: serde_json::Value = serde_json::from_slice(&reencoded).unwrap_or_else(|error| {
        panic!(
            "case {case}: re-serialized bytes do not re-decode: {error}; \
             hex head {}",
            hex_head(bytes)
        )
    });
    assert_eq!(
        decoded,
        redecoded,
        "case {case}: decode -> serialize -> re-decode must be stable; hex head {}",
        hex_head(bytes),
    );
}

pub fn hex_head(bytes: &[u8]) -> String {
    let head: String = bytes
        .iter()
        .take(128)
        .map(|byte| format!("{byte:02x}"))
        .collect();
    head
}

/// Deterministic test-only xorshift64 PRNG (fixed seed, no OS entropy).
pub struct XorShift(u64);

impl XorShift {
    pub fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
}
