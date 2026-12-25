use std::path::PathBuf;

use crate::durable_dir::{
    create_dir_all_synced, fail_next_sync_of, open_dir_synced, synced_under, SyncedDir,
};

fn entry(dir: PathBuf, new_entry: PathBuf) -> SyncedDir {
    SyncedDir {
        dir,
        new_entry: Some(new_entry),
    }
}

#[test]
fn each_new_level_syncs_its_parent_and_an_existing_path_syncs_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let first = root.join("a");
    let second = first.join("b");

    assert!(create_dir_all_synced(&second).unwrap());
    let expected = vec![
        entry(root.to_path_buf(), first.clone()),
        entry(first.clone(), second.clone()),
    ];
    assert_eq!(synced_under(root), expected);

    assert!(!create_dir_all_synced(&second).unwrap());
    assert_eq!(synced_under(root), expected);
}

#[test]
fn opening_an_existing_directory_syncs_its_parent_once() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("made-before-a-crash");
    std::fs::create_dir(&dir).unwrap();

    open_dir_synced(&dir).unwrap();

    assert_eq!(
        synced_under(tmp.path()),
        vec![SyncedDir {
            dir: tmp.path().to_path_buf(),
            new_entry: None,
        }]
    );
}

#[test]
fn a_failed_sync_is_returned_and_the_retry_syncs_again() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("new");
    fail_next_sync_of(tmp.path());

    assert!(create_dir_all_synced(&dir).is_err());
    assert!(!dir.exists(), "an unsynced level must not look finished");

    assert!(create_dir_all_synced(&dir).unwrap());
    assert_eq!(
        synced_under(tmp.path()),
        vec![entry(tmp.path().to_path_buf(), dir)]
    );
}

#[test]
fn a_file_in_the_way_is_an_error() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("file");
    std::fs::write(&file, b"x").unwrap();

    assert!(create_dir_all_synced(&file).is_err());
}
