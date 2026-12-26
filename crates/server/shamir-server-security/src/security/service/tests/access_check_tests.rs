//! Who may change the program and the configuration.

use std::path::Path;

#[cfg(windows)]
use shamir_private_dir::{AccessEntry, EntryKind, ObjectAccess};
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, PermissionsExt};

use super::super::*;

#[test]
fn unix_accepts_only_what_root_alone_can_change() {
    for role in [
        Role::File,
        Role::ProgramDir,
        Role::ConfigDir,
        Role::Ancestor,
    ] {
        assert_eq!(unix_objection(0, 0, 0o755, role), None);
        assert_eq!(unix_objection(0, 0, 0o775, role), None);
        assert!(unix_objection(1000, 0, 0o755, role).is_some());
        assert!(unix_objection(0, 1000, 0o775, role).is_some());
        assert!(unix_objection(0, 0, 0o777, role).is_some());
    }
    assert_eq!(unix_objection(0, 0, 0o1777, Role::Ancestor), None);
    assert!(unix_objection(0, 0, 0o1777, Role::ProgramDir).is_some());
}

#[test]
fn the_chain_runs_from_the_file_to_the_root() {
    let file = if cfg!(windows) {
        Path::new(r"C:\a\b\c")
    } else {
        Path::new("/a/b/c")
    };
    let roles: Vec<Role> = chain(file, Role::ConfigDir)
        .into_iter()
        .map(|(_, role)| role)
        .collect();
    assert_eq!(
        roles,
        [Role::File, Role::ConfigDir, Role::Ancestor, Role::Root]
    );
}

#[cfg(unix)]
#[test]
fn a_world_writable_folder_is_refused_by_name() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("server.ktav");
    std::fs::write(&file, "").unwrap();
    let path = dir.path().display().to_string();
    let prefix = format!("{path} ");
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o777)).unwrap();
    let error = check_install_paths(&file, &file).unwrap_err().to_string();
    assert!(
        error
            .lines()
            .any(|line| line.trim_start().starts_with(&prefix)),
        "{error}"
    );
    let meta = std::fs::metadata(dir.path()).unwrap();
    assert!(unix_objection(0, meta.gid(), meta.mode(), Role::ProgramDir).is_some());
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
    let meta = std::fs::metadata(dir.path()).unwrap();
    assert_eq!(
        unix_objection(0, meta.gid(), meta.mode(), Role::ProgramDir),
        None
    );
}

#[cfg(windows)]
const ADMINS: &str = "S-1-5-32-544";
#[cfg(windows)]
const USERS: &str = "S-1-5-32-545";

#[cfg(windows)]
fn access(owner: &str, mask: u32, flags: u8) -> ObjectAccess {
    ObjectAccess {
        owner: Some(owner.to_string()),
        present: true,
        protected: false,
        entries: Some(vec![AccessEntry {
            kind: EntryKind::Allow,
            flags,
            mask,
            sid: Some(USERS.to_string()),
        }]),
    }
}

#[cfg(windows)]
#[test]
fn windows_refuses_rights_that_replace_the_service() {
    const READ_EXECUTE: u32 = 0x0012_00a9;
    const MODIFY: u32 = 0x0013_01bf;
    const ADD_SUBFOLDER: u32 = 0x4;
    let all = [
        Role::File,
        Role::ProgramDir,
        Role::ConfigDir,
        Role::Ancestor,
    ];
    for role in all {
        assert_eq!(
            windows_objection(&access(ADMINS, READ_EXECUTE, 0), role),
            None
        );
        assert!(windows_objection(&access(ADMINS, MODIFY, 0), role).is_some());
        // Inherit-only entries do not apply to the object itself.
        assert_eq!(windows_objection(&access(ADMINS, MODIFY, 0x08), role), None);
        assert!(windows_objection(&access(USERS, READ_EXECUTE, 0), role).is_some());
    }
    // The volume root and `ProgramData` let users create folders.
    let creates = access(ADMINS, ADD_SUBFOLDER, 0);
    assert!(windows_objection(&creates, Role::ProgramDir).is_some());
    assert_eq!(windows_objection(&creates, Role::ConfigDir), None);
    assert_eq!(windows_objection(&creates, Role::Ancestor), None);

    let mut null = access(ADMINS, 0, 0);
    null.entries = None;
    assert!(windows_objection(&null, Role::File).is_some());
}
