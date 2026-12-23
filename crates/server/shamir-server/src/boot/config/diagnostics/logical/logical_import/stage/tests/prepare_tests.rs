use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use sha2::{Digest, Sha256};
use shamir_sync::format_stamp::{check_data_dir, EpochPolicy, IgnoreSet, StampMode, StampOutcome};

use crate::boot::config::diagnostics::logical_import::stage::dir::ImportStage;
use crate::boot::config::diagnostics::logical_import::stage::lock::ImportLock;

const MARKER_SUFFIX: &str = ".owner";

fn stage_sidecar(stage_path: &std::path::Path) -> std::path::PathBuf {
    let mut sidecar = stage_path.as_os_str().to_os_string();
    sidecar.push(MARKER_SUFFIX);
    std::path::PathBuf::from(sidecar)
}

#[test]
fn prepare_cleans_only_owned_stale_stage_and_empty_unmarked_match() {
    let parent = tempfile::tempdir().expect("tempdir");
    let target = parent.path().join("first");
    let sibling_target = parent.path().join("second");
    let other_sibling_target = parent.path().join("third");
    let own_lock = ImportLock::acquire(&target).expect("own target lock");
    let sibling_lock = ImportLock::acquire(&sibling_target).expect("sibling target lock");
    let other_sibling_lock =
        ImportLock::acquire(&other_sibling_target).expect("other sibling target lock");
    let marker_source_target = parent.path().join("different-target");
    let marker_source_lock =
        ImportLock::acquire(&marker_source_target).expect("marker source lock");
    let stale = ImportStage::prepare(&target).expect("initial own stage");
    let stale_path = stale.path().to_path_buf();
    fs::write(stale_path.join("payload"), b"stale").expect("stale stage payload");
    drop(stale);

    let digest = Sha256::digest(target.file_name().expect("target name").as_encoded_bytes());
    let prefix = format!(".logical-import-{}-", hex::encode(&digest[..8]));
    let foreign = parent.path().join(format!("{prefix}ABC123"));
    fs::create_dir(&foreign).expect("same-pattern foreign directory");
    fs::write(foreign.join("payload"), b"keep").expect("foreign payload");
    let foreign_marker = parent.path().join(format!("{prefix}DEF456"));
    fs::create_dir(&foreign_marker).expect("other-target marker directory");
    let marker_source = ImportStage::prepare(&marker_source_target).expect("prepare marker source");
    let marker = fs::read(stage_sidecar(marker_source.path())).expect("other target marker");
    fs::write(stage_sidecar(&foreign_marker), &marker).expect("write foreign marker");
    marker_source.discard().expect("discard marker source");
    let empty_unmarked = parent.path().join(format!("{prefix}GHI789"));
    fs::create_dir(&empty_unmarked).expect("empty matching unmarked directory");

    let sibling = ImportStage::prepare(&sibling_target).expect("prepare sibling target");
    let own = ImportStage::prepare(&target).expect("prepare target");
    let own_path = own.path().to_path_buf();
    assert!(!stale_path.exists(), "own marked stale stage was removed");
    assert!(
        !stale_path.join("payload").exists(),
        "own marked stale stage payload was removed with the stage"
    );
    assert!(!empty_unmarked.exists(), "empty unmarked match was removed");
    assert!(foreign.is_dir(), "same-pattern foreign directory survives");
    assert!(
        foreign.join("payload").is_file(),
        "foreign contents survive"
    );
    assert!(
        foreign_marker.is_dir(),
        "foreign-marked stage directory survives"
    );
    assert_eq!(
        fs::read(stage_sidecar(&foreign_marker)).expect("foreign ownership marker remains"),
        marker
    );
    assert!(
        sibling.path().is_dir(),
        "live sibling stage survives own prepare"
    );

    let other_sibling = ImportStage::prepare(&other_sibling_target).expect("second sibling import");
    assert!(
        own_path.is_dir(),
        "second sibling import preserves first stage"
    );
    assert!(
        sibling.path().is_dir(),
        "second sibling import preserves live sibling stage"
    );

    own.discard().expect("discard own stage");
    sibling.discard().expect("discard first sibling stage");
    other_sibling
        .discard()
        .expect("discard second sibling stage");
    drop(other_sibling_lock);
    drop(sibling_lock);
    drop(marker_source_lock);
    drop(own_lock);
}

#[test]
fn cleanup_ignores_unattributable_matching_directories() {
    let parent = tempfile::tempdir().expect("tempdir");
    let target = parent.path().join("target");
    let _lock = ImportLock::acquire(&target).expect("target lock");
    let digest = Sha256::digest(target.file_name().expect("target name").as_encoded_bytes());
    let prefix = format!(".logical-import-{}-", hex::encode(&digest[..8]));
    let foreign = parent.path().join(format!("{prefix}XYZ789"));
    fs::create_dir(&foreign).expect("matching directory");
    fs::write(foreign.join("payload"), b"keep").expect("directory content");
    fs::write(stage_sidecar(&foreign), b"belongs to another target")
        .expect("foreign ownership marker");

    let stage =
        ImportStage::prepare(&target).expect("unattributable stale stage does not fail import");
    assert!(foreign.join("payload").is_file());
    assert_eq!(
        fs::read(stage_sidecar(&foreign)).expect("foreign marker remains"),
        b"belongs to another target"
    );
    stage.discard().expect("discard fresh stage");
}

