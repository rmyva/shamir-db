//! Behavior-only regression for the `.owner` bounded read (task #2194):
//! cleanup of a stage with a multi-MiB `.owner` must treat it as foreign and
//! keep the stage. No counting allocator is reachable from this crate's test
//! tree without visibility widening (crate hostile-input tests were checked:
//! no `GlobalAlloc` pattern exists in `crates/server/shamir-server/src`), so
//! allocation coverage is behavior-only and asserted through outcomes.

use std::fs;
use std::io::Write;

use crate::boot::config::diagnostics::logical_import::stage::dir::ImportStage;
use crate::boot::config::diagnostics::logical_import::stage::lock::ImportLock;

fn sidecar_path(stage_path: &std::path::Path) -> std::path::PathBuf {
    let mut sidecar = stage_path.as_os_str().to_os_string();
    sidecar.push(".owner");
    std::path::PathBuf::from(sidecar)
}

#[test]
fn stale_cleanup_with_huge_marker_keeps_stage_and_sidecar() {
    let parent = tempfile::tempdir().expect("tempdir");
    // A long target name inflates the expected marker; the padding stays
    // within filename limits.
    let long_name = format!("target-{}", "n".repeat(200));
    let target = parent.path().join(&long_name);
    let _lock = ImportLock::acquire(&target).expect("target lock");
    let stale = ImportStage::prepare(&target).expect("seed stage");
    let stage_path = stale.path().to_path_buf();
    fs::write(stage_path.join("payload"), b"stale").expect("stale stage payload");
    let sidecar = sidecar_path(&stage_path);
    let expected = fs::read(&sidecar).expect("seed ownership marker");
    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(&sidecar)
        .expect("open ownership sidecar for append");
    let chunk = [b'x'; 65536];
    for _ in 0..64 {
        file.write_all(&chunk).expect("append 4 MiB to marker");
    }
    drop(file);
    drop(stale);

    let fresh = ImportStage::prepare(&target).expect("prepare over huge marker");

    assert!(stage_path.is_dir(), "huge-marked stage was kept");
    assert!(
        stage_path.join("payload").is_file(),
        "kept stage payload survives"
    );
    let found = fs::read(&sidecar).expect("huge marker sidecar remains");
    assert_eq!(
        found.len(),
        expected.len() + 4 * 1024 * 1024,
        "huge marker sidecar remains in place with its full 4 MiB extent"
    );
    assert!(
        found.starts_with(&expected),
        "huge marker keeps the original content prefix"
    );
    fresh.discard().expect("discard fresh stage");
}

#[test]
fn orphan_cleanup_with_huge_marker_keeps_sidecar() {
    let parent = tempfile::tempdir().expect("tempdir");
    let target = parent.path().join("target");
    let _lock = ImportLock::acquire(&target).expect("target lock");
    let seed = ImportStage::prepare(&target).expect("seed stage");
    let stage_path = seed.path().to_path_buf();
    fs::remove_dir(&stage_path).expect("remove empty seed stage directory");
    drop(seed);
    let sidecar = sidecar_path(&stage_path);
    let expected = fs::read(&sidecar).expect("seed ownership marker");
    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(&sidecar)
        .expect("open ownership sidecar for append");
    let chunk = [b'x'; 65536];
    for _ in 0..64 {
        file.write_all(&chunk).expect("append 4 MiB to marker");
    }
    drop(file);

    let fresh = ImportStage::prepare(&target).expect("prepare over huge orphan marker");

    let found = fs::read(&sidecar).expect("huge orphan sidecar remains");
    assert_eq!(
        found.len(),
        expected.len() + 4 * 1024 * 1024,
        "huge orphan sidecar remains with its full 4 MiB extent"
    );
    assert!(
        found.starts_with(&expected),
        "huge orphan sidecar keeps the original content prefix"
    );
    fresh.discard().expect("discard fresh stage");
}
