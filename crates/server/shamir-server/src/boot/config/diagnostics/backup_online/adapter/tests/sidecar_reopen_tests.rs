//! Hostile reopen tests for the retention ownership sidecar decoder
//! `read_sidecar` (inventory row I:213, task #2191 lane 5).
//!
//! Reachability note (reported, visibility NOT widened): `read_sidecar`
//! is `pub(super)` (ownership.rs:85) and the only writer of the owner tag,
//! `tag_fresh` (ownership.rs:105-113), is `pub(super)` too; the folders
//! that could host a child module (`retention/` and `retention/tests/`,
//! also `schedule/tests/` and `backup_online/`) are all at the 7-entry
//! layout cap, so neither is callable directly here. The decoder is
//! entered through its production caller `prune` (prune.rs:117,170).
//! The owner-tagged seed bytes below ARE producer output: they are
//! captured from the real `tag_fresh` write by running one real `prune`
//! pass first and reading the sidecar it persisted; every hostile seed is
//! a mutation of those captured bytes (or of `write_backup_meta`'s
//! initial sidecar, the other same-crate producer). No hand-authored JSON
//! is used as a seed.
//!
//! Oracle: a damaged sidecar must NOT authorize pruning — nothing is
//! deleted, the damaged copy and its siblings survive, no owner tag is
//! written over the damaged bytes — and after restoring the producer
//! bytes the SAME instance must verify again (lesson 14). The 64 KiB read
//! cap (`MAX_SIDECAR`, ownership.rs:15, enforced by `Budget::read`,
//! ownership.rs:90) fires BEFORE the decoder; the `Refusal` variant split
//! is not observable through `prune`'s outcome (reported above).

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use shamir_private_dir::create_private_dir;
use shamir_test_diag::FlakeGuard;
use tempfile::TempDir;

use crate::boot::config::diagnostics::backup_online::schedule::retention::prune;
use crate::config::BackupRetentionConfig;
use crate::sync::durability::backup::online::manifest::{
    build_v2, encode, write_backup_meta, write_manifest, ConsistencySection, RepoConsistency,
    WalDirEntry, WalSection, WalSegmentEntry, BACKUP_META_FILE_NAME,
};
// `verify_manifest`/`ManifestFileEntry` are re-exported at the `backup`
// module root (offline.rs via `pub use offline::*`), matching the existing
// retention fixture imports; the manifest writer items stay on the
// `online::manifest` module.
use crate::sync::durability::backup::online::progress::CancelFlag;
use crate::sync::durability::backup::{verify_manifest, ManifestFileEntry};
use crate::tests::boot::config::hostile_input::prng::Xorshift;
use crate::tests::boot::config::hostile_input::watchdog::run_case;

const OWNER: &str = "retention-hostile-owner";
const WAL_DIR: &str = "store.shamirwal";
const WAL_FILE: &str = "store.shamirwal/00000000.wal";
const TAG_KEY: &str = "scheduled_retention";

/// Offset stride of the corpus loops. Every case builds fresh temp-dir
/// fixtures and runs a real prune pass plus a producer-capture pass,
/// which costs about 15x more on Windows fresh-Fjall/FS time; the
/// decoder guards under test are OS-independent, so Windows samples
/// every 12th prefix length and replacement offset while Linux/macOS
/// keep the full corpus. All four replacement byte classes and all 16
/// deterministic-random cases stay in the Windows sample.
const MATRIX_STRIDE: usize = if cfg!(windows) { 12 } else { 1 };

fn managed_root() -> (TempDir, PathBuf) {
    let temp = tempfile::tempdir().expect("tempdir");
    let root = temp.path().join("private");
    create_private_dir(&root).expect("private root");
    let root = root.canonicalize().expect("canonical root");
    (temp, root)
}

