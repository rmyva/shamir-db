//! Recursive creation keeps existing ancestors intact and makes every new
//! component private, including when the destination is relative.

#[cfg(windows)]
use crate::path_access;
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::Path;

use crate::{create_private_dir_all, verify_private_dir};

#[test]
fn relative_destination_without_changing_directory_creates_private_parents() {
    let cwd = std::env::current_dir().unwrap();
    let relative_root = format!("private-dir-relative-{}", std::process::id());
    let base = cwd.join(&relative_root);
    assert!(!base.exists(), "test path must be absent");
    let path = Path::new(&relative_root).join("parent").join("leaf");
    create_private_dir_all(&path).unwrap();
    verify_private_dir(&base).unwrap();
    verify_private_dir(&base.join("parent")).unwrap();
    verify_private_dir(&base.join("parent/leaf")).unwrap();
    fs::remove_dir_all(base).unwrap();
}

#[test]
fn existing_ancestor_permissions_are_preserved() {
    let sandbox = tempfile::tempdir().unwrap();
    let existing = sandbox.path().join("existing");
    fs::create_dir(&existing).unwrap();
    #[cfg(unix)]
    {
        fs::set_permissions(&existing, fs::Permissions::from_mode(0o750)).unwrap();
        create_private_dir_all(&existing.join("new/leaf")).unwrap();
        assert_eq!(
            fs::metadata(&existing).unwrap().permissions().mode() & 0o777,
            0o750
        );
    }
    #[cfg(windows)]
    {
        let before = path_access(&existing).unwrap();
        create_private_dir_all(&existing.join("new/leaf")).unwrap();
        assert_eq!(path_access(&existing).unwrap(), before);
    }
    verify_private_dir(&existing.join("new")).unwrap();
    verify_private_dir(&existing.join("new/leaf")).unwrap();
}

#[cfg(unix)]
#[test]
fn symlink_ancestor_is_resolved_and_new_components_are_private() {
    let sandbox = tempfile::tempdir().unwrap();
    let target = sandbox.path().join("target");
    let alias = sandbox.path().join("alias");
    fs::create_dir(&target).unwrap();
    symlink(&target, &alias).unwrap();
    create_private_dir_all(&alias.join("new/leaf")).unwrap();
    verify_private_dir(&target.join("new")).unwrap();
    verify_private_dir(&target.join("new/leaf")).unwrap();
    assert!(!target.join("new").is_symlink());
}

#[cfg(windows)]
#[test]
fn junction_ancestor_is_resolved_and_new_components_are_private() {
    let sandbox = tempfile::tempdir().unwrap();
    let target = sandbox.path().join("target");
    let alias = sandbox.path().join("alias");
    fs::create_dir(&target).unwrap();
    let status = std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(&alias)
        .arg(&target)
        .status()
        .expect("mklink");
    assert!(status.success());
    create_private_dir_all(&alias.join("new/leaf")).unwrap();
    verify_private_dir(&target.join("new")).unwrap();
    verify_private_dir(&target.join("new/leaf")).unwrap();
    assert!(target.join("new").is_dir());
}

#[test]
fn existing_symlink_to_directory_is_accepted() {
    let sandbox = tempfile::tempdir().unwrap();
    let target = sandbox.path().join("target");
    let alias = sandbox.path().join("alias");
    fs::create_dir(&target).unwrap();
    #[cfg(unix)]
    symlink(&target, &alias).unwrap();
    #[cfg(windows)]
    {
        let status = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .arg(&alias)
            .arg(&target)
            .status()
            .expect("mklink");
        assert!(status.success());
    }

    // What already exists keeps its rights, whatever they are.
    #[cfg(unix)]
    let rights = |path: &Path| fs::metadata(path).unwrap().permissions().mode();
    #[cfg(windows)]
    let rights = |path: &Path| path_access(path).unwrap();
    let before = rights(&target);
    create_private_dir_all(&alias).unwrap();
    assert_eq!(rights(&target), before);
    assert!(alias.is_dir());
}
