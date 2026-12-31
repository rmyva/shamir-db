//! Regression for the tagged-export restore path (finding 4, R2d-FIX-C
//! review): a scheduled snapshot exported by plain `cp` keeps its
//! timestamp-named directory and its `backup.meta.json` owner-tag sidecar,
//! but its NEW parent has no lease marker. `restore` must still succeed:
//! the snapshot is classified as an UNMANAGED export and read lock-free
//! (no shared lock, no marker creation — readers NEVER create the marker),
//! and the marker must not appear in the export parent afterwards. The
//! Unix-only variant makes the parent READ-ONLY (like read-only export
//! media), which is exactly the case a marker-creating or write-requiring
//! reader would fail on; the fixture is a real V1 snapshot whose manifest
//! LISTS the syntactically valid sidecar as a regular file (v1 refuses
//! unmanifested entries; only v2 exempts the sidecar), and the restore
//! genuinely succeeds into a fresh, writable target in a DIFFERENT parent
//! directory. Restore only ever READS the export (all writes go to the
//! staging dir next to the target), so read-only payload files are never
//! written. The Unix permission change is guarded by an RAII handle that
//! restores the original mode BEFORE the `TempDir` drops, so cleanup never
//! runs against a read-only parent. Pure file APIs, no runtime.

use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use sha2::{Digest, Sha256};
use shamir_connect::common::crypto::StoredKey;
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::server::admin::UserDirectory;
use shamir_connect::server::user_record::UserRecord;
use tempfile::TempDir;
use zeroize::Zeroizing;

use crate::sync::durability::backup::offline::{
    verify_manifest, BackupError, Manifest, ManifestFileEntry, SNAPSHOT_LEASE_FILE_NAME,
};
use crate::sync::durability::backup::online::copy_engine::hash_file;
use crate::sync::durability::backup::online::manifest as manifest_v2;
use crate::sync::durability::backup::online::manifest::BackupKind;
use crate::sync::durability::backup::online::manifest::BACKUP_META_FILE_NAME;
use crate::sync::durability::backup::restore::{
    open_and_invalidate_users, restore_with_probe, RestoreError,
};
use crate::user_directory::FjallUserDirectory;

const LISTED_PAYLOAD: &str = "payload/keeper.bin";
const TIMESTAMPED_NAME: &str = "20200101_000001";
/// Multi-line literal per repo convention: JSON layout is free-form (the
/// consumers parse it; the sidecar is a listed payload file for restore).
const OWNER_TAG_JSON: &str = r#"{
  "scheduled_retention": {
    "version": 1,
    "owner": "sched-owner"
  }
}"#;
const PAYLOAD_BYTES: &[u8] = b"exported-kept-bytes";

/// A VALID v1 offline snapshot under a TIMESTAMPED directory name with a
/// syntactically valid owner-tag sidecar, in a parent WITHOUT the lease
/// marker (an exported copy). The manifest lists exactly the payload and
/// the sidecar — the v1 verifier refuses any unmanifested file, so the
/// sidecar must be a listed entry (v2 exempts it; v1 does not).
fn build_v1_tagged_export() -> TempDir {
    let parent = TempDir::new().expect("export parent temp dir");
    let snapshot = parent.path().join(TIMESTAMPED_NAME);
    // The payload lives under `payload/`, NOT `users/`: restore ALWAYS
    // opens `FjallUserDirectory::open(staged/users)` after the copy, and
    // whether a `users` directory holding a plain (non-Fjall) file opens
    // depends on Fjall's nonempty-directory init semantics. `payload/` is
    // never opened as a store, so the fixture makes no such assumption; a
    // missing `users` store is the documented path (restore materializes
    // an empty one — `open_and_invalidate_users`).
    fs::create_dir_all(snapshot.join("payload")).expect("snapshot payload dir");
    fs::write(snapshot.join(LISTED_PAYLOAD), PAYLOAD_BYTES).expect("write payload");
    fs::write(snapshot.join(BACKUP_META_FILE_NAME), OWNER_TAG_JSON).expect("write sidecar");

    let mut files = Vec::new();
    for rel in [LISTED_PAYLOAD, BACKUP_META_FILE_NAME] {
        let (sha256, size_bytes) = hash_file(&snapshot.join(rel)).expect("hash listed file");
        files.push(ManifestFileEntry {
            path: rel.to_string(),
            sha256,
            size_bytes,
        });
    }
    let manifest = Manifest {
        format_version: 1,
        created_at_unix_ns: 1_700_000_000_000,
        files,
    };
    let json = serde_json::to_vec_pretty(&manifest).expect("encode manifest");
    fs::write(snapshot.join("manifest.json"), json).expect("write manifest");
    parent
}