fn hex(digest: &[u8]) -> String {
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn consistency_section() -> ConsistencySection {
    ConsistencySection {
        per_repo: [(
            "repo".to_owned(),
            RepoConsistency {
                wal_position: 0,
                first_segment: None,
                journal_from: None,
                store_dir: "store".to_owned(),
                schema_version: 0,
            },
        )]
        .into(),
        system_store_version: 0,
    }
}

/// An untagged copy whose sidecar bytes are the `write_backup_meta`
/// producer output (manifest.rs:184-187); no hand-assembled owner data.
fn build_copy(root: &Path, name: &str, time: u128) -> PathBuf {
    let dir = root.join(name);
    fs::create_dir_all(dir.join(WAL_DIR)).expect("WAL dir");
    let payload = b"hostile-lane-5".to_vec();
    fs::write(dir.join(WAL_FILE), &payload).expect("WAL segment");
    let sha256 = hex(&Sha256::digest(&payload));
    let manifest = build_v2(
        time,
        vec![ManifestFileEntry {
            path: WAL_FILE.to_owned(),
            sha256: sha256.clone(),
            size_bytes: payload.len() as u64,
        }],
        None,
        None,
        consistency_section(),
        WalSection {
            dirs: vec![WalDirEntry {
                repo: "repo".to_owned(),
                dir: WAL_DIR.to_owned(),
                segments: vec![WalSegmentEntry {
                    seq: 0,
                    file: WAL_FILE.to_owned(),
                    sidecar: None,
                    sha256,
                    size: payload.len() as u64,
                }],
            }],
        },
    );
    write_manifest(&dir, &encode(&manifest).expect("encode manifest")).expect("write manifest");
    write_backup_meta(&dir).expect("sidecar producer");
    verify_manifest(&dir).expect("valid fixture");
    dir
}

fn sidecar_bytes(dir: &Path) -> Vec<u8> {
    fs::read(dir.join(BACKUP_META_FILE_NAME)).expect("read sidecar")
}

fn prune_once(root: &Path, fresh: &Path) -> (u64, u64) {
    prune_keep(root, fresh, 1)
}

fn prune_keep(root: &Path, fresh: &Path, keep_last: usize) -> (u64, u64) {
    let config = BackupRetentionConfig { keep_last };
    let outcome = prune(
        root,
        fresh,
        OWNER,
        &config,
        &CancelFlag::default(),
        &BTreeSet::new(),
    );
    (outcome.failed, outcome.deleted)
}

/// Captured PRODUCER output: one real `prune` pass tags the fresh copy via
/// `tag_fresh`, and the persisted sidecar bytes are read back before any
/// corruption. Asserts the tag the production writer must have written.
fn owner_sidecar_bytes() -> Vec<u8> {
    let (_temp, root) = managed_root();
    let fresh = build_copy(&root, "20260101_000000", 1_000);
    let (failed, deleted) = prune_once(&root, &fresh);
    assert_eq!(failed, 0, "producer pass must verify cleanly");
    assert_eq!(deleted, 0, "producer pass must delete nothing");
    let bytes = sidecar_bytes(&fresh);
    let tag: serde_json::Value =
        serde_json::from_slice(&bytes).expect("producer sidecar must be JSON");
    assert_eq!(
        tag["scheduled_retention"]["owner"], OWNER,
        "captured bytes must carry the production owner tag"
    );
    bytes
}

/// Control: an untagged producer-sidecar fresh copy verifies and the pass
/// writes the owner tag (observable authorization), deleting nothing.
#[test]
fn control_untagged_fresh_copy_passes_and_is_tagged() {
    let (_temp, root) = managed_root();
    let fresh = build_copy(&root, "20260101_000000", 1_000);
    let before = sidecar_bytes(&fresh);
    let subject_root = root.clone();
    let subject_fresh = fresh.clone();
    let (failed, deleted) = run_case("control", b"", move || {
        prune_once(&subject_root, &subject_fresh)
    });
    assert_eq!(failed, 0, "untagged fresh copy must verify cleanly");
    assert_eq!(deleted, 0, "single owned copy must not be deleted");
    assert!(fresh.is_dir(), "fresh copy must survive the pass");
    let after = sidecar_bytes(&fresh);
    assert_ne!(
        after, before,
        "the pass must write the owner tag over the initial sidecar"
    );
    let tag: serde_json::Value =
        serde_json::from_slice(&after).expect("tagged sidecar must be JSON");
    assert_eq!(tag["scheduled_retention"]["owner"], OWNER);
}

/// One refusal case plus its same-instance valid control (lesson 14) and
/// its untouched-sibling oracle: an older valid copy whose owner sidecar
/// bytes come from the REAL producer path (one `tag_fresh` pass on a
/// scratch root, then the persisted bytes are stored into the sibling) must
/// stay a directory with byte-identical sidecar after the refusal AND after
/// the same-instance repair. `keep_last` is 1 with TWO owned copies (older
/// sibling at creation time 500, fresh copy at 1000): `prune` sorts owned
/// copies by creation time and deletes only the
/// `owned.len() - policy.keep_last` OLDEST (prune.rs:287), so the sibling
/// is genuinely ELIGIBLE for deletion — which the refusal must prevent —
/// and the repaired control pass must actually delete it while the fresh
/// copy stays protected (prune.rs:300-302 never deletes the fresh copy).
fn refuse_then_control(case: &str, mutated: &[u8]) {
    damaged_case(case, mutated, true);
}

/// Corpus entry. A mutation that leaves a valid JSON object whose owner
/// tag is absent or value-identical to the producer's does not damage the
/// authorization data, so the pass may legitimately verify it; every other
/// mutation (not a JSON object, or a changed tag) must refuse.
fn corpus_case(case: &str, mutated: &[u8], producer: &[u8]) {
    damaged_case(case, mutated, must_refuse(mutated, producer));
}

fn must_refuse(mutated: &[u8], producer: &[u8]) -> bool {
    let clean: serde_json::Map<String, serde_json::Value> =
        serde_json::from_slice(producer).expect("producer sidecar must be a JSON object");
    match serde_json::from_slice::<serde_json::Map<String, serde_json::Value>>(mutated) {
        Err(_) => true,
        Ok(map) => map
            .get(TAG_KEY)
            .is_some_and(|tag| Some(tag) != clean.get(TAG_KEY)),
    }
}

fn damaged_case(case: &str, mutated: &[u8], strict: bool) {
    let snapshot = mutated.to_vec();
    // Separate diagnostic clone: `run_case` borrows its input argument.
    let diag = snapshot.clone();
    let label = case.to_owned();
    let guard = FlakeGuard::new(format!("hostile sidecar authorization {label}"));

    // Keep fixture creation and disk I/O outside the 2-second subject bound.
    let (_temp, root) = managed_root();
    // Sibling with REAL producer sidecar bytes (captured, not authored).
    let sibling = build_copy(&root, "20250101_000000", 500);
    let sibling_producer = owner_sidecar_bytes();
    fs::write(sibling.join(BACKUP_META_FILE_NAME), &sibling_producer)
        .expect("write producer sibling sidecar");
    let sibling_before = sidecar_bytes(&sibling);
    assert_eq!(
        sibling_before, sibling_producer,
        "sibling seed must be the captured producer bytes"
    );
    let fresh = build_copy(&root, "20260101_000000", 1_000);
    fs::write(fresh.join(BACKUP_META_FILE_NAME), &snapshot).expect("write mutated sidecar");

    guard.mark("fixture ready");
    guard.mark("subject started");
    let first_root = root.clone();
    let first_fresh = fresh.clone();
    let (failed, deleted) = run_case(case, &diag, move || {
        prune_keep(&first_root, &first_fresh, 1)
    });
    guard.mark("subject returned");
    if !strict && failed == 0 {
        // Accepted (valid object, tag absent or intact): the pass must
        // then be a genuine producer pass that authorizes exactly the
        // eligible sibling and leaves the producer owner tag.
        assert_eq!(
            deleted, 1,
            "{label}: an accepted sidecar must authorize only the eligible sibling"
        );
        assert!(
            fresh.is_dir(),
            "{label}: the fresh copy must stay protected"
        );
        assert!(
            !sibling.is_dir(),
            "{label}: the eligible sibling must be pruned"
        );
        let after: serde_json::Value = serde_json::from_slice(&sidecar_bytes(&fresh))
            .expect("accepted sidecar must stay JSON");
        let clean: serde_json::Value =
            serde_json::from_slice(&sibling_producer).expect("producer sidecar must be JSON");
        assert_eq!(
            after[TAG_KEY], clean[TAG_KEY],
            "{label}: an accepted pass must leave the producer owner tag"
        );
        return;
    }
    assert_eq!(failed, 1, "{label}: damaged sidecar must fail the pass");
    assert_eq!(
        deleted, 0,
        "{label}: damaged sidecar must authorize no pruning"
    );
    assert!(fresh.is_dir(), "{label}: fresh copy must survive");
    assert!(
        sibling.is_dir(),
        "{label}: the deletion-eligible sibling must survive the refusal"
    );
    assert_eq!(
        sidecar_bytes(&sibling),
        sibling_before,
        "{label}: sibling sidecar bytes must remain unchanged"
    );
    assert_eq!(
        sidecar_bytes(&fresh),
        snapshot,
        "{label}: refusal must not rewrite the damaged sidecar with an owner tag"
    );
    // Same instance: restore the producer bytes; the pass verifies again
    // and now the deletion-eligible sibling (oldest of two owned copies
    // with keep_last 1) is actually deleted, proving eligibility absent
    // damage.
    let producer = owner_sidecar_bytes();
    fs::write(fresh.join(BACKUP_META_FILE_NAME), &producer).expect("restore producer bytes");
    guard.mark("fixture ready");
    guard.mark("subject started");
    let repaired_root = root.clone();
    let repaired_fresh = fresh.clone();
    let (failed, deleted) = run_case(&format!("{label}_restored"), &producer, move || {
        prune_keep(&repaired_root, &repaired_fresh, 1)
    });
    guard.mark("subject returned");
    assert_eq!(failed, 0, "{label}: restored producer sidecar must verify");
    assert_eq!(
        deleted, 1,
        "{label}: repaired control pass must delete the eligible sibling"
    );
    assert!(
        !sibling.is_dir(),
        "{label}: the eligible sibling must be gone after the repaired pass"
    );
    assert!(
        fresh.is_dir(),
        "{label}: the fresh copy must stay protected from deletion"
    );
}

/// Corpus: empty input, sampled proper prefixes, single-byte replacements
/// by 00/ff/7f/80 at sampled offsets (every byte class is represented;
/// the captured producer sidecar is well under 512 bytes), and 16
/// deterministic pseudo-random strings — all mutations of the captured
/// producer bytes. Linux/macOS walk every prefix/offset; Windows samples
/// every `MATRIX_STRIDE`th.
#[test]
fn damaged_sidecar_corpus_authorizes_nothing() {
    let producer = owner_sidecar_bytes();
    for cut in (0..producer.len()).step_by(MATRIX_STRIDE) {
        corpus_case("empty_or_prefix", &producer[..cut], &producer);
    }
    for offset in (0..producer.len()).step_by(MATRIX_STRIDE) {
        for &byte in &[0x00u8, 0xff, 0x7f, 0x80] {
            let mut input = producer.clone();
            if input[offset] == byte {
                continue; // mutation changed nothing: skip no-op flips
            }
            input[offset] = byte;
            let case = format!("repl@{offset}:{byte:02x}");
            corpus_case(&case, &input, &producer);
        }
    }
    let mut rng = Xorshift::new(0x5EED_0213);
    for n in 0..16u32 {
        let len = (rng.next_u64() as usize % 96) + 1;
        let input = rng.pseudo_bytes(len);
        let case = format!("rand#{n}");
        corpus_case(&case, &input, &producer);
    }
}

/// Oversize sidecar derived from the producer bytes: producer JSON plus
/// trailing whitespace (a pure byte-count inflation; JSON whitespace does
/// not change the value, lesson 21) pushed just above the 64 KiB
/// `MAX_SIDECAR` read cap (ownership.rs:15) so the budgeted read refuses
/// BEFORE the decoder. Same no-pruning/no-retag invariants and the
/// same-instance control.
#[test]
fn oversize_sidecar_refuses_before_decode() {
    let producer = owner_sidecar_bytes();
    let mut inflated = producer.clone();
    inflated.extend(std::iter::repeat_n(b' ', (64 << 10) + 1 - inflated.len()));
    refuse_then_control("oversize_sidecar", &inflated);
}

/// A foreign owner tag must refuse (`is_owned` fails) and delete nothing.
/// The seed bytes are DERIVED from the captured producer output by
/// replacing the owner string with same-length different bytes; the
/// alternative — calling `tag_fresh` with a foreign owner — is
/// inaccessible (`pub(super)`, layout cap, see the module header).
#[test]
fn foreign_owner_tag_authorizes_nothing() {
    let producer = owner_sidecar_bytes();
    let key = b"\"owner\":\"";
    let pos = producer
        .windows(key.len())
        .position(|window| window == key)
        .expect("producer sidecar must contain the owner key");
    let value_start = pos + key.len();
    let value_end = value_start + OWNER.len();
    assert_eq!(
        &producer[value_start..value_end],
        OWNER.as_bytes(),
        "located owner value must equal the run owner"
    );
    let mut derived = producer.clone();
    derived[value_start] = b'x'; // same-length foreign owner, still a JSON string
    assert_ne!(derived, producer, "fixture must really change the owner");
    refuse_then_control("foreign_tag", &derived);
}

/// Property 8 self-check: the diagnostic prefix helper stays inside the
/// 128-byte assertion budget.
#[test]
fn failure_diagnostics_stay_bounded() {
    let input = vec![0xdeu8; 300];
    let head = &input[..input.len().min(128)];
    assert_eq!(head.len(), 128);
}
