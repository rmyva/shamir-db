//! `create_secret_file`: private from the start, never over an existing path.

use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use crate::create_secret_file;

#[test]
fn a_secret_file_holds_its_contents_and_only_the_owner_reads_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("secret");
    create_secret_file(&path, b"token").expect("create");
    assert_eq!(fs::read(&path).expect("read"), b"token");
    #[cfg(unix)]
    assert_eq!(
        fs::metadata(&path).expect("stat").permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn an_existing_file_is_not_touched() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("secret");
    fs::write(&path, b"old").expect("write");
    let error = create_secret_file(&path, b"new").expect_err("must refuse");
    assert_eq!(error.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(fs::read(&path).expect("read"), b"old");
}