fn build_v2_offline_export() -> TempDir {
    let parent = TempDir::new().expect("v2 export parent temp dir");
    let snapshot = parent.path().join(TIMESTAMPED_NAME);
    fs::create_dir_all(snapshot.join("payload")).expect("snapshot payload dir");
    fs::write(snapshot.join(LISTED_PAYLOAD), PAYLOAD_BYTES).expect("write payload");
    let (sha256, size_bytes) = hash_file(&snapshot.join(LISTED_PAYLOAD)).expect("hash payload");
    let manifest = manifest_v2::ManifestV2 {
        format_version: 2,
        kind: BackupKind::Offline,
        created_at_unix_ns: 1_700_000_000_000,
        format_epoch: None,
        binary_version: None,
        consistency: None,
        wal: None,
        files: vec![ManifestFileEntry {
            path: LISTED_PAYLOAD.to_string(),
            sha256,
            size_bytes,
        }],
        extra: Default::default(),
    };
    fs::write(
        snapshot.join("manifest.json"),
        manifest_v2::encode(&manifest).expect("encode v2 offline manifest"),
    )
    .expect("write v2 offline manifest");
    parent
}

fn refresh_manifest(snapshot: &Path, version: u32) {
    fn walk(root: &Path, dir: &Path, files: &mut Vec<ManifestFileEntry>) {
        for entry in fs::read_dir(dir).expect("list fixture") {
            let path = entry.expect("fixture entry").path();
            if path.is_dir() {
                walk(root, &path, files);
            } else if path.file_name().is_some_and(|name| name != "manifest.json") {
                let rel = path.strip_prefix(root).expect("relative fixture path");
                let (sha256, size_bytes) = hash_file(&path).expect("hash fixture file");
                files.push(ManifestFileEntry {
                    path: rel.to_string_lossy().replace('\\', "/"),
                    sha256,
                    size_bytes,
                });
            }
        }
    }
    let mut files = Vec::new();
    walk(snapshot, snapshot, &mut files);
    if version == 1 {
        let manifest = Manifest {
            format_version: 1,
            created_at_unix_ns: 1_700_000_000_000,
            files,
        };
        fs::write(
            snapshot.join("manifest.json"),
            serde_json::to_vec_pretty(&manifest).expect("encode refreshed v1 manifest"),
        )
        .expect("write refreshed v1 manifest");
    } else {
        let manifest = manifest_v2::ManifestV2 {
            format_version: 2,
            kind: BackupKind::Offline,
            created_at_unix_ns: 1_700_000_000_000,
            format_epoch: None,
            binary_version: None,
            consistency: None,
            wal: None,
            files,
            extra: Default::default(),
        };
        fs::write(
            snapshot.join("manifest.json"),
            manifest_v2::encode(&manifest).expect("encode refreshed v2 manifest"),
        )
        .expect("write refreshed v2 manifest");
    }
}

