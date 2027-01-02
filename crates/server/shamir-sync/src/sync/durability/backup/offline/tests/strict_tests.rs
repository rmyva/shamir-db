//! A source is opened through directory handles, following no link another
//! account could have placed, and a refusal names nothing.

use std::fs;
use std::io::ErrorKind;
#[cfg(unix)]
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use tempfile::TempDir;

use super::super::copy_dir_recursive;
use super::super::strict::{list_strict, open_strict, EntryKind};
use crate::sync::durability::backup::{
    backup, restore_with_probe, verify_manifest, MANIFEST_FILE_NAME,
};
#[cfg(unix)]
use crate::sync::durability::backup::{open_source_file, resolve_source};

/// A temporary directory under its link-free name.
fn scratch() -> (TempDir, PathBuf) {
    let temp = TempDir::new().expect("tempdir");
    let root = fs::canonicalize(temp.path()).expect("canonical");
    (temp, root)
}

/// A directory link that needs no privilege: a symlink, or a junction.
#[cfg(unix)]
fn link_dir(target: &Path, link: &Path) {
    symlink(target, link).expect("symlink");
}

#[cfg(windows)]
fn link_dir(target: &Path, link: &Path) {
    let status = std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .status()
        .expect("mklink");
    assert!(status.success());
}

/// As after a directory is swapped for a link between the listing and the
/// open.
#[test]
fn no_link_is_followed_at_any_depth() {
    let (_temp, root) = scratch();
    let inner = root.join("real").join("inner");
    fs::create_dir_all(&inner).expect("dirs");
    fs::write(inner.join("file"), b"x").expect("file");
    let swapped = root.join("swapped");
    link_dir(&root.join("real"), &swapped);

    open_strict(&inner.join("file")).expect("no link on the way");
    let refused = open_strict(&swapped.join("inner").join("file")).expect_err("a link above");
    assert_eq!(refused.kind(), ErrorKind::InvalidData, "{refused}");
    assert!(list_strict(&swapped).is_err());
    assert!(list_strict(&swapped.join("inner")).is_err());

    let mut listed = list_strict(&root).expect("list");
    listed.sort_by(|left, right| left.0.cmp(&right.0));
    let kinds: Vec<EntryKind> = listed.iter().map(|(_, kind)| *kind).collect();
    assert_eq!(kinds, [EntryKind::Dir, EntryKind::Other]);
}

/// A link in a directory anyone can write into could be anyone's.
#[cfg(unix)]
#[test]
fn a_source_behind_a_link_others_could_place_is_refused() {
    let (_temp, root) = scratch();
    let data = root.join("data");
    fs::create_dir(&data).expect("data");
    fs::write(data.join("file"), b"x").expect("file");
    let own = root.join("own");
    link_dir(&data, &own);
    assert_eq!(resolve_source(&own).expect("the caller's own link"), data);

    let shared = root.join("shared");
    fs::create_dir(&shared).expect("shared");
    fs::set_permissions(&shared, fs::Permissions::from_mode(0o777)).expect("chmod");
    let planted = shared.join("data");
    link_dir(&data, &planted);

    assert!(resolve_source(&planted).is_err());
    assert!(open_source_file(&planted.join("file")).is_err());
    let out = root.join("out");
    assert!(backup(&planted, &out).is_err());
    assert!(!out.exists(), "nothing was copied");
}

/// The error of a refused restore shows neither the file nor what is in it.
#[test]
fn a_refused_restore_names_no_file_size_or_hash() {
    let (_temp, root) = scratch();
    let data = root.join("data");
    fs::create_dir(&data).expect("data");
    fs::write(data.join("account-list.bin"), b"as backed up").expect("file");
    let snapshot = backup(&data, &root.join("snapshots"))
        .expect("backup")
        .dest_dir;
    let other = b"what was put there instead, longer";
    fs::write(snapshot.join("account-list.bin"), other).expect("swap");

    let error = restore_with_probe(&snapshot, &root.join("target"), true, |_| Ok(()))
        .expect_err("a changed file refuses");

    let hash = hex::encode(Sha256::digest(other));
    let text = error.to_string();
    assert!(!text.contains("account-list"), "{text}");
    assert!(!text.contains(&hash), "{text}");
    assert!(!text.contains(&other.len().to_string()), "{text}");
    assert!(!format!("{error:?}").contains(&hash));
}

/// What is planted where the copy writes is not written through.
#[test]
fn the_copy_writes_through_no_directory_link_in_its_output() {
    let (_temp, root) = scratch();
    let src = root.join("src");
    fs::create_dir_all(src.join("sub")).expect("dirs");
    fs::write(src.join("sub").join("file"), b"x").expect("file");
    let elsewhere = root.join("elsewhere");
    fs::create_dir(&elsewhere).expect("elsewhere");
    let dst = root.join("dst");
    fs::create_dir(&dst).expect("dst");
    link_dir(&elsewhere, &dst.join("sub"));
    let (mut bytes, mut files) = (0, 0);

    let copied = copy_dir_recursive(&src, &dst, &mut bytes, &mut files, false, true, None);

    assert!(copied.is_err());
    assert_eq!(fs::read_dir(&elsewhere).expect("list").count(), 0);
}

