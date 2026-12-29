//! Offline backup destination privacy guarantees.

use std::fs;

use crate::sync::durability::backup::backup;
#[cfg(windows)]
use crate::sync::durability::backup::{create_private_dir, create_snapshot_dir};

#[test]
fn destination_inside_source_is_refused_before_copying() {
    let source = tempfile::tempdir().unwrap();
    let payload = source.path().join("payload");
    fs::write(&payload, b"source remains untouched").unwrap();
    let destination = source.path().join("nested").join("snapshots");

    assert!(backup(source.path(), &destination).is_err());

    assert_eq!(fs::read(payload).unwrap(), b"source remains untouched");
    assert!(!destination.exists(), "refusal must happen before copying");
}

#[test]
fn destination_creation_failure_happens_before_copying() {
    let source = tempfile::tempdir().unwrap();
    let payload = source.path().join("payload");
    fs::write(&payload, b"source remains untouched").unwrap();
    let destination = tempfile::tempdir().unwrap();
    let blocker = destination.path().join("not-a-directory");
    fs::write(&blocker, b"existing file").unwrap();
    let root = blocker.join("snapshots");

    assert!(backup(source.path(), &root).is_err());

    assert_eq!(fs::read(payload).unwrap(), b"source remains untouched");
    assert_eq!(fs::read(blocker).unwrap(), b"existing file");
    assert!(!root.exists(), "failed creation must happen before copying");
}

#[test]
fn missing_destination_parents_and_snapshot_are_private() {
    let source = tempfile::tempdir().unwrap();
    fs::write(source.path().join("payload"), b"backup bytes").unwrap();
    let destination = tempfile::tempdir().unwrap();
    let root = destination.path().join("missing").join("parents");

    let report = backup(source.path(), &root).expect("offline backup succeeds");

    shamir_private_dir::verify_private_dir(root.parent().unwrap()).unwrap();
    shamir_private_dir::verify_private_dir(&root).unwrap();
    shamir_private_dir::verify_private_dir(&report.dest_dir).unwrap();
}

/// A staged data directory becomes the one the service opens, and `restore` may
/// run under another account: it takes the rights of its parent. A snapshot
/// admits only its owner.
#[cfg(windows)]
#[test]
fn a_staged_data_directory_keeps_the_rights_of_its_parent() {
    let parent = tempfile::tempdir().unwrap();
    let ordinary = parent.path().join("ordinary");
    let staged = parent.path().join("staged");
    let snapshot = parent.path().join("snapshot");
    fs::create_dir(&ordinary).unwrap();
    create_private_dir(&staged).unwrap();
    create_snapshot_dir(&snapshot).unwrap();

    let rights = |path| shamir_private_dir::path_access(path).unwrap();
    assert_eq!(rights(staged.as_path()), rights(ordinary.as_path()));
    shamir_private_dir::verify_private_dir(&snapshot).unwrap();
}