fn install_allowed_catalogue(snapshot: &Path) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("fixture runtime");
    let store = runtime
        .block_on(shamir_db::shamir_db::system_store::SystemStore::init(
            shamir_db::shamir_db::system_store::SystemStoreConfig::Fjall(
                snapshot.join("shamir_db_meta.redb"),
            ),
        ))
        .expect("initialize allowed catalogue");
    let mut record = shamir_types::types::common::new_map();
    record.insert(
        "name".to_string(),
        shamir_types::types::value::QueryValue::Str("ordinary_db".to_string()),
    );
    runtime
        .block_on(store.save_database(
            "ordinary_db",
            &shamir_types::types::value::QueryValue::Map(record),
            &shamir_db::access::ResourceMeta::default(),
        ))
        .expect("save allowed database");
    drop(store);
    drop(runtime);
}

#[test]
fn v2_offline_public_restore_publishes_allowed_snapshot() {
    // Catches rejecting v2-offline manifests or misclassifying them as online snapshots.
    let export = build_v2_offline_export();
    let target_parent = TempDir::new().expect("target parent");
    let data_dir = target_parent.path().join("data_dir");
    let snapshot = export.path().join(TIMESTAMPED_NAME);
    let report = restore_with_probe(&snapshot, &data_dir, false, |_| Ok(()))
        .expect("valid v2-offline snapshot publishes");
    assert_eq!(report.files_restored, 2, "manifest and payload");
    assert_eq!(
        fs::read(data_dir.join(LISTED_PAYLOAD)).expect("restored payload"),
        PAYLOAD_BYTES
    );
}

/// Unix-only RAII guard: hold a directory read-only (0o555) for the test
/// body and restore the ORIGINAL mode on drop — BEFORE the enclosing
/// `TempDir` drops, so temp cleanup never hits a read-only parent. The
/// original mode is captured, never hard-coded: the guard restores whatever
/// the filesystem created, not an assumption about it.
#[cfg(unix)]
struct ReadOnlyDir<'a> {
    path: &'a Path,
    original: fs::Permissions,
}

#[cfg(unix)]
impl ReadOnlyDir<'_> {
    fn make_read_only(path: &Path) -> std::io::Result<ReadOnlyDir<'_>> {
        let original = fs::metadata(path)?.permissions();
        fs::set_permissions(path, fs::Permissions::from_mode(0o555))?;
        Ok(ReadOnlyDir { path, original })
    }
}

#[cfg(unix)]
impl Drop for ReadOnlyDir<'_> {
    fn drop(&mut self) {
        let _ = fs::set_permissions(self.path, self.original.clone());
    }
}