#[cfg(unix)]
#[test]
fn the_copy_writes_through_no_file_link_in_its_output() {
    let (_temp, root) = scratch();
    let src = root.join("src");
    fs::create_dir(&src).expect("src");
    fs::write(src.join("file"), b"from the source").expect("file");
    let victim = root.join("victim");
    fs::write(&victim, b"keep me").expect("victim");
    let dst = root.join("dst");
    fs::create_dir(&dst).expect("dst");
    symlink(&victim, dst.join("file")).expect("symlink");
    let (mut bytes, mut files) = (0, 0);

    let copied = copy_dir_recursive(&src, &dst, &mut bytes, &mut files, false, true, None);

    assert!(copied.is_err());
    assert_eq!(fs::read(&victim).expect("read"), b"keep me");
}

/// Without its root a path would be walked from `/` instead.
#[cfg(unix)]
#[test]
fn a_path_without_a_root_is_refused() {
    let (_temp, root) = scratch();
    let file = root.join("file");
    fs::write(&file, b"x").expect("file");

    assert!(open_strict(file.strip_prefix("/").expect("absolute")).is_err());
    assert!(list_strict(root.strip_prefix("/").expect("absolute")).is_err());
}

#[cfg(unix)]
#[test]
fn v1_literal_backslash_cache_names_round_trip_without_real_cache() {
    let (_temp, root) = scratch();
    let data = root.join("data");
    let literal_file = data.join("cache\\note");
    let literal_folder = data.join("cache\\folder");
    fs::create_dir_all(&literal_folder).expect("literal-backslash folder");
    fs::write(&literal_file, b"literal file").expect("literal-backslash file");
    fs::write(literal_folder.join("nested.bin"), b"literal folder").expect("nested file");
    fs::create_dir_all(data.join("cache")).expect("real cache folder");
    fs::write(data.join("cache/private.bin"), b"private cache").expect("real cache file");

    let snapshot = backup(&data, &root.join("snapshots"))
        .expect("v1 backup should retain Unix backslash names")
        .dest_dir;

    let manifest = fs::read_to_string(snapshot.join(MANIFEST_FILE_NAME)).expect("manifest");
    assert!(
        manifest.contains("cache\\\\note"),
        "literal filename is listed: {manifest}"
    );
    assert!(
        manifest.contains("cache\\\\folder/nested.bin"),
        "literal folder is listed: {manifest}"
    );
    assert!(
        !manifest.contains("private.bin"),
        "real cache is excluded: {manifest}"
    );
    assert!(
        !snapshot.join("cache").exists(),
        "real cache subtree is excluded"
    );

    let target = root.join("restored");
    restore_with_probe(&snapshot, &target, true, |_| Ok(())).expect("restore v1 snapshot");
    assert_eq!(
        fs::read(target.join("cache\\note")).expect("literal file"),
        b"literal file"
    );
    assert_eq!(
        fs::read(target.join("cache\\folder/nested.bin")).expect("literal folder file"),
        b"literal folder"
    );
    assert!(
        !target.join("cache").exists(),
        "real cache subtree stays excluded"
    );
}

/// Offline v1 backup is a whole-tree file copy: it must retain the WAL start
/// marker and both an already-dead and currently-live segment byte-for-byte.
/// The fixture intentionally does not decode WAL contents; it tests the
/// backup/verify/restore copy contract, not the WAL codec.
#[test]
fn v1_whole_tree_backup_verifies_and_restores_wal_marker_and_segments() {
    let (_temp, root) = scratch();
    let data = root.join("data");
    let wal_dir = data.join("repos/alpha.shamirwal");
    fs::create_dir_all(&wal_dir).expect("WAL directory");

    let marker_bytes = b"opaque WAL_START marker bytes";
    let temporary_marker_bytes = b"opaque WAL_START.tmp marker bytes";
    let dead_segment_bytes = b"dead segment bytes: retained on disk";
    let dead_sidecar_bytes = b"dead sidecar bytes: retained on disk";
    let live_segment_bytes = b"live segment bytes: still replayable";
    fs::write(wal_dir.join("WAL_START"), marker_bytes).expect("write marker");
    fs::write(wal_dir.join("WAL_START.tmp"), temporary_marker_bytes)
        .expect("write temporary marker");
    fs::write(wal_dir.join("00000001.wal"), dead_segment_bytes).expect("write dead segment");
    fs::write(wal_dir.join("00000001.meta"), dead_sidecar_bytes).expect("write dead sidecar");
    fs::write(wal_dir.join("00000002.wal"), live_segment_bytes).expect("write live segment");

    let snapshot = backup(&data, &root.join("snapshots"))
        .expect("offline whole-tree backup")
        .dest_dir;
    let verified = verify_manifest(&snapshot).expect("offline snapshot verifies");
    assert_eq!(
        verified.files_checked, 5,
        "marker, temporary marker, dead segment and sidecar, and live WAL are manifested"
    );

    let snapshot_wal = snapshot.join("repos/alpha.shamirwal");
    assert_eq!(
        fs::read(snapshot_wal.join("WAL_START")).expect("snapshot marker"),
        marker_bytes
    );
    assert_eq!(
        fs::read(snapshot_wal.join("WAL_START.tmp")).expect("snapshot temporary marker"),
        temporary_marker_bytes
    );
    assert_eq!(
        fs::read(snapshot_wal.join("00000001.wal")).expect("snapshot dead segment"),
        dead_segment_bytes
    );
    assert_eq!(
        fs::read(snapshot_wal.join("00000001.meta")).expect("snapshot dead sidecar"),
        dead_sidecar_bytes
    );
    assert_eq!(
        fs::read(snapshot_wal.join("00000002.wal")).expect("snapshot live segment"),
        live_segment_bytes
    );

    let restored = root.join("restored");
    restore_with_probe(&snapshot, &restored, true, |_| Ok(())).expect("restore v1 snapshot");
    let restored_wal = restored.join("repos/alpha.shamirwal");
    assert_eq!(
        fs::read(restored_wal.join("WAL_START")).expect("restored marker"),
        marker_bytes
    );
    assert_eq!(
        fs::read(restored_wal.join("WAL_START.tmp")).expect("restored temporary marker"),
        temporary_marker_bytes
    );
    assert_eq!(
        fs::read(restored_wal.join("00000001.wal")).expect("restored dead segment"),
        dead_segment_bytes
    );
    assert_eq!(
        fs::read(restored_wal.join("00000001.meta")).expect("restored dead sidecar"),
        dead_sidecar_bytes
    );
    assert_eq!(
        fs::read(restored_wal.join("00000002.wal")).expect("restored live segment"),
        live_segment_bytes
    );
}

