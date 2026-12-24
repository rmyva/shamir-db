#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use crate::server::server_launcher::data_dir;

#[test]
fn a_missing_data_directory_is_created_and_an_existing_one_accepted() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("parent").join("data");
    data_dir::ensure(&path).unwrap();
    assert!(path.is_dir());
    data_dir::ensure(&path).unwrap();
}

#[cfg(unix)]
#[test]
fn a_new_data_directory_is_closed_and_a_chosen_mode_is_kept() {
    let mode =
        |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("parent").join("data");
    data_dir::ensure(&path).unwrap();
    assert_eq!(mode(&path), 0o700);
    assert_eq!(mode(path.parent().unwrap()), 0o700);

    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o750)).unwrap();
    data_dir::ensure(&path).unwrap();
    assert_eq!(mode(&path), 0o750);
}