/// A tagged export (timestamped name + valid owner tag, NO marker in the
/// parent) must restore successfully, read lock-free: the export parent
/// gains NO lease marker (readers never create it) and the target parent is
/// left without any restore scratch sibling. Cross-platform: this is the
/// no-marker half of the read-only-media regression — on a reader that
/// classified the tagged export as managed and created the marker, the
/// final marker assertion fails.
#[test]
fn tagged_export_without_marker_restores_and_never_creates_the_marker() {
    let export = build_v1_tagged_export();
    let export_parent = export.path();
    let target_parent = TempDir::new().expect("target parent temp dir");
    // The target lives under a DIFFERENT parent than the export: the swap
    // staging dir must never be created beside the export.
    let data_dir = target_parent.path().join("data_dir");

    let snapshot_dir = export_parent.join(TIMESTAMPED_NAME);
    // The STANDALONE verifier (the same entry `restore`'s customers use
    // without a full restore) must accept the tagged export read-only: an
    // unmanaged export never takes a lease nor writes the marker.
    let verify = verify_manifest(&snapshot_dir).expect("standalone verify_manifest");
    assert!(
        matches!(verify.kind, BackupKind::Offline),
        "a v1 tagged export verifies as offline, got {:?}",
        verify.kind
    );
    // Immediately — BEFORE the restore runs — the export parent must hold
    // no marker: verification itself must not have created one.
    assert!(
        !export_parent.join(SNAPSHOT_LEASE_FILE_NAME).exists(),
        "standalone verify_manifest must NOT create the lease marker"
    );

    let report = restore_with_probe(&snapshot_dir, &data_dir, false, |_data_dir| Ok(()))
        .expect("a tagged export without a marker must restore as an unmanaged copy");

    // The copy walked the source tree: manifest, listed payload and listed
    // sidecar all landed in the restored target.
    assert_eq!(report.files_restored, 3, "manifest + payload + sidecar");
    assert_eq!(
        fs::read(data_dir.join(LISTED_PAYLOAD)).expect("read restored payload"),
        PAYLOAD_BYTES,
        "the restored payload must be the exported bytes"
    );
    assert_eq!(
        fs::read_to_string(data_dir.join(BACKUP_META_FILE_NAME)).expect("read restored sidecar"),
        OWNER_TAG_JSON,
        "the restored sidecar must be the exported owner tag"
    );

    // Readers never create the marker: the export parent must still hold
    // only the timestamped snapshot directory.
    assert!(
        !export_parent.join(SNAPSHOT_LEASE_FILE_NAME).exists(),
        "restore must NOT create the lease marker in the export parent"
    );
    let target_siblings: Vec<String> = fs::read_dir(target_parent.path())
        .expect("read target parent")
        .map(|entry| {
            entry
                .expect("dir entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert!(
        target_siblings
            .iter()
            .all(|name| !name.contains("restore_tmp") && !name.contains("pre_restore_backup")),
        "a successful fresh-target restore leaves no scratch sibling, found: {target_siblings:?}"
    );
}

/// The same tagged export in a READ-ONLY parent (Unix export media) must
/// restore successfully: the reader takes no lease and never needs write
/// access to the export parent. Without the read-only-marker fix the
/// restore fails with an I/O refusal from a marker open/create before
/// reading anything.
#[cfg(unix)]
#[test]
fn tagged_export_in_read_only_parent_restores() {
    let export = build_v1_tagged_export();
    let export_parent = export.path();
    let _read_only = ReadOnlyDir::make_read_only(export_parent).expect("chmod export parent");
    let target_parent = TempDir::new().expect("target parent temp dir");
    let data_dir = target_parent.path().join("data_dir");

    let snapshot_dir = export_parent.join(TIMESTAMPED_NAME);
    let verify = verify_manifest(&snapshot_dir)
        .expect("standalone verify_manifest on a read-only tagged export");
    assert_eq!(
        verify.files_checked, 2,
        "manifest lists the payload and the sidecar"
    );
    assert!(
        !export_parent.join(SNAPSHOT_LEASE_FILE_NAME).exists(),
        "verification must not create the marker in the read-only parent"
    );

    let report = restore_with_probe(&snapshot_dir, &data_dir, false, |_data_dir| Ok(()))
        .expect("a tagged export in a read-only parent must restore lock-free");

    assert_eq!(report.files_restored, 3, "manifest + payload + sidecar");
    assert_eq!(
        fs::read(data_dir.join(LISTED_PAYLOAD)).expect("read restored payload"),
        PAYLOAD_BYTES,
        "the restored payload must be the exported bytes"
    );
    // The guard's Drop restored 0o755 before `export` drops; nothing was
    // ever written into the export parent — not even the marker.
    assert!(
        !export_parent.join(SNAPSHOT_LEASE_FILE_NAME).exists(),
        "restore must NOT create the lease marker in the read-only export parent"
    );
}

fn recursive_listing(root: &Path) -> Vec<(String, &'static str, u64, String)> {
    fn walk(root: &Path, current: &Path, out: &mut Vec<(String, &'static str, u64, String)>) {
        for entry in fs::read_dir(current).expect("list directory") {
            let entry = entry.expect("directory entry");
            let path = entry.path();
            let metadata = fs::symlink_metadata(&path).expect("entry metadata");
            let relative = path
                .strip_prefix(root)
                .expect("relative path")
                .to_string_lossy()
                .replace('\\', "/");
            if metadata.is_dir() {
                out.push((relative, "directory", 0, String::new()));
                walk(root, &path, out);
            } else {
                let bytes = fs::read(&path).expect("read regular file");
                let digest = hex::encode(Sha256::digest(&bytes));
                out.push((relative, "file", metadata.len(), digest));
            }
        }
    }
    let mut listing = Vec::new();
    walk(root, root, &mut listing);
    listing.sort();
    listing
}

fn install_catalogue_row(snapshot: &Path, key: &str, name: Option<&str>) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("fixture runtime");
    let store = runtime
        .block_on(shamir_db::shamir_db::system_store::SystemStore::init(
            shamir_db::shamir_db::system_store::SystemStoreConfig::Fjall(
                snapshot.join("shamir_db_meta.redb"),
            ),
        ))
        .expect("initialize fixture catalogue");
    let mut record = shamir_types::types::common::new_map();
    if let Some(name) = name {
        record.insert(
            "name".to_string(),
            shamir_types::types::value::QueryValue::Str(name.to_string()),
        );
    }
    runtime
        .block_on(store.save_database(
            key,
            &shamir_types::types::value::QueryValue::Map(record),
            &shamir_db::access::ResourceMeta::default(),
        ))
        .expect("persist fixture catalogue row");
    drop(store);
    drop(runtime);
}

#[test]
fn public_restore_refuses_wrong_type_snapshot_catalogue_before_inventory() {
    // The fixed-name snapshot-side check must refuse before inventory; v2_verify specifically checks this path because
    // inventory treats the regular file as an ordinary listed file. Keep it listed with its actual hash. Without
    // require_snapshot_catalogue_directory, verification could accept it and the copy pass could copy it before a
    // later staged-side refusal, rather than reporting the deliberate typed snapshot-side refusal below.
    for version in [1, 2] {
        let export = if version == 1 {
            build_v1_tagged_export()
        } else {
            build_v2_offline_export()
        };
        let snapshot = export.path().join(TIMESTAMPED_NAME);
        fs::write(snapshot.join("shamir_db_meta.redb"), b"not a directory")
            .expect("write wrong-type catalogue file");
        refresh_manifest(&snapshot, version);
        let manifest: Manifest = serde_json::from_slice(
            &fs::read(snapshot.join("manifest.json")).expect("read refreshed manifest"),
        )
        .expect("decode refreshed manifest");
        assert!(
            manifest
                .files
                .iter()
                .any(|entry| entry.path == "shamir_db_meta.redb"),
            "wrong-type file must remain listed in the manifest"
        );

        let target_parent = TempDir::new().expect("wrong-type target parent");
        let target = target_parent.path().join("live");
        fs::create_dir_all(&target).expect("create live target");
        fs::write(target.join("live.bin"), b"preserve me").expect("write live marker");
        let before = recursive_listing(&target);
        let error = restore_with_probe(&snapshot, &target, false, |_| Ok(()))
            .expect_err("wrong-type snapshot catalogue must refuse during verification");
        assert!(
            matches!(
                &error,
                RestoreError::ManifestVerification(
                    BackupError::ManifestInvalid(message)
                ) if message == "shamir_db_meta.redb exists but is not a directory"
            ),
            "v{version} must report the exact snapshot-side catalogue type refusal: {error:?}"
        );
        assert_eq!(
            recursive_listing(&target),
            before,
            "v{version} wrong-type refusal changed target"
        );
    }
}

fn v2_section_fixture(kind: Option<&str>, include_consistency: bool, include_wal: bool) -> String {
    let kind_field = kind
        .map(|kind| {
            format!(
                r#"  "kind": "{kind}",
"#
            )
        })
        .unwrap_or_default();
    let consistency_field = if include_consistency {
        r#"  "consistency": {
    "per_repo": {},
    "system_store_version": 0
  },
"#
    } else {
        ""
    };
    let wal_field = if include_wal {
        r#"  "wal": {
    "dirs": []
  },
"#
    } else {
        ""
    };
    format!(
        r#"{{
  "format_version": 2,
{kind_field}  "created_at_unix_ns": 1,
{consistency_field}{wal_field}  "files": [
    {{
      "path": "missing.bin",
      "sha256": "{sha256}",
      "size_bytes": 1
    }}
  ]
}}"#,
        sha256 = "00".repeat(32)
    )
}

