use shamir_storage::durable_dir::{synced_under, SyncedDir};

use crate::SegmentSet;

#[tokio::test]
async fn a_segment_directory_is_synced_into_its_parent_at_every_open() {
    let tmp = tempfile::tempdir().unwrap();
    let wal = tmp.path().join("main.shamirwal");
    let sync = |new_entry| SyncedDir {
        dir: tmp.path().to_path_buf(),
        new_entry,
    };

    drop(SegmentSet::open(wal.clone(), 1024).await.unwrap());
    assert_eq!(synced_under(tmp.path()), vec![sync(Some(wal.clone()))]);

    drop(SegmentSet::open(wal.clone(), 1024).await.unwrap());
    assert_eq!(synced_under(tmp.path()), vec![sync(Some(wal)), sync(None)]);
}
