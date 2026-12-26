#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use shamir_db::storage::durable_dir::synced_under;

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

#[test]
fn new_server_folders_are_synced_and_synced_again_at_the_next_start() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let stores = ["server_meta", "users", "audit_checkpoint"].map(|name| data.join(name));
    data_dir::ensure(&data).unwrap();
    data_dir::create_stores(&data).unwrap();
    let synced = synced_under(root.path());
    for entry in std::iter::once(&data).chain(&stores) {
        assert!(
            synced
                .iter()
                .any(|sync| sync.new_entry.as_ref() == Some(entry)
                    && Some(sync.dir.as_path()) == entry.parent()),
            "{entry:?} is not durable in its parent: {synced:?}"
        );
    }

    // As fjall would.
    for store in &stores {
        std::fs::create_dir(store.join("keyspaces")).unwrap();
    }
    data_dir::ensure(&data).unwrap();
    data_dir::create_stores(&data).unwrap();
    data_dir::sync_stores(&data).unwrap();
    let again: Vec<_> = synced_under(root.path()).split_off(synced.len());
    assert!(again.iter().all(|sync| sync.new_entry.is_none()));
    let expected: Vec<_> = [root.path().to_path_buf(), data.clone()]
        .into_iter()
        .chain(stores.iter().map(|store| store.join("keyspaces")))
        .collect();
    assert_eq!(
        again.into_iter().map(|sync| sync.dir).collect::<Vec<_>>(),
        expected
    );
}