#[test]
fn v2_offline_or_default_kind_with_online_sections_refuses_before_target_probe() {
    for kind in [Some("offline"), None] {
        for (include_consistency, include_wal) in [(true, false), (false, true), (true, true)] {
            let root = TempDir::new().expect("fixture root");
            let snapshot = root.path().join("snapshot");
            fs::create_dir(&snapshot).expect("snapshot dir");
            let raw = v2_section_fixture(kind, include_consistency, include_wal);
            fs::write(snapshot.join("manifest.json"), raw).expect("write manifest");

            let target = root.path().join("live");
            fs::create_dir(&target).expect("live target");
            fs::write(target.join("live.bin"), b"preserve me").expect("live marker");
            let before = recursive_listing(&target);
            let mut probe_called = false;
            let error = restore_with_probe(&snapshot, &target, false, |_| {
                probe_called = true;
                Ok(())
            })
            .expect_err("offline v2 must not carry online-only sections");

            assert!(
                matches!(&error, RestoreError::ManifestVerification(
                    BackupError::ManifestInvalid(message)
                ) if message.contains("offline manifest") && message.contains("section")),
                "unexpected section refusal: {error:?}"
            );
            assert!(!probe_called, "the target probe must not run");
            assert_eq!(
                recursive_listing(&target),
                before,
                "target changed on refusal"
            );
        }
    }

    for (include_consistency, include_wal, missing) in
        [(false, true, "consistency"), (true, false, "wal")]
    {
        let root = TempDir::new().expect("online fixture root");
        let snapshot = root.path().join("snapshot");
        fs::create_dir(&snapshot).expect("snapshot dir");
        let raw = v2_section_fixture(Some("online"), include_consistency, include_wal);
        fs::write(snapshot.join("manifest.json"), raw).expect("write manifest");
        let target = root.path().join("live");
        fs::create_dir(&target).expect("live target");
        fs::write(target.join("live.bin"), b"preserve me").expect("live marker");
        let before = recursive_listing(&target);
        let mut probe_called = false;

        let error = restore_with_probe(&snapshot, &target, false, |_| {
            probe_called = true;
            Ok(())
        })
        .expect_err("online manifests require both online sections");

        assert!(
            matches!(
                &error,
                RestoreError::ManifestVerification(BackupError::MissingOnlineSection(name))
                    if *name == missing
            ),
            "expected missing {missing} refusal, got: {error:?}"
        );
        assert!(!probe_called, "the target probe must not run");
        assert_eq!(
            recursive_listing(&target),
            before,
            "target changed on refusal"
        );
    }
}

