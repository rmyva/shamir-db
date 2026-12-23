//! `private_file_repair`: an owner-only file passes, a file another account
//! can read gets a command, and running that command makes it pass.

use std::fs::{self, File};
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::{create_private_dir, private_file_repair};

/// An owner-only file in a fresh private directory.
fn private_file(root: &Path) -> PathBuf {
    let dir = root.join("keys");
    create_private_dir(&dir).expect("private dir");
    let path = dir.join("key.hex");
    fs::write(&path, b"secret").expect("write");
    #[cfg(unix)]
    chmod(&path, 0o600);
    path
}

fn judged(path: &Path) -> Option<String> {
    let file = File::open(path).expect("open");
    private_file_repair(&file, path).expect("judge")
}

#[cfg(unix)]
fn chmod(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("chmod");
}

#[cfg(unix)]
fn run(line: &str) {
    let status = Command::new("sh").args(["-c", line]).status().expect("sh");
    assert!(status.success(), "{line}");
}

#[cfg(windows)]
fn run(line: &str) {
    let status = Command::new("cmd")
        .raw_arg("/C")
        .raw_arg(line)
        .status()
        .expect("cmd");
    assert!(status.success(), "{line}");
}

#[test]
fn an_owner_only_file_passes() {
    let root = tempfile::tempdir().expect("tempdir");
    assert_eq!(judged(&private_file(root.path())), None);
}

#[cfg(unix)]
#[test]
fn group_or_other_access_is_refused_and_the_command_repairs_it() {
    let root = tempfile::tempdir().expect("tempdir");
    let path = private_file(root.path());
    for mode in [0o640, 0o604, 0o620] {
        chmod(&path, mode);
        let repair = judged(&path).unwrap_or_else(|| panic!("mode {mode:o} must be refused"));
        assert!(repair.starts_with("chmod 600 "), "{repair}");
        run(&repair);
        assert_eq!(judged(&path), None, "mode {mode:o} repaired");
    }
}

#[cfg(windows)]
#[test]
fn everyone_read_is_refused_and_the_commands_repair_it() {
    let root = tempfile::tempdir().expect("tempdir");
    let path = private_file(root.path());
    run(&format!("icacls \"{}\" /grant *S-1-1-0:R", path.display()));
    let repair = judged(&path).expect("Everyone can read");
    repair.lines().for_each(run);
    assert_eq!(judged(&path), None);
}
