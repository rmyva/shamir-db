//! Regression tests for the bounded `.owner` marker read in stage cleanup
//! (task #2194): exact markers still delete, extended markers never do.

use std::fs;
use std::io::Write;

use crate::boot::config::diagnostics::logical_import::stage::dir::ImportStage;
use crate::boot::config::diagnostics::logical_import::stage::lock::ImportLock;

fn sidecar_path(stage_path: &std::path::Path) -> std::path::PathBuf {
    let mut sidecar = stage_path.as_os_str().to_os_string();
    sidecar.push(".owner");
    std::path::PathBuf::from(sidecar)
}

fn append_sidecar(stage_path: &std::path::Path, extra: &[u8]) {
    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(sidecar_path(stage_path))
        .expect("open ownership sidecar for append");
    file.write_all(extra).expect("append to ownership sidecar");
}

/// Seed a stale stage with the real producer and leave it in place.
fn seeded_stale_stage(target: &std::path::Path) -> std::path::PathBuf {
    let stage = ImportStage::prepare(target).expect("seed stage");
    let path = stage.path().to_path_buf();
    fs::write(path.join("payload"), b"stale").expect("stale stage payload");
    drop(stage);
    path
}

#[test]
fn cleanup_removes_stage_whose_marker_is_exactly_expected() {
    let parent = tempfile::tempdir().expect("tempdir");
    let target = parent.path().join("target");
    let _lock = ImportLock::acquire(&target).expect("target lock");
    let stale = seeded_stale_stage(&target);

    ImportStage::prepare(&target).expect("prepare over exact marker");

    assert!(!stale.exists(), "stage with exact marker was removed");
    assert!(
        !sidecar_path(&stale).exists(),
        "exact-marker sidecar was removed with its stage"
    );
}

#[test]
fn cleanup_keeps_stage_whose_marker_is_one_byte_longer() {
    let parent = tempfile::tempdir().expect("tempdir");
    let target = parent.path().join("target");
    let _lock = ImportLock::acquire(&target).expect("target lock");
    let stale = seeded_stale_stage(&target);
    append_sidecar(&stale, b"x");

    ImportStage::prepare(&target).expect("prepare over extended marker");

    assert!(stale.is_dir(), "stage with extended marker was kept");
    assert!(
        stale.join("payload").is_file(),
        "kept stage payload survives"
    );
    let found = fs::read(sidecar_path(&stale)).expect("extended marker remains");
    assert!(
        found.starts_with(b"logical-import-stage-owner-v1\ntarget\n"),
        "extended marker keeps the original content"
    );
    assert!(found.ends_with(b"x"), "appended byte survives");
}

/// Drop a seed stage handle after removing only its (empty) directory,
/// leaving its actual `.owner` sidecar behind as an orphan.
fn orphan_seed_stage(target: &std::path::Path) -> std::path::PathBuf {
    let seed = ImportStage::prepare(target).expect("seed stage");
    let stage_path = seed.path().to_path_buf();
    fs::remove_dir(&stage_path).expect("remove empty seed stage directory");
    drop(seed);
    stage_path
}

#[test]
fn orphan_sidecar_exactly_expected_is_removed() {
    let parent = tempfile::tempdir().expect("tempdir");
    let target = parent.path().join("target");
    let _lock = ImportLock::acquire(&target).expect("target lock");
    let orphan = orphan_seed_stage(&target);
    fs::read(sidecar_path(&orphan)).expect("seed ownership marker");
    assert!(
        !orphan.exists(),
        "only the empty stage directory was removed"
    );

    ImportStage::prepare(&target).expect("prepare over exact orphan");

    assert!(!orphan.exists(), "empty orphan stage directory was removed");
    assert!(
        !sidecar_path(&orphan).exists(),
        "exact orphan sidecar was removed"
    );
}

#[test]
fn orphan_sidecar_one_byte_longer_is_kept() {
    let parent = tempfile::tempdir().expect("tempdir");
    let target = parent.path().join("target");
    let _lock = ImportLock::acquire(&target).expect("target lock");
    let orphan = orphan_seed_stage(&target);
    let marker = fs::read(sidecar_path(&orphan)).expect("seed ownership marker");
    append_sidecar(&orphan, b"x");
    assert!(
        !orphan.exists(),
        "only the empty stage directory was removed"
    );

    ImportStage::prepare(&target).expect("prepare over extended orphan");

    let mut expected = marker;
    expected.extend_from_slice(b"x");
    assert_eq!(
        fs::read(sidecar_path(&orphan)).expect("extended orphan sidecar remains"),
        expected,
        "extended orphan sidecar was kept"
    );
}