#[test]
fn public_restore_catalogue_presence_matrix_v1_and_v2_offline() {
    // Catches corrupt catalogue fingerprints and malformed rows before publication.
    for version in [1, 2] {
        let export = if version == 1 {
            build_v1_tagged_export()
        } else {
            build_v2_offline_export()
        };
        let snapshot = export.path().join(TIMESTAMPED_NAME);
        install_allowed_catalogue(&snapshot);
        refresh_manifest(&snapshot, version);
        let target_parent = TempDir::new().expect("valid target parent");
        let target = target_parent.path().join("live");
        fs::create_dir_all(&target).expect("create live target");
        fs::write(target.join("live.bin"), b"preserve me").expect("write live marker");
        restore_with_probe(&snapshot, &target, false, |_| Ok(()))
            .unwrap_or_else(|error| panic!("valid catalogue must publish for v{version}: {error}"));
        assert!(target.join("shamir_db_meta.redb").is_dir());

        for (key, name, label) in [
            ("users", Some("users"), "reserved database name"),
            ("nameless_key", None, "database row missing name"),
        ] {
            // Catches dropping typed validation for legacy reserved or malformed catalogue rows.
            let export = if version == 1 {
                build_v1_tagged_export()
            } else {
                build_v2_offline_export()
            };
            let snapshot = export.path().join(TIMESTAMPED_NAME);
            install_catalogue_row(&snapshot, key, name);
            refresh_manifest(&snapshot, version);
            verify_manifest(&snapshot).expect("catalogue fixture has a valid manifest");
            let target_parent = TempDir::new().expect("validation target parent");
            let target = target_parent.path().join("live");
            fs::create_dir_all(&target).expect("create validation target");
            fs::write(target.join("live.bin"), b"preserve me").expect("write live marker");
            let before = recursive_listing(&target);
            let error = restore_with_probe(&snapshot, &target, false, |_| Ok(()))
                .expect_err("invalid catalogue row must refuse");
            assert!(
                matches!(
                    &error,
                    RestoreError::Catalogue(shamir_db::DbError::Validation(_))
                ),
                "v{version} {label} must be a typed catalogue validation refusal: {error:?}"
            );
            assert_eq!(
                recursive_listing(&target),
                before,
                "v{version} {label} changed target"
            );
        }

        let export = if version == 1 {
            build_v1_tagged_export()
        } else {
            build_v2_offline_export()
        };
        let snapshot = export.path().join(TIMESTAMPED_NAME);
        fs::create_dir(snapshot.join("shamir_db_meta.redb"))
            .expect("create non-genuine catalogue directory");
        fs::write(
            snapshot.join("shamir_db_meta.redb/junk"),
            b"not a Fjall fingerprint",
        )
        .expect("write non-genuine catalogue content");
        refresh_manifest(&snapshot, version);
        let target_parent = TempDir::new().expect("non-genuine target parent");
        let target = target_parent.path().join("live");
        let error = restore_with_probe(&snapshot, &target, false, |_| Ok(()))
            .expect_err("non-genuine catalogue must refuse");
        assert!(
            matches!(&error, RestoreError::Consistency { .. }),
            "v{version} non-genuine store must be typed consistency refusal: {error:?}"
        );

        let export = if version == 1 {
            build_v1_tagged_export()
        } else {
            build_v2_offline_export()
        };
        let snapshot = export.path().join(TIMESTAMPED_NAME);
        // Keyspaces present, only the four-byte version header corrupted: the fingerprint check itself refuses
        // with the typed consistency error. Reserved or nameless ROWS are the catalogue validation refusals (cases above).
        install_allowed_catalogue(&snapshot);
        let version_marker = snapshot.join("shamir_db_meta.redb/version");
        assert!(snapshot.join("shamir_db_meta.redb/keyspaces").is_dir());
        let mut marker = fs::read(&version_marker).expect("read genuine Fjall version marker");
        assert!(
            marker.len() >= 4,
            "Fjall version marker contains four-byte header"
        );
        marker[..4].copy_from_slice(b"BAD!");
        fs::write(&version_marker, marker).expect("corrupt only Fjall version header");
        refresh_manifest(&snapshot, version);
        let target_parent = TempDir::new().expect("refusal target parent");
        let target = target_parent.path().join("live");
        fs::create_dir_all(&target).expect("create live target");
        fs::write(target.join("live.bin"), b"preserve me").expect("write live marker");
        let before = recursive_listing(&target);
        let error = restore_with_probe(&snapshot, &target, false, |_| Ok(()))
            .expect_err("invalid catalogue must refuse");
        assert!(
            matches!(
                &error,
                RestoreError::Consistency { reason, .. } if reason.contains("not a genuine Fjall store")
            ),
            "v{version} corrupted fingerprint header must be the typed consistency refusal of the fingerprint gate: {error:?}"
        );
        assert_eq!(
            recursive_listing(&target),
            before,
            "v{version} invalid fingerprint refusal changed target"
        );
    }
}

