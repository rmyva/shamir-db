//! Links planted in the data directory are refused before the work starts.

use std::path::Path;
#[cfg(windows)]
use std::process::Command;

use tempfile::TempDir;

use crate::superuser_recovery::{run, RecoveryError};

use super::recovery_tests::{args, data_dir, kdf_config, snapshot};

/// A directory link that needs no privilege: a symlink, or a junction.
#[cfg(unix)]
fn link_dir(target: &Path, link: &Path) {
    std::os::unix::fs::symlink(target, link).expect("symlink");
}

#[cfg(windows)]
fn link_dir(target: &Path, link: &Path) {
    let status = Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .status()
        .expect("mklink");
    assert!(status.success());
}

/// A data directory whose `linked` store is a link into `real`.
fn linked_data_dir(real: &Path, linked: &str) -> TempDir {
    let temp = TempDir::new().expect("tempdir");
    for name in ["users", "server_meta"] {
        if name == linked {
            link_dir(&real.join(name), &temp.path().join(name));
        } else {
            std::fs::create_dir(temp.path().join(name)).expect("dir");
        }
    }
    temp
}

#[test]
fn a_linked_users_directory_is_refused_before_anything_is_opened() {
    let real = data_dir();
    let temp = linked_data_dir(real.path(), "users");
    let before = snapshot(&real.path().join("users"));

    let refused = run(temp.path(), &args("root"), &kdf_config(), || true);

    assert!(
        matches!(refused, Err(RecoveryError::Link(_))),
        "{refused:?}"
    );
    assert_eq!(snapshot(&real.path().join("users")), before);
    assert!(!temp.path().join(".shamir.lock").exists());
}

/// Unix drops root before using the directory, so only Windows refuses these.
#[cfg(windows)]
#[test]
fn a_linked_server_meta_or_lock_is_refused() {
    let real = data_dir();
    let temp = linked_data_dir(real.path(), "server_meta");
    let refused = run(temp.path(), &args("root"), &kdf_config(), || true);
    assert!(
        matches!(refused, Err(RecoveryError::Link(_))),
        "{refused:?}"
    );

    let temp = data_dir();
    let elsewhere = temp.path().join("elsewhere");
    std::fs::create_dir(&elsewhere).expect("dir");
    link_dir(&elsewhere, &temp.path().join(".shamir.lock"));
    let refused = run(temp.path(), &args("root"), &kdf_config(), || true);
    assert!(
        matches!(refused, Err(RecoveryError::Link(_))),
        "{refused:?}"
    );
}

/// The stores are checked at every depth, not only at the top.
#[cfg(windows)]
#[test]
fn a_reparse_point_below_a_store_is_refused() {
    for store in ["users", "server_meta"] {
        let temp = data_dir();
        let elsewhere = TempDir::new().expect("tempdir");
        let nested = temp.path().join(store).join("nested");
        std::fs::create_dir(&nested).expect("dir");
        link_dir(elsewhere.path(), &nested.join("link"));
        let before = snapshot(&temp.path().join("users"));

        let refused = run(temp.path(), &args("root"), &kdf_config(), || true);

        assert!(
            matches!(refused, Err(RecoveryError::Link(_))),
            "{store}: {refused:?}"
        );
        assert_eq!(snapshot(&temp.path().join("users")), before);
        assert!(!temp.path().join(".shamir.lock").exists());
    }
}

#[cfg(unix)]
#[test]
fn a_linked_lock_file_is_refused_and_its_target_kept() {
    let temp = data_dir();
    let victim = temp.path().join("victim");
    std::fs::write(&victim, "keep me").expect("victim");
    std::os::unix::fs::symlink(&victim, temp.path().join(".shamir.lock")).expect("symlink");

    let refused = run(temp.path(), &args("root"), &kdf_config(), || true);

    assert!(
        matches!(refused, Err(RecoveryError::Lock(_))),
        "{refused:?}"
    );
    assert_eq!(std::fs::read_to_string(&victim).expect("read"), "keep me");
}