#[test]
fn stage_ownership_marker_contains_full_target_digest() {
    let parent = tempfile::tempdir().expect("tempdir");
    let target = parent.path().join("target");
    let stage = ImportStage::prepare(&target).expect("prepare stage");
    let marker = fs::read(stage_sidecar(stage.path())).expect("ownership marker");
    let digest = Sha256::digest(target.file_name().expect("target name").as_encoded_bytes());
    assert!(marker.starts_with(b"logical-import-stage-owner-v1\ntarget\n"));
    assert!(marker.ends_with(hex::encode(digest).as_bytes()));
    stage.discard().expect("discard stage");
}

#[test]
fn prepare_removes_orphaned_sidecar_without_stage_directory() {
    let parent = tempfile::tempdir().expect("tempdir");
    let target = parent.path().join("target");
    let lock = ImportLock::acquire(&target).expect("target lock");
    let digest = Sha256::digest(target.file_name().expect("target name").as_encoded_bytes());
    let prefix = format!(".logical-import-{}-", hex::encode(&digest[..8]));
    let orphan = parent.path().join(format!("{prefix}ORPHAN"));
    // Capture the exact ownership marker content this target would produce.
    let seed = ImportStage::prepare(&target).expect("seed stage");
    let marker = fs::read(stage_sidecar(seed.path())).expect("seed ownership marker");
    seed.discard().expect("discard seed stage");

    // Orphan: only the sidecar exists, no matching stage directory.
    fs::write(stage_sidecar(&orphan), &marker).expect("orphan ownership marker");
    assert!(!orphan.exists(), "no stage directory for the orphan marker");
    assert!(stage_sidecar(&orphan).is_file(), "orphan sidecar exists");

    let stage = ImportStage::prepare(&target).expect("prepare over orphan sidecar");
    assert!(
        !stage_sidecar(&orphan).exists(),
        "orphaned sidecar without stage directory was removed"
    );
    stage.discard().expect("discard fresh stage");
    drop(lock);
}

#[test]
fn prepared_stage_with_sidecar_passes_format_stamp_gate() {
    let parent = tempfile::tempdir().expect("tempdir");
    let target = parent.path().join("target");
    // Two fresh prepared stages: the first gate check writes a stamp into the
    // stage it inspects, so the second policy needs its own untouched stage.
    let compiled_stage = ImportStage::prepare(&target).expect("prepare stage");
    // The ownership sidecar lives beside the stage, never inside it, so the
    // same `check_data_dir` Writer gate a fresh boot runs must consider the
    // prepared stage fresh/empty (see load/stage_load.rs for the import line).
    assert!(
        stage_sidecar(compiled_stage.path()).is_file(),
        "ownership sidecar exists"
    );
    assert!(
        !compiled_stage.path().join(MARKER_SUFFIX).exists(),
        "no ownership marker inside the stage"
    );
    let outcome = check_data_dir(
        compiled_stage.path(),
        StampMode::Writer,
        &IgnoreSet::none(),
        &EpochPolicy::compiled(),
    )
    .expect("format stamp gate accepts the prepared stage");
    // Exact equality rejects an unexpected `Adopted` (stampless adoption).
    assert_eq!(
        outcome,
        StampOutcome::Created,
        "empty prepared stage gets a fresh stamp, never an adoption"
    );
    compiled_stage
        .discard()
        .expect("discard compiled-epoch stage");

    // An explicit policy whose current epoch is strictly greater than the
    // base must still create a stamp on a stampless prepared stage.
    let explicit_stage = ImportStage::prepare(&target).expect("prepare explicit-epoch stage");
    let outcome = check_data_dir(
        explicit_stage.path(),
        StampMode::Writer,
        &IgnoreSet::none(),
        &EpochPolicy::new(2, 1),
    )
    .expect("explicit current>base policy accepts the prepared stage");
    assert_eq!(
        outcome,
        StampOutcome::Created,
        "stampless stage is stamped, not adopted, under current>base"
    );
    explicit_stage
        .discard()
        .expect("discard explicit-epoch stage");
}

/// The stage is published as the data directory.
#[cfg(unix)]
#[test]
fn a_stage_can_be_entered_by_its_owner_only() {
    let parent = tempfile::tempdir().expect("tempdir");
    let target = parent.path().join("data");
    let _lock = ImportLock::acquire(&target).expect("target lock");

    let stage = ImportStage::prepare(&target).expect("stage");

    let mode = fs::metadata(stage.path())
        .expect("stage")
        .permissions()
        .mode();
    assert_eq!(mode & 0o077, 0, "{mode:o}");
    stage.discard().expect("discard");
}