#[test]
fn public_restore_rejects_legacy_reserved_catalogue_without_mutating_target_and_accepts_absent_catalogue(
) {
    // Catches removal of the pre-swap scan (publishes an unbootable home) and the old writing probe (persists last_started_at before refusal).
    let root = TempDir::new().expect("root");
    let home = root.path().join("home");
    fs::create_dir_all(&home).expect("home");
    crate::format_stamp::write_stamp(
        &home,
        &crate::format_stamp::FormatStamp::with_epoch(
            crate::format_stamp::CURRENT_FORMAT_EPOCH,
            "restore-catalogue-test",
            1_700_000_000_000,
        ),
    )
    .expect("write home stamp");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let store = runtime
        .block_on(shamir_db::shamir_db::system_store::SystemStore::init(
            shamir_db::shamir_db::system_store::SystemStoreConfig::Fjall(
                home.join("shamir_db_meta.redb"),
            ),
        ))
        .expect("initialize legacy catalogue");
    let mut record = shamir_types::types::common::new_map();
    record.insert(
        "name".to_string(),
        shamir_types::types::value::QueryValue::Str("users".to_string()),
    );
    runtime
        .block_on(store.save_database(
            "users",
            &shamir_types::types::value::QueryValue::Map(record),
            &shamir_db::access::ResourceMeta::default(),
        ))
        .expect("inject legacy reserved row");
    drop(store);
    drop(runtime);
    let snapshot = crate::sync::durability::backup::backup(&home, &root.path().join("snapshots"))
        .expect("backup legacy home")
        .dest_dir;
    let target = root.path().join("live");
    fs::create_dir_all(&target).expect("live target");
    fs::write(target.join("live.bin"), b"unchanged target").expect("live marker");
    let before = recursive_listing(&target);
    let error = restore_with_probe(&snapshot, &target, false, |_| Ok(()))
        .expect_err("legacy reserved catalogue must refuse before publication");
    assert!(matches!(
        error,
        RestoreError::Catalogue(shamir_db::DbError::Validation(_))
    ));
    assert_eq!(
        recursive_listing(&target),
        before,
        "refusal must preserve every target entry"
    );

    // Catches regressions that treat a catalogue-less generic backup as invalid rather than preserving prior restore behavior.
    let plain = root.path().join("plain");
    fs::create_dir_all(&plain).expect("plain source");
    crate::format_stamp::write_stamp(
        &plain,
        &crate::format_stamp::FormatStamp::with_epoch(
            crate::format_stamp::CURRENT_FORMAT_EPOCH,
            "restore-catalogue-test",
            1_700_000_000_000,
        ),
    )
    .expect("write plain stamp");
    fs::write(plain.join("payload.txt"), b"plain snapshot").expect("write payload");
    let plain_snapshot =
        crate::sync::durability::backup::backup(&plain, &root.path().join("plain-snapshots"))
            .expect("backup catalogue-less source")
            .dest_dir;
    let fresh = root.path().join("fresh");
    restore_with_probe(&plain_snapshot, &fresh, false, |_| Ok(()))
        .expect("catalogue-less snapshot publishes");
    assert_eq!(
        fs::read(fresh.join("payload.txt")).expect("restored payload"),
        b"plain snapshot"
    );
}

/// An account whose sessions already end later keeps that moment, but the
/// restore still quarantines it: the two counts are not the same number.
#[test]
fn quarantined_accounts_are_counted_apart_from_ended_sessions() {
    let staged = TempDir::new().expect("staged copy");
    let now = 1_000;
    {
        let users = FjallUserDirectory::open(staged.path().join("users")).expect("open users");
        for (name, invalid_before) in [("past", 0), ("future", now + 1)] {
            users
                .insert(
                    name.to_owned(),
                    UserRecord {
                        salt: [7; 16],
                        stored_key: StoredKey([8; 32]),
                        server_key: Zeroizing::new([9; 32]),
                        kdf_params: KdfParams::DEFAULT,
                        tickets_invalid_before_ns: invalid_before,
                    },
                )
                .expect("insert user");
        }
    }

    let counts = open_and_invalidate_users(staged.path(), now).expect("quarantine");

    assert_eq!(counts, (1, 2), "(sessions ended, accounts quarantined)");
}
