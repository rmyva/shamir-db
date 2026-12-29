use std::io::ErrorKind;
use std::path::PathBuf;

use crate::durable_dir::{
    create_dir_all_synced, fail_next_sync_of, fail_next_sync_with, open_dir_synced, synced_under,
    SyncedDir,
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
fn opening_data_after_an_interrupted_parent_mkdir_syncs_each_parent() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let a = root.join("a");
    let data = a.join("data");
    std::fs::create_dir(&a).unwrap();
    fail_next_sync_of(root);

    assert!(open_dir_synced(&data).is_err());
    assert!(!data.exists());
    assert!(synced_under(root).is_empty());

    open_dir_synced(&data).unwrap();
    assert_eq!(
        synced_under(root),
        vec![
            SyncedDir {
                dir: root.to_path_buf(),
                new_entry: None,
            },
            entry(a, data),
        ]
    );
}

// The data directory is a mount point, or the level above it is one.
#[test]
fn only_a_directory_that_was_there_may_lie_where_directories_cannot_be_synced() {
    for kind in [ErrorKind::InvalidInput, ErrorKind::Unsupported] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let mounted = root.join("mounted");
        std::fs::create_dir(&mounted).unwrap();

        fail_next_sync_with(root, kind);
        open_dir_synced(&mounted).unwrap();
        assert!(synced_under(root).is_empty(), "the failure was met");

        let data = mounted.join("data");
        fail_next_sync_with(root, kind);
        open_dir_synced(&data).unwrap();
        assert_eq!(
            synced_under(root),
            vec![entry(mounted.clone(), data.clone())]
        );

        let new = data.join("new");
        fail_next_sync_with(&data, kind);
        assert!(open_dir_synced(&new).is_err());
        assert!(!new.exists());
    }
}

#[test]
fn a_file_in_the_way_is_an_error() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("file");
    std::fs::write(&file, b"x").unwrap();

    assert!(create_dir_all_synced(&file).is_err());
}
