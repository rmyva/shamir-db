//! The maintenance lock is not opened through a link and does not overwrite a
//! file that has another name.

#[cfg(unix)]
use std::ffi::CString;
use std::fs;
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
#[cfg(windows)]
use std::process::Command;

use tempfile::TempDir;

use crate::maintenance_lock;

#[test]
fn a_hard_linked_file_is_not_rewritten() {
    let dir = TempDir::new().unwrap();
    let victim = dir.path().join("victim");
    fs::write(&victim, b"not a lock file").unwrap();
    fs::hard_link(&victim, dir.path().join(".shamir.lock")).unwrap();

    drop(maintenance_lock::acquire(dir.path()).unwrap());

    assert_eq!(fs::read(&victim).unwrap(), b"not a lock file");
}

#[cfg(unix)]
#[test]
fn a_symlink_is_not_followed() {
    let dir = TempDir::new().unwrap();
    let victim = dir.path().join("victim");
    let lock = dir.path().join(".shamir.lock");
    std::os::unix::fs::symlink(&victim, &lock).unwrap();

    assert!(maintenance_lock::acquire(dir.path()).is_err());
    assert!(!victim.exists(), "a dangling link must create nothing");

    fs::write(&victim, b"keep me").unwrap();
    assert!(maintenance_lock::acquire(dir.path()).is_err());
    assert_eq!(fs::read(&victim).unwrap(), b"keep me");
}

/// A junction needs no privilege, unlike a file symlink.
#[cfg(windows)]
#[test]
fn a_junction_is_not_followed() {
    let dir = TempDir::new().unwrap();
    let target = dir.path().join("target");
    fs::create_dir(&target).unwrap();
    let status = Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(dir.path().join(".shamir.lock"))
        .arg(&target)
        .status()
        .unwrap();
    assert!(status.success());
    fs::remove_dir(&target).unwrap();

    assert!(maintenance_lock::acquire(dir.path()).is_err());
    assert!(!target.exists(), "nothing is created through the junction");
}

#[test]
fn a_probe_takes_a_regular_file_only() {
    let dir = TempDir::new().unwrap();
    let lock = dir.path().join("lock");
    let missing = maintenance_lock::open_to_probe(&lock).unwrap_err();
    assert_eq!(missing.kind(), std::io::ErrorKind::NotFound);
    assert!(!lock.exists(), "a probe creates nothing");

    fs::write(&lock, b"").unwrap();
    maintenance_lock::open_to_probe(&lock).unwrap();

    fs::remove_file(&lock).unwrap();
    fs::create_dir(&lock).unwrap();
    assert!(maintenance_lock::open_to_probe(&lock).is_err());
}

/// A read-only open of a FIFO without a writer blocks unless asked not to.
#[cfg(unix)]
#[test]
fn a_probe_neither_follows_a_link_nor_blocks_on_a_fifo() {
    let dir = TempDir::new().unwrap();
    let victim = dir.path().join("victim");
    fs::write(&victim, b"").unwrap();
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&victim, &link).unwrap();
    assert!(maintenance_lock::open_to_probe(&link).is_err());

    let fifo = dir.path().join("fifo");
    make_fifo(&fifo);
    assert!(maintenance_lock::open_to_probe(&fifo).is_err());
}

#[cfg(unix)]
fn make_fifo(path: &std::path::Path) {
    let name = CString::new(path.as_os_str().as_bytes()).unwrap();
    // SAFETY: `name` is a NUL-terminated string that outlives the call.
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
}

/// The backup probes the source's locks before it copies.
#[cfg(unix)]
#[test]
fn a_backup_refuses_a_lock_that_is_a_link() {
    let dir = TempDir::new().unwrap();
    let source = dir.path().join("data");
    fs::create_dir(&source).unwrap();
    let elsewhere = dir.path().join("elsewhere");
    fs::write(&elsewhere, b"").unwrap();
    std::os::unix::fs::symlink(&elsewhere, source.join(".shamir.lock")).unwrap();

    assert!(crate::backup::backup(&source, &dir.path().join("out")).is_err());
    assert!(!dir.path().join("out").exists());
}

#[test]
fn a_stop_that_was_not_clean_is_told_to_the_next_server() {
    let dir = TempDir::new().unwrap();
    let mut server = maintenance_lock::acquire(dir.path()).unwrap();
    assert!(!maintenance_lock::mark_running(&mut server));
    drop(server);

    // An offline command in between does not hide it.
    drop(maintenance_lock::acquire(dir.path()).unwrap());

    let mut server = maintenance_lock::acquire(dir.path()).unwrap();
    assert!(maintenance_lock::mark_running(&mut server));
    maintenance_lock::mark_stopped(&mut server);
    drop(server);

    let mut server = maintenance_lock::acquire(dir.path()).unwrap();
    assert!(!maintenance_lock::mark_running(&mut server));
}