/// A restored data directory keeps the manifest of its snapshot: the next
/// backup writes its own instead of failing on the name. A file so named
/// deeper in the tree is data.
#[test]
fn a_directory_that_was_restored_can_be_backed_up() {
    let (_temp, root) = scratch();
    let data = root.join("data");
    fs::create_dir_all(data.join("inner")).expect("data");
    fs::write(data.join("file"), b"x").expect("file");
    fs::write(data.join(MANIFEST_FILE_NAME), b"stale").expect("stale manifest");
    fs::write(data.join("inner").join(MANIFEST_FILE_NAME), b"data").expect("inner file");

    let report = backup(&data, &root.join("out")).expect("backup");

    let manifest = fs::read_to_string(&report.manifest_path).expect("manifest");
    assert!(manifest.contains("\"file\""), "a new manifest: {manifest}");
    assert_eq!(
        fs::read(report.dest_dir.join("inner").join(MANIFEST_FILE_NAME)).expect("inner copy"),
        b"data"
    );
    assert_eq!(report.files_copied, 2, "the stale manifest is not copied");
}

/// The journal directory's `WAL_START` must be a regular file. A directory
/// wearing the name is refused instead of skipped, so no snapshot that
/// silently loses the marker is ever published.
#[test]
fn offline_backup_refuses_directory_wal_start_marker() {
    for directory in ["repos/alpha.shamirwal", "shamir_db_meta.redb.shamirwal"] {
        let (_temp, root) = scratch();
        let data = root.join("data");
        let wal_dir = data.join(directory);
        fs::create_dir_all(&wal_dir).expect("WAL directory");
        fs::write(wal_dir.join("00000001.wal"), b"dead segment").expect("dead segment");
        fs::create_dir(wal_dir.join("WAL_START")).expect("directory named WAL_START");
        let out = root.join("out");

        let error = backup(&data, &out).expect_err("directory WAL_START must refuse");
        assert!(
            format!("{error}").contains("WAL_START"),
            "unexpected refusal: {error}"
        );
        let no_manifest = fs::read_dir(&out).expect("destination root").all(|entry| {
            !entry
                .expect("entry")
                .path()
                .join(MANIFEST_FILE_NAME)
                .exists()
        });
        assert!(no_manifest, "no snapshot manifest may be published");
    }
}

/// A link wearing the control name is refused without following it: the copy
/// must never turn a non-regular `WAL_START` into a silent skip.
#[cfg(unix)]
#[test]
fn offline_backup_refuses_symlink_wal_start_marker() {
    let (_temp, root) = scratch();
    let data = root.join("data");
    let wal_dir = data.join("repos/alpha.shamirwal");
    fs::create_dir_all(&wal_dir).expect("WAL directory");
    fs::write(root.join("marker-target"), b"marker bytes").expect("link target");
    symlink(root.join("marker-target"), wal_dir.join("WAL_START")).expect("symlink");
    let out = root.join("out");

    let error = backup(&data, &out).expect_err("symlinked WAL_START must refuse");
    assert!(
        format!("{error}").contains("WAL_START"),
        "unexpected refusal: {error}"
    );
    let no_manifest = fs::read_dir(&out).expect("destination root").all(|entry| {
        !entry
            .expect("entry")
            .path()
            .join(MANIFEST_FILE_NAME)
            .exists()
    });
    assert!(no_manifest, "no snapshot manifest may be published");
}
